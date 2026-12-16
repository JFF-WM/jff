//! Minimal, zero-dependency RFC 6455 Binary WebSocket server for low-latency H.264 Access Unit
//! streaming to `jfconnect` and other remote clients.
//!
//! Each connected client runs with a small bounded queue (`MAX_CLIENT_QUEUE` frames) and
//! `TCP_NODELAY`. New clients wait for their first keyframe (SPS/PPS + IDR), and congested clients
//! drop stale delta frames and request a fresh IDR instead of building latency.
//!
//! The transport is plain `ws://`: there is no TLS, so the video and the token cross the network
//! in the clear. That is fine on loopback, anywhere else, tunnel it (SSH `-L`, a VPN).

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags};

use super::h264::EncodedAu;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HTTP_HEADER: usize = 8192;
const MAX_CLIENT_QUEUE: usize = 4;

/// Streaming clients served at once when the caller does not say otherwise.
pub const DEFAULT_MAX_CLIENTS: usize = 4;
/// Connections that may sit in the handshake (not yet streaming) on top of `max_clients`. Each
/// one holds a thread, so without a cap a flood of idle connections would starve the process.
const MAX_PENDING_HANDSHAKES: usize = 4;
/// The whole HTTP upgrade must finish within this. It is a deadline for the handshake, not a
/// per-read timeout: a peer that trickles one byte at a time cannot hold a thread any longer.
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Who may connect and how many at once.
#[derive(Clone, Debug)]
pub struct WsPolicy {
    /// Shared secret a client must present (`Authorization: Bearer TOKEN` or `?token=TOKEN` on the
    /// request path). `None` means no check, which is only sensible on a loopback address.
    pub token: Option<String>,
    /// Streaming clients served at once, further connections get `503`.
    pub max_clients: usize,
}

impl Default for WsPolicy {
    fn default() -> Self {
        Self {
            token: None,
            max_clients: DEFAULT_MAX_CLIENTS,
        }
    }
}

/// Why a WebSocket upgrade request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// Not a well-formed `GET` upgrade (`400`).
    BadRequest,
    /// Sent by a browser page (`Origin` present) (`403`).
    Forbidden,
    /// Missing or wrong token (`401`).
    Unauthorized,
}

impl Reject {
    fn response(self) -> &'static [u8] {
        match self {
            Reject::BadRequest => b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n",
            Reject::Forbidden => b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n",
            Reject::Unauthorized => {
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nConnection: close\r\n\r\n"
            }
        }
    }
}

/// Wrong tokens one peer may present within `AUTH_FAILURE_WINDOW` before it is refused (`429`)
/// for the rest of that window.
const MAX_AUTH_FAILURES: u32 = 5;
/// A peer's failures are counted from its first one, the lockout ends when this has passed.
const AUTH_FAILURE_WINDOW: Duration = Duration::from_secs(60);
/// Peers remembered at once. When full, expired entries go first, then the oldest.
const MAX_TRACKED_PEERS: usize = 256;

/// Whom a failure is counted against: the address, with an IPv4-mapped IPv6 address folded
/// into its IPv4 form and any other IPv6 address reduced to its /64, because one host usually
/// holds a whole /64 and could otherwise change address on every attempt.
fn peer_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut octets = v6.octets();
            octets[8..].fill(0);
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        v4 => v4,
    }
}

/// Slows down guessing of the token. A short custom `token=SECRET` is the case it is for, a
/// `token=auto` one (128 bits) cannot be guessed anyway. The clock is a parameter so the
/// behaviour can be tested without sleeping.
#[derive(Default)]
pub struct AuthLimiter {
    /// Per peer: failures so far and when the first of them happened.
    peers: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl AuthLimiter {
    /// Is this peer shut out right now?
    pub fn is_locked(&self, peer: IpAddr, now: Instant) -> bool {
        let peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.get(&peer_key(peer)).is_some_and(|&(count, first)| {
            count >= MAX_AUTH_FAILURES && now.saturating_duration_since(first) < AUTH_FAILURE_WINDOW
        })
    }

    /// Count one wrong token from this peer.
    pub fn record_failure(&self, peer: IpAddr, now: Instant) {
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        let key = peer_key(peer);
        if peers.len() >= MAX_TRACKED_PEERS && !peers.contains_key(&key) {
            peers.retain(|_, (_, first)| {
                now.saturating_duration_since(*first) < AUTH_FAILURE_WINDOW
            });
            if peers.len() >= MAX_TRACKED_PEERS {
                let oldest = peers
                    .iter()
                    .min_by_key(|(_, (_, first))| *first)
                    .map(|(key, _)| *key);
                if let Some(oldest) = oldest {
                    peers.remove(&oldest);
                }
            }
        }
        let entry = peers.entry(key).or_insert((0, now));
        if now.saturating_duration_since(entry.1) >= AUTH_FAILURE_WINDOW {
            *entry = (0, now);
        }
        entry.0 = entry.0.saturating_add(1);
    }

    /// A peer that presented the right token starts again from zero.
    pub fn clear(&self, peer: IpAddr) {
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.remove(&peer_key(peer));
    }
}

/// Equality that does not stop at the first differing byte, so response time does not leak how
/// much of a guessed token was right.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 128 random bits as 32 hex digits, from the kernel's CSPRNG.
pub fn random_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Judge the HTTP request that opens a WebSocket. Pure, so it is testable without a socket.
/// Returns the `Sec-WebSocket-Key` when the request may proceed.
///
/// A request carrying an `Origin` header is refused whatever the token says: browsers always send
/// one, so this stops a web page the user has open from reading the stream (cross-site WebSocket
/// hijacking), including through `127.0.0.1`. Native clients such as `jfconnect` send none.
pub fn check_handshake_request<'a>(text: &'a str, token: Option<&str>) -> Result<&'a str, Reject> {
    let mut lines = text.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split(' ');
    if request_line.next() != Some("GET") {
        return Err(Reject::BadRequest);
    }
    let target = request_line.next().ok_or(Reject::BadRequest)?;

    let mut key = None;
    let mut bearer = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("origin") {
            return Err(Reject::Forbidden);
        } else if name.eq_ignore_ascii_case("sec-websocket-key") {
            key = Some(value);
        } else if name.eq_ignore_ascii_case("authorization") {
            bearer = value
                .split_once(' ')
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, credential)| credential.trim());
        }
    }
    let key = key.filter(|k| !k.is_empty()).ok_or(Reject::BadRequest)?;

    if let Some(expected) = token {
        let from_query = target.split_once('?').and_then(|(_, query)| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix("token="))
        });
        let presented = [bearer, from_query].into_iter().flatten();
        if !presented
            .into_iter()
            .any(|c| ct_eq(c.as_bytes(), expected.as_bytes()))
        {
            return Err(Reject::Unauthorized);
        }
    }
    Ok(key)
}

/// Bytes the kernel may hold unsent per client (`TCP_NOTSENT_LOWAT`). Keeps congestion visible
/// to `MAX_CLIENT_QUEUE` instead of hiding seconds of video in the socket send buffer.
const NOTSENT_LOWAT_BYTES: libc::c_int = 64 * 1024;
/// How long a client frame may take to arrive, from its first byte to its last, before the client
/// is dropped. It is a deadline for the whole frame, not a per-`read` timeout: a peer that
/// trickles one byte at a time cannot hold the reader any longer than this.
const CLIENT_FRAME_DEADLINE: Duration = Duration::from_secs(1);
/// RFC 6455 section 5.5: the payload of a control frame (close, ping, pong) is at most 125 bytes.
const MAX_CONTROL_PAYLOAD: usize = 125;
/// Largest data frame a client may send (it only ever sends a short `idr`), the rest is read and
/// discarded.
const MAX_DATA_PAYLOAD: usize = 64 * 1024;

/// Linux `TCP_NOTSENT_LOWAT` (not exported by every `libc` version).
#[cfg(target_os = "linux")]
fn set_notsent_lowat(stream: &TcpStream, bytes: libc::c_int) {
    use std::os::fd::AsRawFd;
    const TCP_NOTSENT_LOWAT: libc::c_int = 25;
    // SAFETY: valid fd for the lifetime of `stream`, `bytes` outlives the call and the length
    // matches the option's `int` type. Failure is ignored: the option is only an optimisation.
    unsafe {
        let _ = libc::setsockopt(
            stream.as_raw_fd(),
            libc::IPPROTO_TCP,
            TCP_NOTSENT_LOWAT,
            std::ptr::from_ref(&bytes).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn set_notsent_lowat(_stream: &TcpStream, _bytes: libc::c_int) {}

/// Pure-Rust RFC 3174 SHA-1 digest (used only for the RFC 6455 `Sec-WebSocket-Accept` header).
pub fn sha1_digest(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(input.len() + 72);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Standard Base64 encoder (RFC 4648).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) & 0x3F] as char);
        out.push(TABLE[(triple >> 12) & 0x3F] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3F] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple & 0x3F] as char
        } else {
            '='
        });
    }
    out
}

/// Compute `Sec-WebSocket-Accept` for `client_key`.
pub fn websocket_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    base64_encode(&sha1_digest(combined.as_bytes()))
}

fn handshake(
    stream: &mut TcpStream,
    policy: &WsPolicy,
    limiter: &AuthLimiter,
    peer: IpAddr,
) -> io::Result<()> {
    let deadline = Instant::now() + HANDSHAKE_DEADLINE;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket handshake took too long",
            ));
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed before handshake completed",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > MAX_HTTP_HEADER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket HTTP header too large",
            ));
        }
    }

    let text = String::from_utf8_lossy(&buf);
    let key = match check_handshake_request(&text, policy.token.as_deref()) {
        Ok(key) => key,
        Err(reject) => {
            if reject == Reject::Unauthorized {
                limiter.record_failure(peer, Instant::now());
            }
            let _ = stream.write_all(reject.response());
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("WebSocket request refused: {reject:?}"),
            ));
        }
    };

    if policy.token.is_some() {
        limiter.clear(peer);
    }
    let accept = websocket_accept_key(key);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()?;
    let _ = stream.set_nodelay(true);
    set_notsent_lowat(stream, NOTSENT_LOWAT_BYTES);
    // Client frames are only read once `poll` says data is waiting, and `poll_incoming_control`
    // sets the read timeout itself so that a half-delivered frame is bounded by
    // `CLIENT_FRAME_DEADLINE`. The socket stays blocking so writes apply back-pressure (see
    // `set_notsent_lowat`) instead of failing with `WouldBlock`.
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    Ok(())
}

/// Write a single unmasked server-to-client WebSocket frame (`FIN=1`).
pub fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut header = [0u8; 10];
    header[0] = 0x80 | (opcode & 0x0F);
    let len = payload.len();
    let hdr_len = if len <= 125 {
        header[1] = len as u8;
        2
    } else if len <= u16::MAX as usize {
        header[1] = 126;
        header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        4
    } else {
        header[1] = 127;
        header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };
    // One write: with `TCP_NODELAY` a separate header write goes out as its own tiny segment.
    let mut frame = Vec::with_capacity(hdr_len + len);
    frame.extend_from_slice(&header[..hdr_len]);
    frame.extend_from_slice(payload);
    stream.write_all(&frame)
}

/// Fill `buf` from `stream`, giving up once `deadline` has passed. Unlike `read_exact` on a socket
/// with a read timeout, the time limit covers the whole buffer and not each `read`, so a peer that
/// sends one byte just before every timeout cannot keep the caller waiting.
fn read_exact_by(stream: &mut TcpStream, mut buf: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket frame took too long",
            ));
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "client closed in the middle of a frame",
                ))
            }
            Ok(n) => buf = &mut buf[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Drain any incoming client WebSocket frames. Returns `false` when the client closed, errored
/// or broke the protocol.
///
/// Readiness is checked with `poll` rather than `O_NONBLOCK`: `try_clone` shares the open file
/// description with the writer, so a non-blocking reader would make writes fail with
/// `WouldBlock` whenever the kernel send buffer filled. A frame that has started is then read
/// under one `CLIENT_FRAME_DEADLINE`, so this blocks for at most that long per frame. Callers must
/// not hold a lock that `WsHub::broadcast` takes. A data frame whose payload starts with `idr`
/// asks for a fresh keyframe (decoder error recovery).
fn poll_incoming_control(stream: &mut TcpStream, on_need_keyframe: &dyn Fn()) -> bool {
    loop {
        let mut pfd = [PollFd::new(&*stream, PollFlags::IN)];
        match poll(
            &mut pfd,
            Some(&rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        ) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return false,
        }

        let deadline = Instant::now() + CLIENT_FRAME_DEADLINE;
        let mut hdr = [0u8; 2];
        if read_exact_by(stream, &mut hdr, deadline).is_err() {
            return false;
        }
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let is_control = opcode & 0x8 != 0;
        let masked = (hdr[1] & 0x80) != 0;
        let mut len = (hdr[1] & 0x7F) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            if read_exact_by(stream, &mut ext, deadline).is_err() {
                return false;
            }
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            if read_exact_by(stream, &mut ext, deadline).is_err() {
                return false;
            }
            len = usize::try_from(u64::from_be_bytes(ext)).unwrap_or(usize::MAX);
        }
        // RFC 6455 section 5.5: control frames carry at most 125 bytes and are never fragmented.
        let limit = if is_control {
            MAX_CONTROL_PAYLOAD
        } else {
            MAX_DATA_PAYLOAD
        };
        if len > limit || (is_control && !fin) {
            return false;
        }
        let mut mask = [0u8; 4];
        if masked && read_exact_by(stream, &mut mask, deadline).is_err() {
            return false;
        }
        let mut payload = vec![0u8; len];
        if read_exact_by(stream, &mut payload, deadline).is_err() {
            return false;
        }
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        match opcode {
            0x8 => {
                let _ = write_ws_frame(stream, 0x8, &[]);
                return false;
            }
            0x9 => {
                if write_ws_frame(stream, 0xA, &payload).is_err() {
                    return false;
                }
            }
            0x1 | 0x2 if payload.starts_with(b"idr") => on_need_keyframe(),
            _ => {}
        }
    }
}

struct ClientState {
    queue: VecDeque<Arc<EncodedAu>>,
    awaiting_keyframe: bool,
    closed: bool,
}

struct ClientSlot {
    state: Mutex<ClientState>,
    wake: Condvar,
}

impl ClientSlot {
    fn close(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.closed = true;
        s.queue.clear();
        self.wake.notify_all();
    }
}

pub struct WsHub {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<Arc<ClientSlot>>>>,
    client_count: Arc<AtomicUsize>,
    on_need_keyframe: Arc<dyn Fn() + Send + Sync>,
    accept_thread: Option<JoinHandle<()>>,
}

impl WsHub {
    /// Listen without a token and with `DEFAULT_MAX_CLIENTS`. Only for loopback addresses and
    /// tests: anything reachable from the network needs `bind_with` and a token.
    pub fn bind(
        bind_addr: SocketAddr,
        on_need_keyframe: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        Self::bind_with(bind_addr, WsPolicy::default(), on_need_keyframe)
    }

    pub fn bind_with(
        bind_addr: SocketAddr,
        policy: WsPolicy,
        on_need_keyframe: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let clients: Arc<Mutex<Vec<Arc<ClientSlot>>>> = Arc::new(Mutex::new(Vec::new()));
        let client_count = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicUsize::new(0));
        let policy = Arc::new(policy);
        let limiter = Arc::new(AuthLimiter::default());

        let stop_bg = Arc::clone(&stop);
        let clients_bg = Arc::clone(&clients);
        let count_bg = Arc::clone(&client_count);
        let keyframe_cb = Arc::clone(&on_need_keyframe);
        let live_bg = Arc::clone(&live);
        let policy_bg = Arc::clone(&policy);
        let limiter_bg = Arc::clone(&limiter);

        let accept_thread = thread::Builder::new()
            .name(format!("jff-ws-{}", addr.port()))
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    let mut pfd = [PollFd::new(&listener, PollFlags::IN)];
                    let _ = poll(
                        &mut pfd,
                        Some(&rustix::event::Timespec {
                            tv_sec: 0,
                            tv_nsec: 100_000_000,
                        }),
                    );
                    loop {
                        if stop_bg.load(Ordering::Relaxed) {
                            break;
                        }
                        match listener.accept() {
                            Ok((mut stream, peer)) => {
                                // Refuse before spending a thread: this peer has presented too
                                // many wrong tokens, streaming slots are full, or too many
                                // connections are still in the handshake.
                                if limiter_bg.is_locked(peer.ip(), Instant::now()) {
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nConnection: close\r\n\r\n",
                                    );
                                    continue;
                                }
                                if count_bg.load(Ordering::Relaxed) >= policy_bg.max_clients
                                    || live_bg.load(Ordering::Relaxed)
                                        >= policy_bg.max_clients + MAX_PENDING_HANDSHAKES
                                {
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n",
                                    );
                                    continue;
                                }
                                spawn_ws_client(
                                    stream,
                                    peer.ip(),
                                    &limiter_bg,
                                    &stop_bg,
                                    &clients_bg,
                                    &count_bg,
                                    &keyframe_cb,
                                    &policy_bg,
                                    &live_bg,
                                );
                            }
                            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => return,
                        }
                    }
                }
            })?;

        Ok(Self {
            addr,
            stop,
            clients,
            client_count,
            on_need_keyframe,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn client_count(&self) -> usize {
        self.client_count.load(Ordering::Relaxed)
    }

    /// Broadcast an encoded H.264 Access Unit to all connected WebSocket clients.
    pub fn broadcast(&self, au: &Arc<EncodedAu>) {
        let list = {
            let mut guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|slot| !slot.state.lock().unwrap_or_else(|e| e.into_inner()).closed);
            guard.clone()
        };
        let mut need_idr = false;
        for slot in list {
            let mut s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.closed {
                continue;
            }
            if s.awaiting_keyframe {
                if !au.is_key {
                    continue;
                }
                s.awaiting_keyframe = false;
                s.queue.push_back(Arc::clone(au));
                slot.wake.notify_one();
                continue;
            }
            if s.queue.len() >= MAX_CLIENT_QUEUE {
                s.queue.clear();
                if au.is_key {
                    s.queue.push_back(Arc::clone(au));
                } else {
                    s.awaiting_keyframe = true;
                    need_idr = true;
                }
                slot.wake.notify_one();
                continue;
            }
            s.queue.push_back(Arc::clone(au));
            slot.wake.notify_one();
        }
        if need_idr {
            (self.on_need_keyframe)();
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let list = {
            let mut guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for slot in list {
            slot.close();
        }
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WsHub {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_ws_client(
    mut stream: TcpStream,
    peer: IpAddr,
    limiter: &Arc<AuthLimiter>,
    stop: &Arc<AtomicBool>,
    clients: &Arc<Mutex<Vec<Arc<ClientSlot>>>>,
    count: &Arc<AtomicUsize>,
    on_need_keyframe: &Arc<dyn Fn() + Send + Sync>,
    policy: &Arc<WsPolicy>,
    live: &Arc<AtomicUsize>,
) {
    /// Counts a connection thread for as long as it lives, also when the spawn itself fails
    /// (the closure and this guard are then dropped together).
    struct LiveGuard(Arc<AtomicUsize>);
    impl Drop for LiveGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }
    live.fetch_add(1, Ordering::Relaxed);
    let live_guard = LiveGuard(Arc::clone(live));
    let policy = Arc::clone(policy);
    let limiter = Arc::clone(limiter);
    let stop = Arc::clone(stop);
    let clients = Arc::clone(clients);
    let count = Arc::clone(count);
    let keyframe_cb = Arc::clone(on_need_keyframe);

    let _ = thread::Builder::new()
        .name("jff-ws-client".to_string())
        .spawn(move || {
            let _live = live_guard;
            if handshake(&mut stream, &policy, &limiter, peer).is_err() {
                return;
            }
            let Ok(mut reader) = stream.try_clone() else {
                return;
            };

            let slot = Arc::new(ClientSlot {
                state: Mutex::new(ClientState {
                    queue: VecDeque::with_capacity(MAX_CLIENT_QUEUE),
                    awaiting_keyframe: true,
                    closed: false,
                }),
                wake: Condvar::new(),
            });
            {
                let mut guard = clients.lock().unwrap_or_else(|e| e.into_inner());
                // Several handshakes can finish together, so the cap is enforced here too.
                if guard.len() >= policy.max_clients {
                    drop(guard);
                    let _ = write_ws_frame(&mut stream, 0x8, &[]);
                    return;
                }
                guard.push(Arc::clone(&slot));
                count.store(guard.len(), Ordering::Relaxed);
            }
            // Request an immediate SPS/PPS + IDR frame so the client starts decoding at once.
            keyframe_cb();

            let mut dropped = false;
            loop {
                // Never with the slot lock held: reading a client frame can take up to
                // `CLIENT_FRAME_DEADLINE` and may write a pong, and `WsHub::broadcast`, which
                // runs on the encoder thread, needs that same lock.
                if !poll_incoming_control(&mut reader, &*keyframe_cb) {
                    break;
                }
                let next = {
                    let mut s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if s.queue.is_empty() && !s.closed && !stop.load(Ordering::Relaxed) {
                        s = slot
                            .wake
                            .wait_timeout(s, Duration::from_millis(100))
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    if s.closed || stop.load(Ordering::Relaxed) {
                        break;
                    }
                    s.queue.pop_front()
                };
                if let Some(au) = next {
                    if write_ws_frame(&mut stream, 0x2, &au.data).is_err() {
                        dropped = true;
                        break;
                    }
                }
            }

            if !dropped {
                let _ = write_ws_frame(&mut stream, 0x8, &[]);
            }
            slot.close();
            let mut guard = clients.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|c| !Arc::ptr_eq(c, &slot));
            count.store(guard.len(), Ordering::Relaxed);
        });
}
