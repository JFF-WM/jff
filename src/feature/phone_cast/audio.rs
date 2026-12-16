//! The sound of a phone cast: raw PCM from the phone, played by a helper process.
//!
//! jff has no audio code of its own (a Wayland window cannot carry sound), so the PCM (48 kHz,
//! signed 16 bit little endian, stereo, `primitives/cast_frame.rs`) is written to the standard
//! input of `pw-cat` (PipeWire), or `pacat` (PulseAudio, also what `pipewire-pulse` answers to)
//! when there is no `pw-cat`. jff stays free of audio libraries, and the player's own latency
//! and routing apply.
//!
//! Nothing here can stall the main loop: `AudioOut::push` takes a short lock and never waits
//! for the player. The chunks wait in a `Backlog` of at most 60 ms, when the player is slow
//! the oldest sound is dropped. A helper thread owns the writes to the player, and the player
//! is only started when the first sound arrives, so a silent cast starts nothing.
//!
//! Delay is what matters here, so every buffer between the phone and the speakers is kept
//! small: the pipe to the player is cut from 64 KiB (340 ms of sound that jff could not drop)
//! to one page, and the player's own latency is 20 ms. `JFF_CAST_AUDIO_LATENCY_MS` (5 to 500)
//! changes the latter: raise it when the sound crackles, lower it when it trails the picture.
//!
//! Dropping the `AudioOut` kills the player and ends the thread. No sound is not an error: when
//! no player can be started it is logged once and the picture goes on.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::primitives::audio_queue::{millis, Backlog, MAX_BACKLOG_BYTES, RATE};

struct State {
    backlog: Backlog,
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// The player, so `Drop` can kill it even while the thread is stuck in a write.
    child: Mutex<Option<Child>>,
    playing: AtomicBool,
    dropped_bytes: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Plays what is pushed into it until dropped.
pub struct AudioOut {
    shared: Arc<Shared>,
}

impl AudioOut {
    /// Start the writer thread. `title` names the stream in the volume mixer.
    pub fn start(title: &str) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                backlog: Backlog::new(MAX_BACKLOG_BYTES),
                closed: false,
            }),
            wake: Condvar::new(),
            child: Mutex::new(None),
            playing: AtomicBool::new(false),
            dropped_bytes: AtomicU64::new(0),
        });
        let thread_shared = shared.clone();
        let title = title.to_string();
        let spawned = std::thread::Builder::new()
            .name("jff-phone-audio".to_string())
            .spawn(move || run(&thread_shared, &title));
        if let Err(err) = spawned {
            tracing::warn!("phone-cast: no sound, cannot start the audio thread: {err}");
            lock(&shared.state).closed = true;
        }
        Self { shared }
    }

    /// Queue a chunk of PCM (a whole number of sample pairs). Never blocks.
    pub fn push(&self, pcm: Vec<u8>) {
        let mut state = lock(&self.shared.state);
        if state.closed {
            return;
        }
        let dropped = state.backlog.push(pcm);
        drop(state);
        if dropped > 0 {
            self.shared
                .dropped_bytes
                .fetch_add(dropped as u64, Ordering::Relaxed);
        }
        self.shared.wake.notify_one();
    }

    /// Whether a player process is running and taking the sound.
    pub fn playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Milliseconds of sound thrown away because the player or the network was behind.
    pub fn dropped_ms(&self) -> u64 {
        millis(self.shared.dropped_bytes.load(Ordering::Relaxed) as usize)
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        lock(&self.shared.state).closed = true;
        self.shared.wake.notify_all();
        // The thread may be blocked in a write to a player that does not read: killing the
        // player makes that write fail. Kill only, the thread reaps it.
        if let Some(child) = lock(&self.shared.child).as_mut() {
            let _ = child.kill();
        }
    }
}

/// Latency asked of the player, in milliseconds.
const DEFAULT_LATENCY_MS: u32 = 20;
/// Size of the pipe to the player: the smallest the kernel allows (one page).
const PIPE_BYTES: usize = 4096;

fn latency_ms() -> u32 {
    std::env::var("JFF_CAST_AUDIO_LATENCY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(DEFAULT_LATENCY_MS, |ms| ms.clamp(5, 500))
}

/// The players to try, best first: the program and its arguments.
fn players(title: &str) -> Vec<(&'static str, Vec<String>)> {
    let rate = RATE.to_string();
    let latency = latency_ms();
    let pw_latency = format!("{latency}ms");
    vec![
        (
            "pw-cat",
            [
                "--playback",
                "--raw",
                "--rate",
                &rate,
                "--channels",
                "2",
                "--format",
                "s16",
                "--latency",
                &pw_latency,
                "--media-role",
                "Movie",
                "-",
            ]
            .map(String::from)
            .to_vec(),
        ),
        (
            "pacat",
            vec![
                "--playback".to_string(),
                "--raw".to_string(),
                "--format=s16le".to_string(),
                format!("--rate={rate}"),
                "--channels=2".to_string(),
                format!("--latency-msec={latency}"),
                "--client-name=jff".to_string(),
                format!("--stream-name={title}"),
            ],
        ),
    ]
}

/// Start the first player that exists. Its standard input is returned separately.
fn spawn_player(title: &str) -> Option<(Child, std::process::ChildStdin)> {
    for (program, args) in players(title) {
        let spawned = Command::new(program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                if let Some(stdin) = child.stdin.take() {
                    // Whatever sits in the pipe cannot be dropped, so it must not hold much.
                    if let Err(err) = rustix::pipe::fcntl_setpipe_size(&stdin, PIPE_BYTES) {
                        tracing::debug!("phone-cast: cannot shrink the audio pipe: {err}");
                    }
                    tracing::info!("phone-cast: sound plays through {program}");
                    return Some((child, stdin));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!("phone-cast: cannot start {program}: {err}"),
        }
    }
    None
}

/// Wait for a chunk. `None` once closed.
fn next_chunk(shared: &Shared) -> Option<Vec<u8>> {
    let mut state = lock(&shared.state);
    loop {
        if state.closed {
            return None;
        }
        if let Some(chunk) = state.backlog.pop() {
            return Some(chunk);
        }
        state = shared
            .wake
            .wait(state)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

fn run(shared: &Shared, title: &str) {
    // Nothing starts before the first sound arrives.
    let Some(first) = next_chunk(shared) else {
        return;
    };
    let Some((child, mut stdin)) = spawn_player(title) else {
        tracing::warn!(
            "phone-cast: no sound, install pipewire (`pw-cat`) or pulseaudio-utils (`pacat`)"
        );
        lock(&shared.state).closed = true;
        return;
    };
    *lock(&shared.child) = Some(child);
    // `Drop` may have run while the player was starting: it found no child to kill.
    if lock(&shared.state).closed {
        finish(shared);
        return;
    }
    shared.playing.store(true, Ordering::Relaxed);

    let mut chunk = Some(first);
    while let Some(pcm) = chunk {
        if stdin.write_all(&pcm).is_err() {
            break;
        }
        chunk = next_chunk(shared);
    }
    shared.playing.store(false, Ordering::Relaxed);
    // From here on `push` drops the sound instead of queueing it for nobody.
    lock(&shared.state).closed = true;
    drop(stdin);
    finish(shared);
}

/// Kill and reap the player.
fn finish(shared: &Shared) {
    let child = lock(&shared.child).take();
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}
