//! Fast GPU-backed H.264, H.265 or AV1 streaming of a window (`window-stream`) or a monitor (`output-stream`).
//!
//! Renders a single window directly into a 3-slot GBM dmabuf ring on the GPU (TTY backend) with
//! zero CPU readback, converts BGRA/BGRX -> NV12 (BT.709) on the GPU via `scale_vaapi`, and
//! encodes low-latency H.264 Annex-B Access Units (zero B-frames, inline SPS/PPS on every IDR)
//! with `h264_vaapi` on a background thread. Automatically falls back to linear modifiers or
//! `libx264` (`ultrafast` + `zerolatency`) on software/winit backends or when VAAPI is missing.
//! H.265 and AV1 are for clients that ask for them (`video=`), and only from the GPU. So is HDR
//! (`hdr=on`): what is on an HDR monitor, as 10-bit PQ in BT.2020.

pub mod ffi;
pub mod h264;
pub mod ws;

use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags};
use smithay::backend::allocator::dmabuf::{AsDmabuf, Dmabuf};
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBuffer, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Allocator, Buffer as _, Fourcc, Modifier};
use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::calloop::channel::{channel, Event as ChannelEvent, Sender as LoopSender};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::LoopHandle;
use smithay::utils::{DeviceFd, IsAlive};

use crate::app::{Backend, BACKGROUND};
use crate::feature::outputs::output_rect;
use crate::feature::screenshot::{render_to_dmabuf, render_to_rgba_into, DamageTrack, OutputFrame};
use crate::primitives::color::ContentLight;
use crate::primitives::hdr_output::FinalPass;
use crate::primitives::json::json_str;
use crate::primitives::layout;
use crate::protocol::color_management::{capture_color, hdr_color, WorkingSpace};
use crate::protocol::image_copy::window_signature;
use crate::protocol::layer_shell::fullscreen_covers;
use crate::render::effects::gamut;
use crate::render::effects::hdr::{clear_color, linearize, StreamFrame};
use crate::render::elements::JffElement;
use crate::render::private;
use crate::state::JffState;

use self::ffi::Encoder;
use self::h264::{encode_ipc_header, EncodedAu, HeaderCache, FLAG_EOS, FLAG_KEYFRAME};
use self::ws::{WsHub, WsPolicy};

const RING_SLOTS: usize = 3;
const DEFAULT_FPS: u32 = 60;
const DEFAULT_BITRATE_KBPS: u32 = 8000;
const BITRATE_KBPS: std::ops::RangeInclusive<u32> = 100..=200_000;
const DEFAULT_QP: u32 = 22;
const MAX_IPC_QUEUE: usize = 4;

/// Encoder preference for `window-stream`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamCodec {
    Auto,
    Vaapi,
    X264,
}

impl StreamCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vaapi => "vaapi",
            Self::X264 => "x264",
        }
    }
}

/// What the pictures are encoded as. The numbers are those of `encode.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoFormat {
    #[default]
    H264 = 0,
    Hevc = 1,
    Av1 = 2,
}

impl VideoFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }
}

/// Wire format for IPC stream mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamFormat {
    /// Each frame is `[u32 BE len][u32 BE flags][u16 BE w][u16 BE h][u64 BE pts_us]` + payload.
    Framed,
    /// The encoded stream alone: Annex-B, or OBUs for AV1.
    Raw,
}

/// Output transport for `window-stream`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    Ipc(StreamFormat),
    WebSocket { bind: SocketAddr, detach: bool },
}

/// Where the WebSocket token comes from (`token=` on `window-stream`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenSpec {
    /// No token: any client that can reach the port and is not a browser page may watch.
    /// Only for a loopback address, and only when asked for with `token=none`: a stream with
    /// `ws=` gets `Auto` otherwise.
    None,
    /// jff makes a random one and reports it (and a ready-made `url`) in the reply.
    Auto,
    /// The caller's own secret.
    Fixed(String),
}

/// What the client of an IPC stream may ask for while it runs, one word a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamWord {
    Keyframe,
    /// Kilobits a second.
    Bitrate(u32),
}

/// One line of the client, `None` for anything else.
pub fn parse_stream_word(line: &[u8]) -> Option<StreamWord> {
    let mut words = std::str::from_utf8(line).ok()?.split_ascii_whitespace();
    let word = match (words.next()?, words.next()) {
        ("idr", None) => StreamWord::Keyframe,
        ("bitrate", Some(kbps)) => StreamWord::Bitrate(
            kbps.parse()
                .ok()
                .filter(|kbps| BITRATE_KBPS.contains(kbps))?,
        ),
        _ => return None,
    };
    words.next().is_none().then_some(word)
}

/// Options parsed from `window-stream ID [OPTIONS...]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamOptions {
    /// Window id, or `None` for the focused window.
    pub target: Option<u64>,
    /// The monitor to stream, in place of a window.
    pub output: Option<String>,
    /// Draw the pointer in the picture of a monitor.
    pub cursor: bool,
    /// Capture rate limit in frames per second (`0` = uncapped, capture on every commit).
    pub fps: u32,
    /// Target bitrate in kbps (`None` when `qp` is used).
    pub bitrate_kbps: Option<u32>,
    /// Constant quantizer / CRF (`None` when bitrate control is used).
    pub qp: Option<u32>,
    /// Optional maximum output dimensions `(max_w, max_h)`, preserving aspect ratio.
    pub max_size: Option<(u32, u32)>,
    /// Encoder backend preference.
    pub codec: StreamCodec,
    /// What the client can decode, the best first (`video=`). H.264 alone unless it says.
    pub video: Vec<VideoFormat>,
    /// The client can show HDR: what is on an HDR monitor goes to it as that (`hdr=`).
    pub hdr: bool,
    /// IPC binary stream or standalone RFC 6455 WebSocket server.
    pub mode: StreamMode,
    /// Shared secret for a WebSocket stream. Meaningless for IPC streams.
    pub ws_token: TokenSpec,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            target: None,
            output: None,
            cursor: true,
            fps: DEFAULT_FPS,
            bitrate_kbps: Some(DEFAULT_BITRATE_KBPS),
            qp: None,
            max_size: None,
            codec: StreamCodec::Auto,
            video: vec![VideoFormat::H264],
            hdr: false,
            mode: StreamMode::Ipc(StreamFormat::Framed),
            ws_token: TokenSpec::None,
        }
    }
}

impl StreamOptions {
    /// Frames a second, kilobits a second (0 for none) and quantizer for an encoder.
    fn rate(&self) -> (i32, i32, i32) {
        (
            if self.fps == 0 { 60 } else { self.fps as i32 },
            self.bitrate_kbps.unwrap_or(0) as i32,
            self.qp.unwrap_or(DEFAULT_QP) as i32,
        )
    }
}

/// Parse `HOST:PORT` or `PORT` for `ws=...`. A bare port listens on loopback only: a stream of
/// a window is a picture of the user's screen, so reaching it from the network has to be asked
/// for by naming the address (`0.0.0.0:PORT`), and then a token is required.
pub fn parse_ws_addr(spec: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = spec.parse::<u16>() {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    spec.parse::<SocketAddr>()
        .map_err(|_| format!("{spec:?} is not a port or HOST:PORT address"))
}

/// A `token=` value: `auto`, `none` (loopback only, checked by the caller), or 16 to 128
/// characters that survive a URL query unescaped.
pub fn parse_ws_token(value: &str) -> Result<TokenSpec, String> {
    match value {
        "auto" => return Ok(TokenSpec::Auto),
        "none" => return Ok(TokenSpec::None),
        _ => {}
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~');
    if !(16..=128).contains(&value.len()) || !value.chars().all(allowed) {
        return Err(
            "token must be `auto`, `none` (loopback only) or 16 to 128 characters from A-Z a-z 0-9 - . _ ~"
                .to_string(),
        );
    }
    Ok(TokenSpec::Fixed(value.to_string()))
}

/// Parse `WxH` for `max=WxH`.
pub fn parse_max_size(spec: &str) -> Result<(u32, u32), String> {
    let (w, h) = spec
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("{spec:?} is not WxH"))?;
    let parse_side = |s: &str| match s.parse::<u32>() {
        Ok(n) if (2..=8192).contains(&n) => Ok(n),
        _ => Err(format!("{s:?} is not a size from 2 to 8192")),
    };
    Ok((parse_side(w)?, parse_side(h)?))
}

/// `video=av1,hevc,h264`: what the client can decode, the best first.
fn parse_video(spec: &str) -> Result<Vec<VideoFormat>, String> {
    let mut formats = Vec::new();
    for word in spec.split(',') {
        let format = [VideoFormat::H264, VideoFormat::Hevc, VideoFormat::Av1]
            .into_iter()
            .find(|format| format.as_str() == word)
            .ok_or_else(|| format!("{word:?} is not h264, hevc or av1"))?;
        if !formats.contains(&format) {
            formats.push(format);
        }
    }
    Ok(formats)
}

/// Compute even output dimensions `>= 2` fitting inside `max_size` without enlarging.
pub fn compute_output_size(src: (i32, i32), max_size: Option<(u32, u32)>) -> (i32, i32) {
    let sw = src.0.max(2) as f64;
    let sh = src.1.max(2) as f64;
    let (w, h) = match max_size {
        Some((mw, mh)) if src.0 as u32 > mw || src.1 as u32 > mh => {
            let scale = (f64::from(mw) / sw).min(f64::from(mh) / sh).min(1.0);
            ((sw * scale).round() as i32, (sh * scale).round() as i32)
        }
        _ => (src.0, src.1),
    };
    ((w & !1).max(2), (h & !1).max(2))
}

/// Parse arguments after `window-stream`.
pub fn parse_stream_options(words: &[&str]) -> Result<StreamOptions, String> {
    let Some((first, rest)) = words.split_first() else {
        return Err(
            "window-stream needs a window ID (or `focused`) and optional parameters".to_string(),
        );
    };
    let target = if *first == "focused" {
        None
    } else {
        let id = first
            .parse::<u64>()
            .map_err(|_| format!("{first:?} is not a window id or `focused`"))?;
        Some(id)
    };

    parse_stream_rest(
        StreamOptions {
            target,
            ..StreamOptions::default()
        },
        rest,
    )
}

/// Parse arguments after `output-stream`.
pub fn parse_output_stream_options(words: &[&str]) -> Result<StreamOptions, String> {
    let Some((name, rest)) = words.split_first() else {
        return Err("output-stream needs a monitor and optional parameters".to_string());
    };
    parse_stream_rest(
        StreamOptions {
            output: Some(name.to_string()),
            ..StreamOptions::default()
        },
        rest,
    )
}

/// The parameters after the window or monitor.
fn parse_stream_rest(mut opts: StreamOptions, rest: &[&str]) -> Result<StreamOptions, String> {
    let mut saw_bitrate = false;
    let mut saw_qp = false;
    let mut ws_bind: Option<SocketAddr> = None;
    let mut ipc_format: Option<StreamFormat> = None;
    let mut detach = false;
    // `None` here means `token=` was not given, which is not the same as `token=none`.
    let mut ws_token: Option<TokenSpec> = None;

    for &word in rest {
        if word == "detach" {
            detach = true;
            continue;
        }
        let Some((key, value)) = word.split_once('=') else {
            return Err(format!("unknown stream option {word:?}"));
        };
        match key {
            "fps" => {
                let fps = value
                    .parse::<u32>()
                    .map_err(|_| format!("{value:?} is not a frame rate"))?;
                if fps > 240 {
                    return Err("fps must be 0 (uncapped) or 1..=240".to_string());
                }
                opts.fps = fps;
            }
            "bitrate" => {
                let kbps = value
                    .parse::<u32>()
                    .map_err(|_| format!("{value:?} is not a bitrate in kbps"))?;
                if !BITRATE_KBPS.contains(&kbps) {
                    return Err("bitrate must be 100..=200000 kbps".to_string());
                }
                opts.bitrate_kbps = Some(kbps);
                saw_bitrate = true;
            }
            "qp" => {
                let qp = value
                    .parse::<u32>()
                    .map_err(|_| format!("{value:?} is not a quantizer"))?;
                if !(1..=51).contains(&qp) {
                    return Err("qp must be 1..=51".to_string());
                }
                opts.qp = Some(qp);
                saw_qp = true;
            }
            "max" => {
                opts.max_size = Some(parse_max_size(value)?);
            }
            "codec" => {
                opts.codec = match value {
                    "auto" => StreamCodec::Auto,
                    "vaapi" => StreamCodec::Vaapi,
                    "x264" => StreamCodec::X264,
                    _ => return Err(format!("{value:?} is not auto, vaapi or x264")),
                };
            }
            "video" => opts.video = parse_video(value)?,
            "hdr" => {
                opts.hdr = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(format!("{value:?} is not on or off")),
                };
            }
            "format" => {
                ipc_format = Some(match value {
                    "framed" => StreamFormat::Framed,
                    "raw" => StreamFormat::Raw,
                    _ => return Err(format!("{value:?} is not framed or raw")),
                });
            }
            "ws" => {
                ws_bind = Some(parse_ws_addr(value)?);
            }
            "token" => {
                ws_token = Some(parse_ws_token(value)?);
            }
            "cursor" if opts.output.is_some() => {
                opts.cursor = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(format!("{value:?} is not on or off")),
                };
            }
            _ => return Err(format!("unknown stream option {key:?}")),
        }
    }

    if opts.codec == StreamCodec::X264 && !opts.video.contains(&VideoFormat::H264) {
        return Err("codec=x264 only makes h264".to_string());
    }
    if saw_qp && !saw_bitrate {
        opts.bitrate_kbps = None;
    }
    if ws_bind.is_some() && ipc_format.is_some() {
        return Err("format= cannot be combined with ws=".to_string());
    }
    if detach && ws_bind.is_none() {
        return Err("detach only applies to ws= streams".to_string());
    }
    if ws_token.is_some() && ws_bind.is_none() {
        return Err("token only applies to ws= streams".to_string());
    }
    // A stream of a window is a picture of the screen, so a WebSocket stream is protected unless
    // the caller says otherwise, and only a loopback one may say so.
    opts.ws_token = match (ws_bind, ws_token) {
        (None, _) => TokenSpec::None,
        (Some(bind), Some(TokenSpec::None)) if !bind.ip().is_loopback() => {
            return Err(
                "a stream reachable from the network needs a token: use token=auto or your own secret"
                    .to_string(),
            );
        }
        (Some(_), Some(token)) => token,
        (Some(_), None) => TokenSpec::Auto,
    };
    opts.mode = match ws_bind {
        Some(bind) => StreamMode::WebSocket { bind, detach },
        None => StreamMode::Ipc(ipc_format.unwrap_or(StreamFormat::Framed)),
    };
    Ok(opts)
}

/// The turn a picture taken at `now` counts for, `last` being the one before: on the grid of `fps`
/// while pictures keep up with it, so early ones do not add up to a higher rate, else `now`.
pub fn capture_turn(last: Instant, now: Instant, fps: u32) -> Instant {
    if fps == 0 {
        return now;
    }
    let step = Duration::from_secs(1) / fps;
    let turn = last + step;
    if now < turn + step {
        turn.min(now + step / 4)
    } else {
        now
    }
}

enum StreamWake {
    Wake,
    EncoderFailed(u64, String),
}

enum EncoderJob {
    DmabufFrame {
        slot: usize,
        fd: Arc<OwnedFd>,
        size: u64,
        nplanes: u32,
        offsets: [u32; 4],
        pitches: [u32; 4],
        fourcc: u32,
        modifier: u64,
        pts_us: i64,
        force_idr: bool,
    },
    CpuFrame {
        slot: usize,
        stride: i32,
        pts_us: i64,
        force_idr: bool,
    },
    Reconfigure {
        encoder: Box<Encoder>,
        out_w: u16,
        out_h: u16,
    },
    /// Kilobits a second from the next frame on.
    Bitrate(u32),
    Stop,
}

struct GbmSlot {
    _bo: GbmBuffer,
    dmabuf: Dmabuf,
    fd: Arc<OwnedFd>,
    size: u64,
    nplanes: u32,
    offsets: [u32; 4],
    pitches: [u32; 4],
    fourcc: u32,
    modifier: u64,
}

enum CaptureRing {
    Gbm {
        slots: Vec<GbmSlot>,
        fourcc: Fourcc,
        linear_only: bool,
    },
    Cpu {
        buffers: Vec<Arc<Mutex<Vec<u8>>>>,
    },
}

struct IpcSinkInner {
    /// The frames to write, whether to stop, and whether frames were dropped: then nothing goes
    /// out until a keyframe, a delta frame alone can't be decoded.
    state: Mutex<(VecDeque<Arc<EncodedAu>>, bool, bool)>,
    wake: Condvar,
}

struct IpcDelivery {
    inner: Arc<IpcSinkInner>,
    thread: Option<JoinHandle<()>>,
}

impl IpcDelivery {
    fn start(
        mut conn: UnixStream,
        format: StreamFormat,
        initial: Option<Arc<EncodedAu>>,
        on_need_keyframe: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let mut queue = VecDeque::with_capacity(MAX_IPC_QUEUE);
        if let Some(au) = initial {
            queue.push_back(au);
        }
        let inner = Arc::new(IpcSinkInner {
            state: Mutex::new((queue, false, false)),
            wake: Condvar::new(),
        });
        let bg = Arc::clone(&inner);
        let thread = thread::Builder::new()
            .name("jff-stream-ipc".to_string())
            .spawn(move || {
                let mut peer_closed = false;
                loop {
                    let item = {
                        let mut guard = bg.state.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.0.is_empty() && !guard.1 {
                            guard = bg.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if let Some(au) = guard.0.pop_front() {
                            Some(au)
                        } else if guard.1 {
                            None
                        } else {
                            continue;
                        }
                    };
                    match item {
                        Some(au) => {
                            let ok = match format {
                                StreamFormat::Framed => {
                                    let flags = if au.is_key { FLAG_KEYFRAME } else { 0 };
                                    let hdr = encode_ipc_header(
                                        au.data.len() as u32,
                                        flags,
                                        au.width,
                                        au.height,
                                        au.pts_us,
                                    );
                                    write_unix_all(&mut conn, &hdr)
                                        && write_unix_all(&mut conn, &au.data)
                                }
                                StreamFormat::Raw => write_unix_all(&mut conn, &au.data),
                            };
                            if !ok {
                                peer_closed = true;
                                break;
                            }
                        }
                        None => break,
                    }
                }
                if !peer_closed && format == StreamFormat::Framed {
                    let eos = encode_ipc_header(0, FLAG_EOS, 0, 0, 0);
                    let _ = write_unix_all(&mut conn, &eos);
                }
                let _ = conn.shutdown(std::net::Shutdown::Both);
            })
            .ok();
        let _ = on_need_keyframe;
        Self { inner, thread }
    }

    fn push(&self, au: &Arc<EncodedAu>, on_need_keyframe: &dyn Fn()) {
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.1 {
            return;
        }
        if au.is_key {
            guard.2 = false;
        } else if guard.2 {
            return;
        }
        if guard.0.len() >= MAX_IPC_QUEUE {
            guard.0.clear();
            if au.is_key {
                guard.0.push_back(Arc::clone(au));
            } else {
                guard.2 = true;
                on_need_keyframe();
                return;
            }
        } else {
            guard.0.push_back(Arc::clone(au));
        }
        self.inner.wake.notify_one();
    }

    fn stop(&mut self) {
        {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.1 = true;
            self.inner.wake.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IpcDelivery {
    fn drop(&mut self) {
        self.stop();
    }
}

fn write_unix_all(stream: &mut UnixStream, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => return false,
            Ok(n) => data = &data[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                let mut pfd = [PollFd::new(stream, PollFlags::OUT)];
                if poll(
                    &mut pfd,
                    Some(&rustix::event::Timespec {
                        tv_sec: 0,
                        tv_nsec: 250_000_000,
                    }),
                )
                .is_err()
                {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

enum Source {
    Window { id: u64, window: Window },
    Output(Output),
}

impl Source {
    fn window(&self) -> Option<&Window> {
        match self {
            Self::Window { window, .. } => Some(window),
            Self::Output(_) => None,
        }
    }

    fn window_id(&self) -> Option<u64> {
        match self {
            Self::Window { id, .. } => Some(*id),
            Self::Output(_) => None,
        }
    }

    /// The `id` or `output` member of a reply.
    fn json(&self) -> String {
        match self {
            Self::Window { id, .. } => format!("\"id\":{id}"),
            Self::Output(output) => format!("\"output\":{}", json_str(&output.name())),
        }
    }
}

/// What the next frame draws.
struct Picture {
    elements: Vec<JffElement>,
    scale: f64,
    size: (i32, i32),
    clear: [f32; 4],
    /// The elements are in the working space of this pass.
    hdr: Option<PictureHdr>,
    /// The colors the elements were built for, until they are drawn.
    _frame: Option<OutputFrame>,
}

struct PictureHdr {
    pass: FinalPass,
    lights: Vec<(Id, ContentLight)>,
}

impl Picture {
    /// `frame` is only used in HDR.
    fn draw(
        &self,
        renderer: &mut GlesRenderer,
        dmabuf: &mut Dmabuf,
        frame: &mut StreamFrame,
    ) -> Result<(), String> {
        let Some(hdr) = &self.hdr else {
            return render_to_dmabuf(
                renderer,
                dmabuf,
                self.size,
                self.scale,
                &self.elements,
                self.clear,
            );
        };
        let element = frame.render(
            renderer,
            self.size.into(),
            self.scale,
            &self.elements,
            self.clear,
            &hdr.lights,
            hdr.pass,
        )?;
        render_to_dmabuf(renderer, dmabuf, self.size, 1.0, &[element], [0.0; 4])
    }
}

struct ActiveStream {
    stream_id: u64,
    source: Source,
    /// The monitor was drawn since the last look.
    drawn: bool,
    opts: StreamOptions,
    src_size: (i32, i32),
    out_size: (u16, u16),
    gpu: bool,
    encoder_name: String,
    video: VideoFormat,
    /// `Some` while the stream is HDR.
    hdr: Option<StreamFrame>,
    ring: CaptureRing,
    slot_busy: Arc<[AtomicBool; RING_SLOTS]>,
    missed_while_busy: Arc<AtomicBool>,
    force_idr: Arc<AtomicBool>,
    frames_sent: Arc<AtomicU64>,
    damage: DamageTrack,
    last_sig: Option<Vec<smithay::backend::renderer::utils::CommitCounter>>,
    started: Instant,
    last_capture: Instant,
    throttled: bool,
    timer_armed: bool,
    tx: SyncSender<EncoderJob>,
    encoder_thread: Option<JoinHandle<()>>,
    ws_hub: Option<Arc<WsHub>>,
    ipc_delivery: Option<Arc<IpcDelivery>>,
}

impl ActiveStream {
    fn shutdown(&mut self) {
        let _ = self.tx.send(EncoderJob::Stop);
        if let Some(handle) = self.encoder_thread.take() {
            let _ = handle.join();
        }
        if let Some(delivery) = self.ipc_delivery.take() {
            if let Ok(mut d) = Arc::try_unwrap(delivery) {
                d.stop();
            }
        }
        if let Some(ws) = self.ws_hub.take() {
            if let Ok(mut hub) = Arc::try_unwrap(ws) {
                hub.stop();
            }
        }
    }

    fn stop(mut self) {
        self.shutdown();
    }

    fn mode_label(&self) -> &'static str {
        match self.opts.mode {
            StreamMode::Ipc(StreamFormat::Framed) => "ipc-framed",
            StreamMode::Ipc(StreamFormat::Raw) => "ipc-raw",
            StreamMode::WebSocket { .. } => "websocket",
        }
    }

    fn info_json(&self) -> String {
        let (ws_listen, ws_port, ws_clients) = match &self.ws_hub {
            Some(ws) => {
                let addr = ws.local_addr();
                (
                    json_str(&addr.to_string()),
                    addr.port().to_string(),
                    ws.client_count().to_string(),
                )
            }
            None => ("null".to_string(), "null".to_string(), "0".to_string()),
        };
        format!(
            "{{\"stream_id\":{},\"window_id\":{},\"output\":{},\"width\":{},\"height\":{},\"fps\":{},\"gpu\":{},\"encoder\":{},\"video\":{},\"hdr\":{},\"mode\":{},\"listen\":{ws_listen},\"port\":{ws_port},\"clients\":{ws_clients},\"frames\":{}}}",
            self.stream_id,
            self.source
                .window_id()
                .map_or_else(|| "null".to_string(), |id| id.to_string()),
            match &self.source {
                Source::Output(output) => json_str(&output.name()),
                Source::Window { .. } => "null".to_string(),
            },
            self.out_size.0,
            self.out_size.1,
            self.opts.fps,
            self.gpu,
            json_str(&self.encoder_name),
            json_str(self.video.as_str()),
            self.hdr.is_some(),
            json_str(self.mode_label()),
            self.frames_sent.load(Ordering::Relaxed),
        )
    }
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub struct WindowStreamManager {
    streams: Vec<ActiveStream>,
    next_id: u64,
    wake_tx: Option<LoopSender<StreamWake>>,
    /// The timer that sends frame callbacks to streamed windows on monitors that are off runs.
    dark_pump: bool,
}

impl WindowStreamManager {
    pub fn new(loop_handle: &LoopHandle<'static, JffState>) -> Self {
        let (sender, receiver) = channel::<StreamWake>();
        let wake_tx = match loop_handle.insert_source(receiver, |event, _, state| {
            if let ChannelEvent::Msg(msg) = event {
                match msg {
                    StreamWake::Wake => {
                        state.service_window_streams();
                    }
                    StreamWake::EncoderFailed(id, why) => {
                        tracing::warn!("window-stream {id} encoder stopped: {why}");
                        state.stop_window_stream(id);
                    }
                }
            }
        }) {
            Ok(_) => Some(sender),
            Err(err) => {
                tracing::warn!("window-stream wakeup source failed: {err}");
                None
            }
        };
        Self {
            streams: Vec::new(),
            next_id: 1,
            wake_tx,
            dark_pump: false,
        }
    }

    /// Whether a window is streamed.
    pub(crate) fn watch_windows(&self) -> bool {
        self.streams.iter().any(|s| s.source.window().is_some())
    }

    /// A frame was made for `output`: a stream of it may have something new.
    pub fn output_drawn(&mut self, output: &Output) {
        for s in &mut self.streams {
            s.drawn |= matches!(&s.source, Source::Output(o) if o == output);
        }
    }

    pub fn list_json(&self) -> String {
        let items: Vec<String> = self.streams.iter().map(ActiveStream::info_json).collect();
        format!("{{\"ok\":true,\"streams\":[{}]}}\n", items.join(","))
    }
}

fn drm_render_node_path(node: smithay::backend::drm::DrmNode) -> Result<String, String> {
    if let Some(path) = node.dev_path() {
        return Ok(path.to_string_lossy().into_owned());
    }
    let target = node.dev_id();
    let entries =
        std::fs::read_dir("/dev/dri").map_err(|err| format!("cannot list /dev/dri: {err}"))?;
    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        if let Ok(meta) = std::fs::metadata(&path) {
            use std::os::unix::fs::MetadataExt;
            if meta.rdev() == target {
                return Ok(path.to_string_lossy().into_owned());
            }
        }
    }
    Err("cannot locate DRM render node in /dev/dri".to_string())
}

fn allocate_gbm_ring(
    gbm: &GbmDevice<DeviceFd>,
    src_size: (i32, i32),
    fourcc: Fourcc,
    modifiers: &[Modifier],
    linear_only: bool,
) -> Result<CaptureRing, String> {
    let mut flags = GbmBufferFlags::RENDERING;
    if linear_only {
        flags |= GbmBufferFlags::LINEAR;
    }
    let mods = if linear_only {
        vec![Modifier::Linear]
    } else {
        modifiers.to_vec()
    };
    let mut allocator = GbmAllocator::new(gbm.clone(), flags);
    let mut slots = Vec::with_capacity(RING_SLOTS);
    for _ in 0..RING_SLOTS {
        let bo = allocator
            .create_buffer(src_size.0 as u32, src_size.1 as u32, fourcc, &mods)
            .map_err(|err| format!("could not allocate GBM buffer: {err}"))?;
        let dmabuf = bo
            .export()
            .map_err(|err| format!("could not export GBM buffer as dmabuf: {err}"))?;
        let handle = dmabuf
            .handles()
            .next()
            .ok_or_else(|| "exported dmabuf has no file descriptor".to_string())?;
        let fd =
            rustix::io::dup(handle).map_err(|err| format!("could not dup dmabuf fd: {err}"))?;
        let mut offsets = [0u32; 4];
        let mut pitches = [0u32; 4];
        let mut nplanes = 0usize;
        for (i, (off, stride)) in dmabuf.offsets().zip(dmabuf.strides()).take(4).enumerate() {
            offsets[i] = off;
            pitches[i] = stride;
            nplanes = i + 1;
        }
        let modifier: u64 = dmabuf.format().modifier.into();
        let size = rustix::fs::seek(&fd, rustix::fs::SeekFrom::End(0))
            .unwrap_or(0)
            .max(u64::from(pitches[0]) * src_size.1 as u64);
        slots.push(GbmSlot {
            _bo: bo,
            dmabuf,
            fd: Arc::new(fd),
            size,
            nplanes: nplanes as u32,
            offsets,
            pitches,
            fourcc: fourcc as u32,
            modifier,
        });
    }
    Ok(CaptureRing::Gbm {
        slots,
        fourcc,
        linear_only,
    })
}

fn allocate_cpu_ring() -> CaptureRing {
    CaptureRing::Cpu {
        buffers: (0..RING_SLOTS)
            .map(|_| Arc::new(Mutex::new(Vec::new())))
            .collect(),
    }
}

fn pick_vaapi_format(renderer: &GlesRenderer, hdr: bool) -> Option<(Fourcc, Vec<Modifier>)> {
    let render_formats = renderer.egl_context().dmabuf_render_formats();
    // FFmpeg takes no other 10-bit one
    let codes: &[Fourcc] = match hdr {
        true => &[Fourcc::Xrgb2101010],
        false => &[Fourcc::Xrgb8888, Fourcc::Argb8888],
    };
    for &code in codes {
        let modifiers: Vec<Modifier> = render_formats
            .iter()
            .filter(|fmt| fmt.code == code)
            .map(|fmt| fmt.modifier)
            .collect();
        if !modifiers.is_empty() {
            return Some((code, modifiers));
        }
    }
    None
}

/// A stream that gave its first picture.
struct Opened {
    ring: CaptureRing,
    enc: Encoder,
    src_size: (i32, i32),
    out_size: (u16, u16),
    first_au: Option<Arc<EncodedAu>>,
    /// `Some` for an HDR stream.
    hdr: Option<StreamFrame>,
}

/// The first of the formats the client takes that this GPU can encode.
fn open_and_probe_vaapi(
    state: &mut JffState,
    source: &Source,
    opts: &StreamOptions,
    hdr: bool,
) -> Result<Opened, String> {
    let picture = state.stream_picture(source, opts.cursor, hdr)?;
    let src_size = picture.size;
    let (out_w, out_h) = compute_output_size(src_size, opts.max_size);
    let (fps_hint, bitrate, qp) = opts.rate();
    let peak = picture.hdr.as_ref().map(|hdr| hdr.pass.peak as u32);

    let Backend::Tty(tty) = &mut state.backend else {
        return Err("VAAPI requires the TTY backend".to_string());
    };
    let node = tty.render_node().ok_or("no DRM render node available")?;
    let dev_path = drm_render_node_path(node)?;
    let (fourcc, modifiers) =
        pick_vaapi_format(&tty.renderer, hdr).ok_or("the renderer offers no format for it")?;
    let gbm = tty.primary_gbm().clone();

    let mut why = "this GPU cannot encode it".to_string();
    let mut frame = StreamFrame::default();
    // every format on a picture as it is, then on a linear one
    let tries = [false, true]
        .into_iter()
        .flat_map(|linear| opts.video.iter().map(move |video| (linear, *video)))
        .filter(|(_, video)| !hdr || *video != VideoFormat::H264);
    for (linear, video) in tries {
        let mut ring = match allocate_gbm_ring(&gbm, src_size, fourcc, &modifiers, linear) {
            Ok(ring) => ring,
            Err(err) => {
                why = err;
                continue;
            }
        };
        let CaptureRing::Gbm { slots, .. } = &mut ring else {
            unreachable!();
        };
        let slot = &mut slots[0];
        let mut cache = HeaderCache::new(video);
        let mut first_au = None;
        let probe = picture
            .draw(state.backend.renderer(), &mut slot.dmabuf, &mut frame)
            .and_then(|()| {
                Encoder::open_vaapi(
                    &dev_path,
                    video,
                    peak,
                    src_size.0,
                    src_size.1,
                    out_w,
                    out_h,
                    fourcc as u32,
                    fps_hint,
                    bitrate,
                    qp,
                )
            })
            .and_then(|mut enc| {
                cache.seed_extradata(enc.extradata());
                enc.push_dmabuf(
                    slot.fd.as_raw_fd(),
                    slot.size,
                    slot.nplanes,
                    &slot.offsets,
                    &slot.pitches,
                    slot.fourcc,
                    slot.modifier,
                    0,
                    true,
                    &mut |data, is_key, pts| {
                        let (norm, key) = cache.normalize(data, is_key);
                        first_au = Some(Arc::new(EncodedAu {
                            data: norm.into_owned(),
                            is_key: key,
                            width: out_w as u16,
                            height: out_h as u16,
                            pts_us: pts.max(0) as u64,
                        }));
                    },
                )?;
                Ok(enc)
            });
        match probe {
            Ok(enc) if first_au.is_none() && video != VideoFormat::H264 => {
                why = format!("{} holds pictures back", enc.codec_name());
            }
            Ok(enc) => {
                return Ok(Opened {
                    ring,
                    enc,
                    src_size,
                    out_size: (out_w as u16, out_h as u16),
                    first_au,
                    hdr: hdr.then_some(frame),
                });
            }
            Err(err) => why = err,
        }
    }
    Err(why)
}

fn open_and_probe_encoder(
    state: &mut JffState,
    source: &Source,
    opts: &StreamOptions,
) -> Result<Opened, String> {
    let _private = source.window().map(|_| private::enter(state.private_now()));
    let mut vaapi_err: Option<String> = None;
    if opts.codec != StreamCodec::X264 {
        let hdr = opts.hdr && state.stream_hdr(source).is_some();
        for hdr in [true, false].into_iter().filter(|now| hdr || !now) {
            match open_and_probe_vaapi(state, source, opts, hdr) {
                Ok(opened) => return Ok(opened),
                Err(err) if hdr => tracing::info!("stream: no HDR, it will be SDR: {err}"),
                Err(err) => vaapi_err = Some(err),
            }
        }
    }

    if opts.codec == StreamCodec::Vaapi || !opts.video.contains(&VideoFormat::H264) {
        return Err(vaapi_err.unwrap_or_else(|| "this GPU cannot encode it".to_string()));
    }

    let picture = state.stream_picture(source, opts.cursor, false)?;
    let (elements, scale, src_size) = (&picture.elements, picture.scale, picture.size);
    let (out_w, out_h) = compute_output_size(src_size, opts.max_size);
    let (fps_hint, bitrate, qp) = opts.rate();

    // CPU fallback (libx264 ultrafast zerolatency)
    let mut ring = allocate_cpu_ring();
    let CaptureRing::Cpu { buffers } = &mut ring else {
        unreachable!();
    };
    {
        let mut buf = buffers[0].lock().unwrap_or_else(|e| e.into_inner());
        render_to_rgba_into(
            state.backend.renderer(),
            src_size,
            scale,
            elements,
            picture.clear,
            &mut buf,
        )?;
    }
    let mut enc = Encoder::open_x264(src_size.0, src_size.1, out_w, out_h, fps_hint, bitrate, qp)
        .map_err(|err| match vaapi_err {
        Some(v) => format!("{err} (VAAPI also failed: {v})"),
        None => err,
    })?;
    let mut cache = HeaderCache::default();
    cache.seed_extradata(enc.extradata());
    let mut first_au = None;
    {
        let buf = buffers[0].lock().unwrap_or_else(|e| e.into_inner());
        enc.push_rgba(&buf, src_size.0 * 4, 0, true, &mut |data, is_key, pts| {
            let (norm, key) = cache.normalize(data, is_key);
            first_au = Some(Arc::new(EncodedAu {
                data: norm.into_owned(),
                is_key: key,
                width: out_w as u16,
                height: out_h as u16,
                pts_us: pts.max(0) as u64,
            }));
        })?;
    }
    Ok(Opened {
        ring,
        enc,
        src_size,
        out_size: (out_w as u16, out_h as u16),
        first_au,
        hdr: None,
    })
}

impl JffState {
    /// How the monitor of `source` is drawn while it is HDR.
    fn stream_hdr(&self, source: &Source) -> Option<(WorkingSpace, FinalPass)> {
        match source {
            Source::Window { window, .. } => self.hdr_capture(&self.window_monitor(window)?),
            Source::Output(output) => self.hdr_capture(output),
        }
    }

    /// What a stream of `source` shows now.
    fn stream_picture(
        &mut self,
        source: &Source,
        cursor: bool,
        hdr: bool,
    ) -> Result<Picture, String> {
        if !hdr {
            return self.stream_elements(source, cursor, None);
        }
        let (space, pass) = self
            .stream_hdr(source)
            .ok_or("the monitor is not shown as HDR")?;
        let _collecting = gamut::collect_content_light(true);
        let mut picture = self.stream_elements(source, cursor, Some(space))?;
        let elements = std::mem::take(&mut picture.elements);
        picture.elements = linearize(self.backend.renderer(), elements, space);
        picture.clear = clear_color(space, picture.clear);
        picture.hdr = Some(PictureHdr {
            pass,
            lights: gamut::take_content_light(),
        });
        Ok(picture)
    }

    fn stream_elements(
        &mut self,
        source: &Source,
        cursor: bool,
        hdr: Option<WorkingSpace>,
    ) -> Result<Picture, String> {
        match source {
            Source::Window { window, .. } => {
                let color = capture_color(&self.config);
                let color = match hdr {
                    Some(space) => Some(hdr_color(color, space)),
                    None => color,
                };
                let _scope = hdr.map(|_| gamut::enter(color));
                if let Some(toplevel) = window.toplevel().filter(|_| hdr.is_some()) {
                    gamut::note_content_light(toplevel.wl_surface());
                }
                let (elements, scale, size) = self.window_surface_elements(window, color, 1.0)?;
                Ok(Picture {
                    elements,
                    scale,
                    size: (size.w, size.h),
                    clear: [0.0, 0.0, 0.0, 1.0],
                    hdr: None,
                    _frame: None,
                })
            }
            Source::Output(output) => {
                let mut frame = self.output_live_frame(output, cursor, hdr)?;
                Ok(Picture {
                    elements: std::mem::take(&mut frame.elements),
                    scale: frame.scale,
                    size: frame.size,
                    clear: BACKGROUND,
                    hdr: None,
                    _frame: Some(frame),
                })
            }
        }
    }

    /// Start a `window-stream` or `output-stream` session and return `(stream_id, detach)`.
    /// Writes the initial JSON line directly to `conn` before any binary data is sent.
    pub(crate) fn start_window_stream(
        &mut self,
        conn: &UnixStream,
        opts: StreamOptions,
    ) -> Result<(u64, bool), String> {
        let source = match &opts.output {
            Some(name) => Source::Output(
                self.outputs
                    .iter()
                    .find(|output| output.name() == *name)
                    .cloned()
                    .ok_or_else(|| format!("no monitor named {name:?}"))?,
            ),
            None => {
                let window = self.target_window(opts.target)?;
                let id = window
                    .user_data()
                    .get::<crate::ipc::WindowId>()
                    .map(|id| id.0)
                    .ok_or_else(|| "window has no id".to_string())?;
                Source::Window { id, window }
            }
        };
        let subject = source.json();

        let Opened {
            ring,
            enc,
            src_size,
            out_size,
            first_au: initial_au,
            hdr,
        } = open_and_probe_encoder(self, &source, &opts)?;

        let gpu = enc.is_vaapi();
        let encoder_name = enc.codec_name().to_string();
        let video = enc.video();
        let video_json = format!("{},\"hdr\":{}", json_str(video.as_str()), hdr.is_some());
        let stream_id = self.window_streams.next_id;
        self.window_streams.next_id += 1;

        let slot_busy = Arc::new([
            AtomicBool::new(false),
            AtomicBool::new(false),
            AtomicBool::new(false),
        ]);
        let missed_while_busy = Arc::new(AtomicBool::new(false));
        let force_idr = Arc::new(AtomicBool::new(false));
        let frames_sent = Arc::new(AtomicU64::new(u64::from(initial_au.is_some())));

        let wake_tx = self.window_streams.wake_tx.clone();
        let force_idr_cb = Arc::clone(&force_idr);
        let wake_cb = wake_tx.clone();
        let on_need_keyframe: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            force_idr_cb.store(true, Ordering::Release);
            if let Some(tx) = &wake_cb {
                let _ = tx.send(StreamWake::Wake);
            }
        });

        let (ws_hub, ipc_delivery, json_reply, detach) = match opts.mode {
            StreamMode::WebSocket { bind, detach } => {
                let token = match &opts.ws_token {
                    TokenSpec::None => None,
                    TokenSpec::Auto => Some(
                        ws::random_token()
                            .map_err(|err| format!("could not make a WebSocket token: {err}"))?,
                    ),
                    TokenSpec::Fixed(token) => Some(token.clone()),
                };
                let policy = WsPolicy {
                    token: token.clone(),
                    ..WsPolicy::default()
                };
                let hub = Arc::new(
                    WsHub::bind_with(bind, policy, Arc::clone(&on_need_keyframe))
                        .map_err(|err| format!("could not bind WebSocket {bind}: {err}"))?,
                );
                let local = hub.local_addr();
                if !local.ip().is_loopback() {
                    tracing::warn!(
                        "window-stream {stream_id}: {local} is plain ws:// (no TLS), the video and the token are not encrypted on the network; tunnel it (ssh -L, a VPN) unless this is a network you trust"
                    );
                }
                // The token is URL-safe (see `parse_ws_token`, `random_token`), so it goes into
                // the query as is. `url` is the one address a client has to be given.
                let url = match &token {
                    Some(token) => format!("ws://{local}/?token={token}"),
                    None => format!("ws://{local}"),
                };
                let token_json = token
                    .as_deref()
                    .map_or_else(|| "null".to_string(), json_str);
                let reply = format!(
                    "{{\"ok\":true,\"stream\":\"websocket\",\"stream_id\":{stream_id},{subject},\"listen\":{},\"port\":{},\"url\":{},\"width\":{},\"height\":{},\"fps\":{},\"gpu\":{gpu},\"encoder\":{},\"video\":{video_json},\"token\":{}}}\n",
                    json_str(&local.to_string()),
                    local.port(),
                    json_str(&url),
                    out_size.0,
                    out_size.1,
                    opts.fps,
                    json_str(&encoder_name),
                    token_json,
                );
                let mut w = conn
                    .try_clone()
                    .map_err(|err| format!("cannot clone IPC socket: {err}"))?;
                if !write_unix_all(&mut w, reply.as_bytes()) {
                    return Err("client closed IPC socket before reply".to_string());
                }
                (Some(hub), None, reply, detach)
            }
            StreamMode::Ipc(fmt) => {
                let fmt_str = match fmt {
                    StreamFormat::Framed => "framed",
                    StreamFormat::Raw => "raw",
                };
                let kind = match &source {
                    Source::Window { .. } => "window",
                    Source::Output(_) => "output",
                };
                let reply = format!(
                    "{{\"ok\":true,\"stream\":\"{kind}\",\"stream_id\":{stream_id},{subject},\"format\":{},\"width\":{},\"height\":{},\"fps\":{},\"gpu\":{gpu},\"encoder\":{},\"video\":{video_json},\"live_bitrate\":{}}}\n",
                    json_str(fmt_str),
                    out_size.0,
                    out_size.1,
                    opts.fps,
                    json_str(&encoder_name),
                    opts.bitrate_kbps.is_some(),
                );
                // Write the initial JSON line synchronously BEFORE spawning the binary delivery
                // thread so the JSON header strictly precedes any video bytes.
                let mut w = conn
                    .try_clone()
                    .map_err(|err| format!("cannot clone IPC socket: {err}"))?;
                if !write_unix_all(&mut w, reply.as_bytes()) {
                    return Err("client closed IPC socket before reply".to_string());
                }
                let delivery = Arc::new(IpcDelivery::start(
                    w,
                    fmt,
                    initial_au,
                    Arc::clone(&on_need_keyframe),
                ));
                (None, Some(delivery), reply, false)
            }
        };

        let cpu_buffers: Option<Vec<Arc<Mutex<Vec<u8>>>>> = match &ring {
            CaptureRing::Cpu { buffers } => Some(buffers.clone()),
            CaptureRing::Gbm { .. } => None,
        };

        let (tx, rx) = mpsc::sync_channel::<EncoderJob>(8);
        let busy_bg = Arc::clone(&slot_busy);
        let missed_bg = Arc::clone(&missed_while_busy);
        let frames_bg = Arc::clone(&frames_sent);
        let ws_bg = ws_hub.clone();
        let ipc_bg = ipc_delivery.clone();
        let wake_bg = wake_tx;
        let need_idr_bg = Arc::clone(&on_need_keyframe);

        struct Emitter {
            cur_w: u16,
            cur_h: u16,
            cache: HeaderCache,
            frames_bg: Arc<AtomicU64>,
            ws_bg: Option<Arc<WsHub>>,
            ipc_bg: Option<Arc<IpcDelivery>>,
            need_idr_bg: Arc<dyn Fn() + Send + Sync>,
        }

        impl Emitter {
            fn emit(&mut self, data: &[u8], is_key: bool, pts: i64) {
                let (norm, key) = self.cache.normalize(data, is_key);
                let au = Arc::new(EncodedAu {
                    data: norm.into_owned(),
                    is_key: key,
                    width: self.cur_w,
                    height: self.cur_h,
                    pts_us: pts.max(0) as u64,
                });
                self.frames_bg.fetch_add(1, Ordering::Relaxed);
                if let Some(ws) = &self.ws_bg {
                    ws.broadcast(&au);
                }
                if let Some(ipc) = &self.ipc_bg {
                    ipc.push(&au, &*self.need_idr_bg);
                }
            }
        }

        let encoder_thread = thread::Builder::new()
            .name(format!("jff-enc-{stream_id}"))
            .spawn(move || {
                let mut enc = enc;
                let mut cache = HeaderCache::new(enc.video());
                cache.seed_extradata(enc.extradata());
                let mut emitter = Emitter {
                    cur_w: out_size.0,
                    cur_h: out_size.1,
                    cache,
                    frames_bg,
                    ws_bg,
                    ipc_bg,
                    need_idr_bg,
                };

                while let Ok(job) = rx.recv() {
                    match job {
                        EncoderJob::Stop => break,
                        EncoderJob::Reconfigure {
                            encoder,
                            out_w,
                            out_h,
                        } => {
                            enc = *encoder;
                            emitter.cur_w = out_w;
                            emitter.cur_h = out_h;
                            emitter.cache = HeaderCache::new(enc.video());
                            emitter.cache.seed_extradata(enc.extradata());
                        }
                        EncoderJob::Bitrate(kbps) => match enc.set_bitrate(kbps as i32) {
                            Ok(()) => {
                                emitter.cache = HeaderCache::new(enc.video());
                                emitter.cache.seed_extradata(enc.extradata());
                            }
                            Err(err) => {
                                tracing::warn!("window-stream {stream_id} keeps its bitrate: {err}")
                            }
                        },
                        EncoderJob::DmabufFrame {
                            slot,
                            fd,
                            size,
                            nplanes,
                            offsets,
                            pitches,
                            fourcc,
                            modifier,
                            pts_us,
                            force_idr,
                        } => {
                            let res = enc.push_dmabuf(
                                fd.as_raw_fd(),
                                size,
                                nplanes,
                                &offsets,
                                &pitches,
                                fourcc,
                                modifier,
                                pts_us,
                                force_idr,
                                &mut |d, k, p| emitter.emit(d, k, p),
                            );
                            busy_bg[slot].store(false, Ordering::Release);
                            if missed_bg.swap(false, Ordering::AcqRel) {
                                if let Some(tx) = &wake_bg {
                                    let _ = tx.send(StreamWake::Wake);
                                }
                            }
                            if let Err(err) = res {
                                if let Some(tx) = &wake_bg {
                                    let _ = tx.send(StreamWake::EncoderFailed(stream_id, err));
                                }
                                break;
                            }
                        }
                        EncoderJob::CpuFrame {
                            slot,
                            stride,
                            pts_us,
                            force_idr,
                        } => {
                            let res = if let Some(bufs) = &cpu_buffers {
                                let guard = bufs[slot].lock().unwrap_or_else(|e| e.into_inner());
                                enc.push_rgba(&guard, stride, pts_us, force_idr, &mut |d, k, p| {
                                    emitter.emit(d, k, p)
                                })
                            } else {
                                Err("CPU frame sent to GPU encoder".to_string())
                            };
                            busy_bg[slot].store(false, Ordering::Release);
                            if missed_bg.swap(false, Ordering::AcqRel) {
                                if let Some(tx) = &wake_bg {
                                    let _ = tx.send(StreamWake::Wake);
                                }
                            }
                            if let Err(err) = res {
                                if let Some(tx) = &wake_bg {
                                    let _ = tx.send(StreamWake::EncoderFailed(stream_id, err));
                                }
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|err| format!("could not spawn encoder thread: {err}"))?;

        let now = Instant::now();
        // Kick the window with a frame callback in case it was off-workspace or occluded.
        if let (Some(output), Some(window)) = (self.outputs.first(), source.window()) {
            let time = self.start_time.elapsed();
            window.send_frame(output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        let _ = json_reply;
        self.window_streams.streams.push(ActiveStream {
            stream_id,
            source,
            drawn: true,
            opts,
            src_size,
            out_size,
            gpu,
            encoder_name,
            video,
            hdr,
            ring,
            slot_busy,
            missed_while_busy,
            force_idr,
            frames_sent,
            damage: DamageTrack::default(),
            last_sig: None,
            started: now,
            last_capture: now,
            throttled: false,
            timer_armed: false,
            tx,
            encoder_thread: Some(encoder_thread),
            ws_hub,
            ipc_delivery,
        });

        Ok((stream_id, detach))
    }

    /// Make the next frame of a stream a keyframe, also when the window did not change.
    pub fn request_stream_keyframe(&self, stream_id: u64) {
        if let Some(s) = self
            .window_streams
            .streams
            .iter()
            .find(|s| s.stream_id == stream_id)
        {
            s.force_idr.store(true, Ordering::Release);
        }
    }

    /// Encode a stream at another bitrate, when it was started with one.
    pub fn set_stream_bitrate(&mut self, stream_id: u64, kbps: u32) {
        let Some(s) = self
            .window_streams
            .streams
            .iter_mut()
            .find(|s| s.stream_id == stream_id)
        else {
            return;
        };
        if s.opts.bitrate_kbps.is_none_or(|now| now == kbps) {
            return;
        }
        if s.tx.try_send(EncoderJob::Bitrate(kbps)).is_ok() {
            tracing::debug!("window-stream {stream_id} at {kbps} kbps");
            s.opts.bitrate_kbps = Some(kbps);
        }
    }

    /// Stop a single active window stream by `stream_id`. Returns `true` if found.
    pub fn stop_window_stream(&mut self, stream_id: u64) -> bool {
        if let Some(pos) = self
            .window_streams
            .streams
            .iter()
            .position(|s| s.stream_id == stream_id)
        {
            let stream = self.window_streams.streams.remove(pos);
            stream.stop();
            true
        } else {
            false
        }
    }

    /// Stop active window streams matching `stream_id` or `window_id` (or all when `None`).
    /// Returns how many were stopped.
    pub fn stop_window_streams_matching(&mut self, id: Option<u64>) -> usize {
        let mut stopped = 0;
        let mut i = 0;
        while i < self.window_streams.streams.len() {
            let matches = match id {
                None => true,
                Some(target) => {
                    self.window_streams.streams[i].stream_id == target
                        || self.window_streams.streams[i].source.window_id() == Some(target)
                }
            };
            if matches {
                let stream = self.window_streams.streams.remove(i);
                stream.stop();
                stopped += 1;
            } else {
                i += 1;
            }
        }
        stopped
    }

    /// Capture and encode new frames for all active window streams. Called once per event-loop
    /// tick and on wakeup.
    pub fn service_window_streams(&mut self) {
        crate::zone!("service_window_streams");
        if self.window_streams.streams.is_empty() {
            return;
        }
        let mut streams = std::mem::take(&mut self.window_streams.streams);
        let mut i = 0;
        while i < streams.len() {
            let keep = self.service_one_window_stream(&mut streams[i]);
            if keep {
                i += 1;
            } else {
                let dead = streams.remove(i);
                dead.stop();
            }
        }
        self.window_streams.streams = streams;
        self.arm_dark_pump();
    }

    /// Whether the monitor that shows `window` is switched off: no vblank comes for it, so
    /// nothing sends it frame callbacks. Where the monitor can't be told, all of them being off.
    fn window_is_dark(&self, window: &Window) -> bool {
        let geo = window.geometry();
        let output = self.desk.pos_of(|w| w == window).and_then(|pos| {
            let on = self.rect_for_window(pos, (geo.size.w, geo.size.h));
            self.outputs.iter().find(|output| output_rect(output) == on)
        });
        match output {
            Some(output) => !self.output_powered(output),
            None => {
                !self.outputs.is_empty()
                    && self
                        .outputs
                        .iter()
                        .all(|output| !self.output_powered(output))
            }
        }
    }

    /// Whether `send_frame_callbacks` reaches `window` where it is now.
    fn window_gets_callbacks(&self, window: &Window) -> bool {
        let Some(entry) = self.desk.find_by(|w| w == window) else {
            return false;
        };
        if !self.desk.is_visible(entry) || self.window_is_dark(window) {
            return false;
        }
        let Some(rect) = self
            .window_monitor(window)
            .map(|output| output_rect(&output))
        else {
            return false;
        };
        // behind a fullscreen window nothing is asked for frames
        !fullscreen_covers(&self.desk, rect)
            || self
                .desk
                .top_down()
                .find(|other| {
                    let size = other.window.geometry().size;
                    let area = (other.pos.0, other.pos.1, size.w.max(1), size.h.max(1));
                    layout::intersects(area, rect)
                })
                .is_some_and(|top| top.window == *window)
    }

    /// Start the timer that keeps frame callbacks going to the streamed windows on monitors that
    /// are off, when there is one to serve.
    fn arm_dark_pump(&mut self) {
        if self.window_streams.dark_pump {
            return;
        }
        let dark = self
            .window_streams
            .streams
            .iter()
            .any(|s| s.source.window().is_some_and(|w| self.window_is_dark(w)));
        if !dark {
            return;
        }
        let timer = Timer::from_duration(Duration::ZERO);
        match self
            .loop_handle
            .insert_source(timer, |_, _, state| match state.pump_dark_streams() {
                Some(every) => TimeoutAction::ToDuration(every),
                None => {
                    state.window_streams.dark_pump = false;
                    TimeoutAction::Drop
                }
            }) {
            Ok(_) => self.window_streams.dark_pump = true,
            Err(err) => {
                tracing::warn!("window-stream: no timer for the monitors that are off: {err}")
            }
        }
    }

    /// Send a frame callback to every streamed window on a monitor that is off (through its
    /// `fps-limit`), at the rate of the stream. `None` when there is none left.
    fn pump_dark_streams(&mut self) -> Option<Duration> {
        let mut every: Option<Duration> = None;
        for s in &self.window_streams.streams {
            // Nobody is watching: the stream does not draw either.
            if s.ws_hub.as_ref().is_some_and(|ws| ws.client_count() == 0) {
                continue;
            }
            let Some(window) = s.source.window().filter(|w| self.window_is_dark(w)) else {
                continue;
            };
            let fps = if s.opts.fps == 0 { 60 } else { s.opts.fps };
            let step = Duration::from_micros(1_000_000 / u64::from(fps));
            every = Some(every.map_or(step, |old| old.min(step)));
            self.kick_streamed_window(window, true);
        }
        every
    }

    fn service_one_window_stream(&mut self, s: &mut ActiveStream) -> bool {
        let there = match &s.source {
            Source::Window { window, .. } => {
                window.alive() && self.desk.find_by(|w| w == window).is_some()
            }
            Source::Output(output) => self.outputs.contains(output),
        };
        if !there {
            return false;
        }

        // In WebSocket mode, skip rendering/encoding while no remote client is connected.
        if let Some(ws) = &s.ws_hub {
            if ws.client_count() == 0 {
                return true;
            }
        }

        // A monitor that was not drawn shows what it showed.
        let idle = !s.drawn && !s.throttled && !s.force_idr.load(Ordering::Acquire);
        if idle && matches!(s.source, Source::Output(_)) {
            return true;
        }

        // The picture of a monitor sees to this itself.
        let _private = s
            .source
            .window()
            .map(|_| private::enter(self.private_now()));
        // The decoder was set up for HDR, it can't go on in SDR.
        if s.hdr.is_some() && self.stream_hdr(&s.source).is_none() {
            return false;
        }
        let Ok(picture) = self.stream_picture(&s.source, s.opts.cursor, s.hdr.is_some()) else {
            // Session locked or window temporarily has no size: keep alive without capturing.
            return true;
        };
        let (elements, scale, new_src) = (&picture.elements, picture.scale, picture.size);
        if new_src != s.src_size {
            let peak = picture.hdr.as_ref().map(|hdr| hdr.pass.peak as u32);
            if !self.reconfigure_window_stream(s, new_src, peak) {
                return false;
            }
        }

        let force_idr = s.force_idr.load(Ordering::Acquire);
        let sig = s.source.window().map(window_signature);
        let changed = s.drawn || (sig.is_some() && s.last_sig != sig);
        if !changed && !force_idr && !s.throttled {
            if let Some(window) = s.source.window() {
                self.kick_streamed_window(window, false);
            }
            return true;
        }

        let now = Instant::now();
        if s.opts.fps > 0 && !force_idr {
            let min_interval = Duration::from_nanos(1_000_000_000 / u64::from(s.opts.fps));
            // Frames come at their own pace: one a little early must not be left out.
            let next_at = s.last_capture + min_interval - min_interval / 4;
            if now < next_at {
                s.throttled = true;
                if !s.timer_armed {
                    s.timer_armed = true;
                    let sid = s.stream_id;
                    let delay = next_at - now;
                    let _ = self.loop_handle.insert_source(
                        Timer::from_duration(delay),
                        move |_, _, state| {
                            if let Some(st) = state
                                .window_streams
                                .streams
                                .iter_mut()
                                .find(|st| st.stream_id == sid)
                            {
                                st.timer_armed = false;
                            }
                            TimeoutAction::Drop
                        },
                    );
                }
                return true;
            }
        }

        let Some(slot_idx) = (0..RING_SLOTS).find(|&idx| !s.slot_busy[idx].load(Ordering::Acquire))
        else {
            s.missed_while_busy.store(true, Ordering::Release);
            return true;
        };

        let damage = s.damage.advance(new_src, scale, elements);
        if damage.is_empty() && !force_idr {
            s.last_sig = sig;
            s.drawn = false;
            s.throttled = false;
            return true;
        }

        let pts_us = s.started.elapsed().as_micros() as i64;
        let used_idr = s.force_idr.swap(false, Ordering::AcqRel);

        let job = match &mut s.ring {
            CaptureRing::Gbm { slots, .. } => {
                let slot = &mut slots[slot_idx];
                let mut unused = StreamFrame::default();
                let frame = s.hdr.as_mut().unwrap_or(&mut unused);
                if let Err(err) = picture.draw(self.backend.renderer(), &mut slot.dmabuf, frame) {
                    tracing::warn!("window-stream {} GPU render failed: {err}", s.stream_id);
                    s.damage.reset();
                    return true;
                }
                EncoderJob::DmabufFrame {
                    slot: slot_idx,
                    fd: Arc::clone(&slot.fd),
                    size: slot.size,
                    nplanes: slot.nplanes,
                    offsets: slot.offsets,
                    pitches: slot.pitches,
                    fourcc: slot.fourcc,
                    modifier: slot.modifier,
                    pts_us,
                    force_idr: used_idr,
                }
            }
            CaptureRing::Cpu { buffers } => {
                {
                    let mut buf = buffers[slot_idx].lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(err) = render_to_rgba_into(
                        self.backend.renderer(),
                        new_src,
                        scale,
                        elements,
                        picture.clear,
                        &mut buf,
                    ) {
                        tracing::warn!("window-stream {} render failed: {err}", s.stream_id);
                        s.damage.reset();
                        return true;
                    }
                }
                EncoderJob::CpuFrame {
                    slot: slot_idx,
                    stride: new_src.0 * 4,
                    pts_us,
                    force_idr: used_idr,
                }
            }
        };

        s.slot_busy[slot_idx].store(true, Ordering::Release);
        if s.tx.try_send(job).is_err() {
            s.slot_busy[slot_idx].store(false, Ordering::Release);
            if used_idr {
                s.force_idr.store(true, Ordering::Release);
            }
            return false;
        }

        s.last_sig = sig;
        s.drawn = false;
        s.last_capture = capture_turn(s.last_capture, now, s.opts.fps);
        s.throttled = false;

        if let Some(window) = s.source.window() {
            self.kick_streamed_window(window, changed);
        }
        true
    }

    /// Keep frame callbacks flowing to a streamed window even when hidden, on another workspace,
    /// covered by another window, or with monitors off, held to its `fps-limit` like the others.
    ///
    /// A window its monitor asks for frames is left to that, or it would draw more than it shows.
    fn kick_streamed_window(&self, window: &Window, changed: bool) {
        if self.window_gets_callbacks(window) {
            return;
        }
        let time = self.start_time.elapsed();
        let held = self
            .desk
            .find_by(|w| w == window)
            .and_then(|entry| entry.fps_limit.map(|hz| (entry, hz)));
        let send = match held {
            // A callback turned away earlier is asked again, the content may not change until it comes.
            Some((entry, hz)) => {
                (changed || entry.fps_gate.waiting()) && entry.fps_gate.admit(time, hz)
            }
            None => changed,
        };
        if !send {
            return;
        }
        if let Some(output) = self.outputs.first() {
            window.send_frame(output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
    }

    fn reconfigure_window_stream(
        &mut self,
        s: &mut ActiveStream,
        new_src: (i32, i32),
        hdr_peak: Option<u32>,
    ) -> bool {
        let (out_w, out_h) = compute_output_size(new_src, s.opts.max_size);
        let (fps_hint, bitrate, qp) = s.opts.rate();

        match &s.ring {
            CaptureRing::Gbm {
                fourcc,
                linear_only,
                ..
            } => {
                let (fourcc, linear_only) = (*fourcc, *linear_only);
                if let Backend::Tty(tty) = &self.backend {
                    if let Some(node) = tty.render_node() {
                        if let Ok(dev_path) = drm_render_node_path(node) {
                            let modifiers: Vec<Modifier> = tty
                                .renderer
                                .egl_context()
                                .dmabuf_render_formats()
                                .iter()
                                .filter(|fmt| fmt.code == fourcc)
                                .map(|fmt| fmt.modifier)
                                .collect();
                            if let (Ok(new_ring), Ok(new_enc)) = (
                                allocate_gbm_ring(
                                    tty.primary_gbm(),
                                    new_src,
                                    fourcc,
                                    &modifiers,
                                    linear_only,
                                ),
                                Encoder::open_vaapi(
                                    &dev_path,
                                    s.video,
                                    hdr_peak,
                                    new_src.0,
                                    new_src.1,
                                    out_w,
                                    out_h,
                                    fourcc as u32,
                                    fps_hint,
                                    bitrate,
                                    qp,
                                ),
                            ) {
                                s.ring = new_ring;
                                s.src_size = new_src;
                                s.out_size = (out_w as u16, out_h as u16);
                                s.damage.reset();
                                s.force_idr.store(true, Ordering::Release);
                                return s
                                    .tx
                                    .send(EncoderJob::Reconfigure {
                                        encoder: Box::new(new_enc),
                                        out_w: out_w as u16,
                                        out_h: out_h as u16,
                                    })
                                    .is_ok();
                            }
                        }
                    }
                }
                false
            }
            CaptureRing::Cpu { .. } => {
                let Ok(new_enc) =
                    Encoder::open_x264(new_src.0, new_src.1, out_w, out_h, fps_hint, bitrate, qp)
                else {
                    return false;
                };
                s.src_size = new_src;
                s.out_size = (out_w as u16, out_h as u16);
                s.damage.reset();
                s.force_idr.store(true, Ordering::Release);
                s.tx.send(EncoderJob::Reconfigure {
                    encoder: Box::new(new_enc),
                    out_w: out_w as u16,
                    out_h: out_h as u16,
                })
                .is_ok()
            }
        }
    }
}
