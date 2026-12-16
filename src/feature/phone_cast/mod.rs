//! Phone cast (`phone-cast`): the phone's screen as an ordinary window.
//!
//! The phone (jfconnect) encodes its screen as H.264 and sends it through jfremote, which opens
//! one `phone-cast` IPC connection and copies the bytes. This is `window-stream` with the
//! direction reversed: after the reply line the connection is binary, and jff reads frames from it
//! (`primitives/cast_frame.rs`: `[u32 len][u32 flags][u16 w][u16 h][u64 pts_us]` and one Annex-B
//! access unit, flag 1 = keyframe, 2 = end).
//!
//! ```text
//! phone-cast [fullscreen] [title=TEXT]      request line (a title takes the rest of the line)
//! {"ok":true,"stream":"phone-cast","id":N}  reply, then frames in, and text lines out:
//! idr                                       "send a keyframe", written back to the phone
//! ```
//!
//! How it works: the main thread (this file) reads the socket without blocking, cuts it into
//! frames and hands them to the cast thread over a bounded channel (`client.rs`). That thread is a
//! Wayland client of jff itself on a socket pair, like `protocol/transient_seat.rs`: it decodes
//! with libavcodec (`decode.c`) into `wl_shm` buffers and shows them in an `xdg_toplevel` with app
//! id `jff.phone-cast`. Because it is a normal window, tiling, fullscreen, workspaces, window
//! rules (`app-id "jff.phone-cast"`), the overview and screenshots all work on it.
//!
//! The main thread never waits for the cast thread: a full channel drops the frame, and from
//! then on only keyframes go through until one has been delivered (a delta after a gap would
//! smear), asking the phone for one with `idr`. Decoding errors ask for one too.
//!
//! One cast at a time. Closing the window ends the cast (jff closes the socket, which ends the
//! phone's side), and so does the phone hanging up, `phone-cast-stop`, a corrupt stream or a
//! source that stays silent for 20 s. Without FFmpeg at build time `phone-cast` is an error.
//!
//! Sound: the phone may also send chunks of raw PCM in the same framing (flag 4, 48 kHz s16le
//! stereo). They never go through the decoder: `audio.rs` queues them (150 ms at most, the oldest
//! is dropped) and plays them through `pw-cat` or `pacat`. A cast without a player has no sound
//! and is otherwise fine. Sound alone does not keep a cast alive (the 20 s silence rule counts
//! pictures only).

pub mod audio;
pub mod client;
pub mod ffi;

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::{eventfd, EventfdFlags};
use smithay::reexports::calloop::channel::{channel, Event as ChannelEvent, Sender as LoopSender};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use self::audio::AudioOut;
use self::client::{Exit, Job, Link, Params, Shared, APP_ID};
use crate::primitives::cast_frame::{has_sps, FrameSplitter};
use crate::primitives::json::json_str;
use crate::state::JffState;

/// Access units waiting for the cast thread.
const QUEUE_DEPTH: usize = 8;
/// A source that sent nothing for this long is gone.
const SILENCE: Duration = Duration::from_secs(20);
/// Asking for a keyframe more often than this is pointless: the phone needs a moment.
const IDR_GAP: Duration = Duration::from_millis(250);
/// Most bytes read from the socket in one wake of the loop, the rest waits for the next.
const READ_BUDGET: usize = 512 * 1024;
const MAX_TITLE_CHARS: usize = 120;
const DEFAULT_TITLE: &str = "Phone";

/// Options of `phone-cast`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastOptions {
    pub fullscreen: bool,
    pub title: String,
}

impl Default for CastOptions {
    fn default() -> Self {
        Self {
            fullscreen: false,
            title: DEFAULT_TITLE.to_string(),
        }
    }
}

/// `phone-cast [fullscreen] [title=TEXT]`: the words after the command. A title is the rest of
/// the line, so it may hold spaces.
pub fn parse_cast_options(words: &[&str]) -> Result<CastOptions, String> {
    let mut opts = CastOptions::default();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        if word == "fullscreen" {
            opts.fullscreen = true;
        } else if let Some(first) = word.strip_prefix("title=") {
            let mut title = first.to_string();
            for more in &words[i + 1..] {
                if !title.is_empty() {
                    title.push(' ');
                }
                title.push_str(more);
            }
            if !title.is_empty() {
                opts.title = title.chars().take(MAX_TITLE_CHARS).collect();
            }
            break;
        } else {
            return Err(format!(
                "{word:?} is not a phone-cast option, use `phone-cast [fullscreen] [title=TEXT]`"
            ));
        }
        i += 1;
    }
    Ok(opts)
}

/// What the cast thread tells the main loop.
pub enum CastEvent {
    /// The decoder lost the stream: ask the phone for a keyframe.
    NeedKey(u64),
    /// The thread ended (window closed, stopped, failed).
    Ended(u64, String),
}

/// What the reader of the socket remembers between wakes.
struct Feed {
    splitter: FrameSplitter,
    /// Nothing is passed on until a keyframe has been, and again after any dropped frame.
    awaiting_key: bool,
}

struct ActiveCast {
    id: u64,
    title: String,
    fullscreen: bool,
    peer_pid: Option<u32>,
    started: Instant,
    last_rx: Instant,
    last_idr: Option<Instant>,
    /// `None` once stopped.
    tx: Option<SyncSender<Job>>,
    wake: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    /// Our end of the phone's connection: `idr` lines go out on it, and it is shut to stop.
    conn: UnixStream,
    shared: Arc<Shared>,
    received: u64,
    dropped: u64,
    /// The player of the phone's sound, started with the first chunk of it.
    audio: Option<AudioOut>,
}

impl ActiveCast {
    fn wake(&self) {
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }

    /// Tell the phone to send a keyframe, at most every `IDR_GAP`.
    fn request_idr(&mut self) {
        if self.last_idr.is_some_and(|at| at.elapsed() < IDR_GAP) {
            return;
        }
        self.last_idr = Some(Instant::now());
        // Not blocking: a full socket just means the phone is not reading, which ends the cast
        // soon enough.
        let _ = (&self.conn).write_all(b"idr\n");
    }

    /// Hand a chunk of the phone's sound to the player, starting it on the first one.
    fn push_audio(&mut self, pcm: Vec<u8>) {
        let title = &self.title;
        self.audio
            .get_or_insert_with(|| AudioOut::start(title))
            .push(pcm);
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.audio = None; // Drop kills the player
        self.tx = None;
        self.wake();
        let _ = self.conn.shutdown(Shutdown::Both);
    }

    fn info_json(&self) -> String {
        use std::sync::atomic::Ordering::Relaxed;
        let decoder = self
            .shared
            .decoder
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default();
        format!(
            "{{\"id\":{},\"title\":{},\"app_id\":{},\"fullscreen\":{},\"peer_pid\":{},\"width\":{},\"height\":{},\
             \"fps\":{:.1},\"decoder\":{},\"received\":{},\"dropped\":{},\"decoded\":{},\"shown\":{},\"audio\":{},\"audio_dropped_ms\":{},\"seconds\":{}}}",
            self.id,
            json_str(&self.title),
            json_str(APP_ID),
            self.fullscreen,
            self.peer_pid.map_or("null".to_string(), |p| p.to_string()),
            self.shared.width.load(Relaxed),
            self.shared.height.load(Relaxed),
            f64::from(self.shared.fps_x10.load(Relaxed)) / 10.0,
            json_str(&decoder),
            self.received,
            self.dropped,
            self.shared.decoded.load(Relaxed),
            self.shared.shown.load(Relaxed),
            self.audio.as_ref().is_some_and(AudioOut::playing),
            self.audio.as_ref().map_or(0, AudioOut::dropped_ms),
            self.started.elapsed().as_secs(),
        )
    }
}

impl Drop for ActiveCast {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `JffState.phone_casts`: at most one cast.
pub struct PhoneCastManager {
    active: Option<ActiveCast>,
    next_id: u64,
    events: LoopSender<CastEvent>,
}

impl PhoneCastManager {
    pub fn new(loop_handle: &LoopHandle<'static, JffState>) -> Self {
        let (events, receiver) = channel::<CastEvent>();
        if let Err(err) = loop_handle.insert_source(receiver, |event, _, state| {
            if let ChannelEvent::Msg(msg) = event {
                match msg {
                    CastEvent::NeedKey(id) => {
                        if let Some(cast) = state.phone_casts.active.as_mut().filter(|c| c.id == id)
                        {
                            cast.request_idr();
                        }
                    }
                    CastEvent::Ended(id, why) => {
                        if state.stop_phone_cast(id) {
                            tracing::info!("phone-cast {id} ended: {why}");
                        }
                    }
                }
            }
        }) {
            tracing::warn!("phone-cast wakeup source failed: {err}");
        }
        Self {
            active: None,
            next_id: 1,
            events,
        }
    }

    pub fn list_json(&self) -> String {
        let items: Vec<String> = self.active.iter().map(ActiveCast::info_json).collect();
        format!("{{\"ok\":true,\"casts\":[{}]}}\n", items.join(","))
    }
}

impl JffState {
    /// Start the cast: the window's client and its thread. The connection `conn` is the phone's.
    pub(crate) fn start_phone_cast(
        &mut self,
        conn: &UnixStream,
        opts: CastOptions,
    ) -> Result<u64, String> {
        if !ffi::AVAILABLE {
            return Err(
                "phone-cast needs FFmpeg: this jff was built without libavcodec and libswscale"
                    .to_string(),
            );
        }
        if self.phone_casts.active.is_some() {
            return Err("a phone cast is already running (`phone-cast-stop` ends it)".to_string());
        }
        let conn_copy = conn.try_clone().map_err(|e| e.to_string())?;
        let (ours, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
        let wake = Arc::new(
            eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
                .map_err(|e| e.to_string())?,
        );
        let (tx, rx) = sync_channel::<Job>(QUEUE_DEPTH);
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared::default());

        let id = self.phone_casts.next_id;
        self.phone_casts.next_id += 1;

        let events = self.phone_casts.events.clone();
        let need_key = {
            let events = events.clone();
            Box::new(move || {
                let _ = events.send(CastEvent::NeedKey(id));
            })
        };
        let link = Link {
            rx,
            wake: wake.clone(),
            stop: stop.clone(),
            shared: shared.clone(),
            need_key,
        };
        let params = Params {
            title: opts.title.clone(),
            fullscreen: opts.fullscreen,
        };
        std::thread::Builder::new()
            .name("jff-phone-cast".to_string())
            .spawn(move || {
                let exit = client::run(params, theirs, link);
                let why = match exit {
                    Exit::WindowClosed => "the window was closed".to_string(),
                    Exit::Stopped => "stopped".to_string(),
                    Exit::Failed(why) => why,
                };
                let _ = events.send(CastEvent::Ended(id, why));
            })
            .map_err(|e| format!("cannot start the cast thread: {e}"))?;
        // Only the main thread may do this (`JffState` is not shared). The thread's first
        // request waits until the loop serves this end.
        self.insert_client(ours);

        let now = Instant::now();
        self.phone_casts.active = Some(ActiveCast {
            id,
            title: opts.title,
            fullscreen: opts.fullscreen,
            peer_pid: crate::state::peer_pid(conn),
            started: now,
            last_rx: now,
            last_idr: None,
            tx: Some(tx),
            wake,
            stop,
            conn: conn_copy,
            shared,
            received: 0,
            dropped: 0,
            audio: None,
        });
        Ok(id)
    }

    /// End cast `id`: the window closes, the phone's connection is shut. `false` if there is
    /// no such cast.
    pub fn stop_phone_cast(&mut self, id: u64) -> bool {
        if self.phone_casts.active.as_ref().is_some_and(|c| c.id == id) {
            self.phone_casts.active = None; // Drop stops it
            true
        } else {
            false
        }
    }

    /// `phone-cast-stop [ID]`: how many casts ended.
    pub fn stop_phone_casts_matching(&mut self, id: Option<u64>) -> usize {
        match self.phone_casts.active.as_ref().map(|c| c.id) {
            Some(active) if id.map_or(true, |wanted| wanted == active) => {
                self.phone_casts.active = None;
                1
            }
            _ => 0,
        }
    }

    /// Pass what the phone sent on to the cast thread. `Err` ends the cast.
    fn feed_phone_cast(&mut self, id: u64, feed: &mut Feed, bytes: &[u8]) -> Result<(), String> {
        let frames = feed.splitter.push(bytes).map_err(|e| e.to_string())?;
        let Some(cast) = self.phone_casts.active.as_mut().filter(|c| c.id == id) else {
            return Err("the cast is gone".to_string());
        };
        let mut queued = false;
        for frame in frames {
            // Sound goes to the player, not to the decoder, and not through the keyframe
            // gating below. It does not count as the phone being alive: the picture does.
            if frame.is_audio() {
                cast.push_audio(frame.data);
                continue;
            }
            cast.last_rx = Instant::now();
            if frame.is_end() {
                return Err("the phone ended the cast".to_string());
            }
            cast.received += 1;
            // The phone puts SPS and PPS in front of every keyframe. One without is no use to
            // the decoder: it counts as a delta.
            let key = frame.is_key() && has_sps(&frame.data);
            if !key && feed.awaiting_key {
                cast.dropped += 1;
                cast.request_idr();
                continue;
            }
            let Some(tx) = cast.tx.as_ref() else {
                return Err("the cast was stopped".to_string());
            };
            let job = Job {
                key,
                pts_us: frame.pts_us,
                data: frame.data,
            };
            match tx.try_send(job) {
                Ok(()) => {
                    queued = true;
                    if key {
                        feed.awaiting_key = false;
                    }
                }
                Err(TrySendError::Full(_)) => {
                    // The decoder is behind: skip, and only a keyframe repairs the gap.
                    cast.dropped += 1;
                    feed.awaiting_key = true;
                    cast.request_idr();
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err("the cast window is gone".to_string());
                }
            }
        }
        if queued {
            cast.wake();
        }
        Ok(())
    }
}

/// `phone-cast`: answer, then keep `conn` and read frames from it (`first` is what came after
/// the request line). Modelled on `ipc::start_pointer_stream`.
pub fn start_phone_cast_ipc(
    handle: &LoopHandle<'static, JffState>,
    state: &mut JffState,
    conn: &UnixStream,
    opts: CastOptions,
    first: Vec<u8>,
) {
    let mut out = conn;
    let id = match state.start_phone_cast(conn, opts) {
        Ok(id) => id,
        Err(message) => {
            let _ = out.write_all(crate::ipc::error_reply(&message).as_bytes());
            return;
        }
    };
    let _ = out
        .write_all(format!("{{\"ok\":true,\"stream\":\"phone-cast\",\"id\":{id}}}\n").as_bytes());

    let Ok(polled) = conn.try_clone() else {
        state.stop_phone_cast(id);
        return;
    };
    let mut feed = Feed {
        splitter: FrameSplitter::new(),
        awaiting_key: true,
    };
    if !first.is_empty() {
        if let Err(why) = state.feed_phone_cast(id, &mut feed, &first) {
            tracing::info!("phone-cast {id} ended: {why}");
            state.stop_phone_cast(id);
            return;
        }
    }
    let result = handle.insert_source(
        Generic::new(polled, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut conn: &UnixStream = &**stream;
            let mut chunk = [0u8; 32 * 1024];
            let mut read = 0;
            while read < READ_BUDGET {
                match conn.read(&mut chunk) {
                    Ok(0) => {
                        state.stop_phone_cast(id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        read += n;
                        if let Err(why) = state.feed_phone_cast(id, &mut feed, &chunk[..n]) {
                            tracing::info!("phone-cast {id} ended: {why}");
                            state.stop_phone_cast(id);
                            return Ok(PostAction::Remove);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.stop_phone_cast(id);
                        return Ok(PostAction::Remove);
                    }
                }
            }
            // Level triggered: what is left is read on the next pass.
            Ok(PostAction::Continue)
        },
    );
    if let Err(err) = result {
        tracing::warn!("phone-cast not served: {}", err.error);
        state.stop_phone_cast(id);
        return;
    }
    // A source that is silent for `SILENCE` is dead (the phone repeats its last frame twice a
    // second even when nothing moves).
    let _ = handle.insert_source(
        Timer::from_duration(Duration::from_secs(5)),
        move |_, _, state| {
            let Some(cast) = state.phone_casts.active.as_ref().filter(|c| c.id == id) else {
                return TimeoutAction::Drop;
            };
            if cast.last_rx.elapsed() > SILENCE {
                tracing::info!("phone-cast {id} ended: the phone went silent");
                state.stop_phone_cast(id);
                return TimeoutAction::Drop;
            }
            TimeoutAction::ToDuration(Duration::from_secs(5))
        },
    );
}
