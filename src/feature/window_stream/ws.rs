//! Minimal, zero-dependency RFC 6455 Binary WebSocket server for low-latency H.264 Access Unit
//! streaming to `jfconnect` and other remote clients.
//!
//! Each connected client runs with a small bounded queue (`MAX_CLIENT_QUEUE` frames) and
//! `TCP_NODELAY`. New clients wait for their first keyframe (SPS/PPS + IDR), and congested clients
//! drop stale delta frames and request a fresh IDR instead of building latency.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustix::event::{poll, PollFd, PollFlags};

use super::h264::EncodedAu;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HTTP_HEADER: usize = 8192;
const MAX_CLIENT_QUEUE: usize = 4;

/// Bytes the kernel may hold unsent per client (`TCP_NOTSENT_LOWAT`). Keeps congestion visible
/// to `MAX_CLIENT_QUEUE` instead of hiding seconds of video in the socket send buffer.
const NOTSENT_LOWAT_BYTES: libc::c_int = 64 * 1024;
/// How long a started client control frame may take to arrive before the client is dropped.
const CONTROL_READ_TIMEOUT: Duration = Duration::from_millis(250);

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

fn handshake(stream: &mut TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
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
    let mut key: Option<&str> = None;
    for line in text.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                key = Some(value.trim());
                break;
            }
        }
    }
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing Sec-WebSocket-Key",
        ));
    };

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
    // Control frames are only read once `poll` says data is waiting, the timeout bounds a
    // half-delivered frame. The socket stays blocking so writes apply back-pressure (see
    // `set_notsent_lowat`) instead of failing with `WouldBlock`.
    let _ = stream.set_read_timeout(Some(CONTROL_READ_TIMEOUT));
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

/// Drain any incoming client WebSocket frames without blocking. Returns `false` when the client
/// closed or errored.
///
/// Readiness is checked with `poll` rather than `O_NONBLOCK`: `try_clone` shares the open file
/// description with the writer, so a non-blocking reader would make writes fail with
/// `WouldBlock` whenever the kernel send buffer filled. A data frame whose payload starts with
/// `idr` asks for a fresh keyframe (decoder error recovery).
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

        let mut hdr = [0u8; 2];
        if stream.read_exact(&mut hdr).is_err() {
            return false;
        }
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let mut len = (hdr[1] & 0x7F) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            if stream.read_exact(&mut ext).is_err() {
                return false;
            }
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            if stream.read_exact(&mut ext).is_err() {
                return false;
            }
            len = u64::from_be_bytes(ext) as usize;
        }
        if len > 64 * 1024 {
            return false;
        }
        let mut mask = [0u8; 4];
        if masked && stream.read_exact(&mut mask).is_err() {
            return false;
        }
        let mut payload = vec![0u8; len];
        if len > 0 && stream.read_exact(&mut payload).is_err() {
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
    pub fn bind(
        bind_addr: SocketAddr,
        on_need_keyframe: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let clients: Arc<Mutex<Vec<Arc<ClientSlot>>>> = Arc::new(Mutex::new(Vec::new()));
        let client_count = Arc::new(AtomicUsize::new(0));

        let stop_bg = Arc::clone(&stop);
        let clients_bg = Arc::clone(&clients);
        let count_bg = Arc::clone(&client_count);
        let keyframe_cb = Arc::clone(&on_need_keyframe);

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
                            Ok((stream, _peer)) => {
                                spawn_ws_client(
                                    stream,
                                    &stop_bg,
                                    &clients_bg,
                                    &count_bg,
                                    &keyframe_cb,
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
    stop: &Arc<AtomicBool>,
    clients: &Arc<Mutex<Vec<Arc<ClientSlot>>>>,
    count: &Arc<AtomicUsize>,
    on_need_keyframe: &Arc<dyn Fn() + Send + Sync>,
) {
    let stop = Arc::clone(stop);
    let clients = Arc::clone(clients);
    let count = Arc::clone(count);
    let keyframe_cb = Arc::clone(on_need_keyframe);

    let _ = thread::Builder::new()
        .name("jff-ws-client".to_string())
        .spawn(move || {
            if handshake(&mut stream).is_err() {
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
                guard.push(Arc::clone(&slot));
                count.store(guard.len(), Ordering::Relaxed);
            }
            // Request an immediate SPS/PPS + IDR frame so the client starts decoding at once.
            keyframe_cb();

            let mut dropped = false;
            loop {
                if !poll_incoming_control(&mut reader, &*keyframe_cb) {
                    break;
                }
                let next = {
                    let mut s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    while s.queue.is_empty() && !s.closed && !stop.load(Ordering::Relaxed) {
                        let (guard, _) = slot
                            .wake
                            .wait_timeout(s, Duration::from_millis(100))
                            .unwrap_or_else(|e| e.into_inner());
                        s = guard;
                        if !poll_incoming_control(&mut reader, &*keyframe_cb) {
                            s.closed = true;
                            break;
                        }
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
