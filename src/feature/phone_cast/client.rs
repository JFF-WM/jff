//! The cast thread: jff's own Wayland client that shows the phone's picture as a window.
//!
//! It talks to jff over a socket pair (the compositor end is inserted on the main thread by
//! `mod.rs`), opens an `xdg_toplevel` with app id `jff.phone-cast`, decodes the access units it
//! is sent and attaches the pictures as `wl_shm` buffers. To the rest of jff it is an ordinary
//! window, so tiling, fullscreen, rules, workspaces, the overview and screenshots all apply.
//!
//! The window opens maximized and always takes the size it is given. Its own surface is black
//! (one pixel, stretched by the viewport) and the picture is a subsurface centred on it, scaled
//! to fit. While the picture is landscape the window is fullscreen, a portrait one goes back to
//! maximized.
//!
//! This file knows nothing of `JffState`: it only gets a socket, a channel of access units, an
//! eventfd that wakes it and a few shared counters. It never touches the compositor's state.
//!
//! Frame pacing: every access unit is decoded (the stream has to stay intact), but only the
//! newest picture is shown. A picture waits in `pending` while the previous `wl_surface.frame`
//! callback is outstanding, and a newer one overwrites it in place instead of queueing behind it.

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

use super::ffi::{Decoder, PictureSink};
use crate::primitives::cast_frame::fit;

/// The app id of the window, for window rules.
pub const APP_ID: &str = "jff.phone-cast";
/// Buffers in the shm pool.
const SLOTS: usize = 3;

/// One access unit for the cast thread.
pub struct Job {
    pub key: bool,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

/// What the thread tells whoever looks (`phone-casts`).
#[derive(Default)]
pub struct Shared {
    pub width: AtomicU32,
    pub height: AtomicU32,
    /// Pictures decoded, and pictures that went to the window.
    pub decoded: AtomicU64,
    pub shown: AtomicU64,
    /// Pictures shown per second over the last second, times ten.
    pub fps_x10: AtomicU32,
    pub decoder: Mutex<String>,
}

/// Why the thread ended.
#[derive(Debug)]
pub enum Exit {
    /// The user (or jff) closed the window.
    WindowClosed,
    /// jff asked the thread to stop.
    Stopped,
    Failed(String),
}

pub struct Params {
    pub title: String,
    pub fullscreen: bool,
}

/// Everything the thread needs from the outside.
pub struct Link {
    pub rx: Receiver<Job>,
    /// Written by the main thread after it queued a job or asked for a stop.
    pub wake: Arc<OwnedFd>,
    pub stop: Arc<AtomicBool>,
    pub shared: Arc<Shared>,
    /// Ask the phone for a keyframe (decoder lost the thread of the stream).
    pub need_key: Box<dyn Fn() + Send>,
}

// ---- shm pool ---------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct BufTag {
    generation: u32,
    index: usize,
}

struct Slot {
    buffer: WlBuffer,
    /// Attached and not released yet.
    busy: bool,
}

struct Pool {
    map: *mut u8,
    len: usize,
    width: i32,
    height: i32,
    stride: usize,
    pool: WlShmPool,
    slots: Vec<Slot>,
}

impl Pool {
    fn new(
        shm: &WlShm,
        qh: &QueueHandle<Win>,
        width: i32,
        height: i32,
        generation: u32,
    ) -> Result<Self, String> {
        let stride = width as usize * 4;
        let one = stride * height as usize;
        let len = one * SLOTS;
        // SAFETY: plain syscalls with valid arguments, the fd is wrapped right away.
        let fd = unsafe {
            let raw = libc::memfd_create(b"jff-phone-cast\0".as_ptr().cast(), libc::MFD_CLOEXEC);
            if raw < 0 {
                return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
            }
            OwnedFd::from_raw_fd(raw)
        };
        // SAFETY: `fd` is a valid memfd.
        let rc =
            unsafe { libc::ftruncate(std::os::fd::AsRawFd::as_raw_fd(&fd), len as libc::off_t) };
        if rc != 0 {
            return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: maps the memfd just sized to `len`, unmapped in `Drop`.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                std::os::fd::AsRawFd::as_raw_fd(&fd),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(format!("mmap: {}", std::io::Error::last_os_error()));
        }
        let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
        let slots = (0..SLOTS)
            .map(|index| Slot {
                buffer: pool.create_buffer(
                    (index * one) as i32,
                    width,
                    height,
                    stride as i32,
                    wl_shm::Format::Xrgb8888,
                    qh,
                    BufTag { generation, index },
                ),
                busy: false,
            })
            .collect();
        // The compositor has its own reference to the memory now, `fd` can go.
        Ok(Self {
            map: map.cast::<u8>(),
            len,
            width,
            height,
            stride,
            pool,
            slots,
        })
    }

    fn slot_ptr(&self, index: usize) -> *mut u8 {
        // SAFETY: `index < SLOTS`, so the offset is inside the mapping.
        unsafe { self.map.add(index * self.stride * self.height as usize) }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for slot in &self.slots {
            slot.buffer.destroy();
        }
        self.pool.destroy();
        // SAFETY: `map`/`len` are what `mmap` returned, unmapped once.
        unsafe { libc::munmap(self.map.cast(), self.len) };
    }
}

/// The one black pixel behind the picture.
fn black_pixel(shm: &WlShm, qh: &QueueHandle<Win>) -> Result<WlBuffer, String> {
    let fd = rustix::fs::memfd_create("jff-phone-cast-black", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|e| format!("memfd_create: {e}"))?;
    // A new memfd is all zeroes, which is black in Xrgb8888: nothing to write.
    rustix::fs::ftruncate(&fd, 4).map_err(|e| format!("ftruncate: {e}"))?;
    let pool = shm.create_pool(fd.as_fd(), 4, qh, ());
    let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Xrgb8888, qh, ());
    pool.destroy();
    Ok(buffer)
}

// ---- the window -------------------------------------------------------------------------------

struct Win {
    shm: WlShm,
    /// The window itself: black, as large as jff says.
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    viewport: WpViewport,
    black: WlBuffer,
    /// The picture, a subsurface centred in the window.
    video: WlSurface,
    video_sub: WlSubsurface,
    video_viewport: WpViewport,
    qh: QueueHandle<Win>,
    configured: bool,
    closed: bool,
    /// A picture was attached at least once.
    has_buffer: bool,
    pool: Option<Pool>,
    generation: u32,
    /// Slot handed to the decoder by `acquire`.
    acquired: Option<usize>,
    /// Decoded, waiting for the frame callback.
    pending: Option<usize>,
    frame_wait: bool,
    buf_size: (i32, i32),
    /// Whether the last picture was wider than tall, `None` before the first.
    landscape: Option<bool>,
    /// `phone-cast fullscreen`: fullscreen whichever way the phone is held.
    keep_fullscreen: bool,
    /// The size of the last `xdg_toplevel.configure` (0 x 0: the client chooses).
    win_size: (i32, i32),
    shared: Arc<Shared>,
    fail: Option<String>,
}

impl Win {
    /// The window takes the size jff asked for (the picture's own when it asked for none) and
    /// the picture is centred in it, scaled to fit and keeping its aspect. All of it takes
    /// effect with the next commit of `video`, then of `surface`.
    fn apply_geometry(&mut self) {
        let (bw, bh) = self.buf_size;
        if bw <= 0 || bh <= 0 {
            return;
        }
        let (cw, ch) = self.win_size;
        let (ww, wh) = if cw > 0 && ch > 0 { (cw, ch) } else { (bw, bh) };
        let (x, y, w, h) = fit((bw, bh), (ww, wh));
        self.viewport.set_destination(ww, wh);
        self.video_viewport.set_destination(w, h);
        self.video_sub.set_position(x, y);
        self.xdg_surface.set_window_geometry(0, 0, ww, wh);
    }

    /// Fullscreen for a landscape picture, back to maximized for a portrait one. Asked only
    /// when the phone turns, so leaving fullscreen by hand lasts until the next turn.
    fn follow_orientation(&mut self, width: i32, height: i32) {
        let landscape = width > height;
        let before = self.landscape.replace(landscape);
        if self.keep_fullscreen || before == Some(landscape) {
            return;
        }
        if landscape {
            self.toplevel.set_fullscreen(None);
        } else if before.is_some() {
            self.toplevel.unset_fullscreen();
        }
    }

    /// Show the pending picture if the window can take one now.
    fn try_commit(&mut self) {
        if !self.configured || self.frame_wait {
            return;
        }
        let Some(index) = self.pending.take() else {
            return;
        };
        let Some(pool) = self.pool.as_mut() else {
            return;
        };
        pool.slots[index].busy = true;
        let (w, h) = (pool.width, pool.height);
        self.apply_geometry();
        let Some(pool) = self.pool.as_ref() else {
            return;
        };
        self.video.attach(Some(&pool.slots[index].buffer), 0, 0);
        self.video.damage_buffer(0, 0, w, h);
        self.video.frame(&self.qh, ());
        self.video.commit();
        if !self.has_buffer {
            // The first picture maps the window.
            self.surface.attach(Some(&self.black), 0, 0);
            self.surface.damage_buffer(0, 0, 1, 1);
        }
        // The position of the picture and the size of the window are the window's state.
        self.surface.commit();
        self.frame_wait = true;
        self.has_buffer = true;
        self.shared.shown.fetch_add(1, Ordering::Relaxed);
    }
}

impl PictureSink for Win {
    fn acquire(&mut self, width: i32, height: i32) -> Option<(*mut u8, usize)> {
        let same = self
            .pool
            .as_ref()
            .is_some_and(|pool| pool.width == width && pool.height == height);
        if !same {
            // A new size (the phone rotated). Everything of the old pool goes, the compositor
            // keeps what it still reads.
            self.follow_orientation(width, height);
            self.pending = None;
            self.acquired = None;
            self.pool = None;
            self.generation = self.generation.wrapping_add(1);
            match Pool::new(&self.shm, &self.qh, width, height, self.generation) {
                Ok(pool) => self.pool = Some(pool),
                Err(why) => {
                    self.fail = Some(why);
                    return None;
                }
            }
            self.buf_size = (width, height);
            self.shared.width.store(width as u32, Ordering::Relaxed);
            self.shared.height.store(height as u32, Ordering::Relaxed);
        }
        let pool = self.pool.as_ref()?;
        // A waiting picture is simply overwritten, otherwise any slot that is not on screen.
        let index = self
            .pending
            .or_else(|| pool.slots.iter().position(|slot| !slot.busy))?;
        self.acquired = Some(index);
        Some((pool.slot_ptr(index), pool.stride))
    }

    fn present(&mut self, _pts_us: i64) {
        if let Some(index) = self.acquired.take() {
            self.pending = Some(index);
            self.shared.decoded.fetch_add(1, Ordering::Relaxed);
            self.try_commit();
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Win {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! no_events {
    ($($interface:ty),*) => {$(
        impl Dispatch<$interface, ()> for Win {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as wayland_client::Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}
no_events!(
    WlCompositor,
    WlShm,
    WlShmPool,
    WlSurface,
    WlSubcompositor,
    WlSubsurface,
    WpViewporter,
    WpViewport
);

// The black pixel: never written again, so its release does not matter.
impl Dispatch<WlBuffer, ()> for Win {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgWmBase, ()> for Win {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Win {
    fn event(
        win: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            win.configured = true;
            if win.has_buffer {
                // A new size: the viewport follows, with the buffer that is there.
                win.apply_geometry();
                win.video.commit();
                win.surface.commit();
            } else {
                win.try_commit();
            }
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Win {
    fn event(
        win: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                win.win_size = (width.max(0), height.max(0));
            }
            xdg_toplevel::Event::Close => win.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, BufTag> for Win {
    fn event(
        win: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        tag: &BufTag,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if tag.generation == win.generation {
                if let Some(slot) = win
                    .pool
                    .as_mut()
                    .and_then(|pool| pool.slots.get_mut(tag.index))
                {
                    slot.busy = false;
                }
            }
        }
    }
}

impl Dispatch<WlCallback, ()> for Win {
    fn event(
        win: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            win.frame_wait = false;
            win.try_commit();
        }
    }
}

// ---- the thread -------------------------------------------------------------------------------

/// Run the window until it closes, `stop` is set, the channel is gone or something breaks.
pub fn run(params: Params, socket: UnixStream, link: Link) -> Exit {
    match run_inner(params, socket, &link) {
        Ok(exit) => exit,
        Err(why) => Exit::Failed(why),
    }
}

fn run_inner(params: Params, socket: UnixStream, link: &Link) -> Result<Exit, String> {
    let mut decoder = Decoder::open()?;
    *link
        .shared
        .decoder
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = decoder.name().to_string();

    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let connection = Connection::from_socket(socket).map_err(|e| e.to_string())?;
    let (globals, mut queue) =
        registry_queue_init::<Win>(&connection).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();

    let compositor: WlCompositor = globals
        .bind(&qh, 1..=4, ())
        .map_err(|e| format!("wl_compositor: {e}"))?;
    let shm: WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wl_shm: {e}"))?;
    let wm_base: XdgWmBase = globals
        .bind(&qh, 1..=6, ())
        .map_err(|e| format!("xdg_wm_base: {e}"))?;
    let subcompositor: WlSubcompositor = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wl_subcompositor: {e}"))?;
    let viewporter: WpViewporter = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wp_viewporter: {e}"))?;

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_app_id(APP_ID.to_string());
    toplevel.set_title(params.title.clone());
    // Also before fullscreen: leaving it goes back to maximized.
    toplevel.set_maximized();
    if params.fullscreen {
        toplevel.set_fullscreen(None);
    }
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    let black = black_pixel(&shm, &qh)?;
    let video = compositor.create_surface(&qh, ());
    let video_sub = subcompositor.get_subsurface(&video, &surface, &qh, ());
    // A new picture shows with its own commit, it does not wait for one of the window.
    video_sub.set_desync();
    let video_viewport = viewporter.get_viewport(&video, &qh, ());
    // The first commit has no buffer: it asks jff for the configure.
    surface.commit();

    let mut win = Win {
        shm,
        surface,
        xdg_surface,
        toplevel,
        viewport,
        black,
        video,
        video_sub,
        video_viewport,
        qh: qh.clone(),
        configured: false,
        closed: false,
        has_buffer: false,
        pool: None,
        generation: 0,
        acquired: None,
        pending: None,
        frame_wait: false,
        buf_size: (0, 0),
        landscape: None,
        keep_fullscreen: params.fullscreen,
        win_size: (0, 0),
        shared: link.shared.clone(),
        fail: None,
    };

    let mut synced = false;
    let mut fps_mark = (Instant::now(), 0u64);
    let exit = loop {
        queue
            .dispatch_pending(&mut win)
            .map_err(|e| format!("wayland: {e}"))?;
        let mut want_out = false;
        match connection.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                want_out = true;
            }
            Err(err) => return Err(format!("wayland flush: {err}")),
        }
        if let Some(why) = win.fail.take() {
            return Err(why);
        }
        if win.closed {
            break Exit::WindowClosed;
        }
        if link.stop.load(Ordering::Relaxed) {
            break Exit::Stopped;
        }

        // The jobs that are waiting. Decode them all: the stream must stay intact.
        let mut disconnected = false;
        loop {
            match link.rx.try_recv() {
                Ok(job) => {
                    if !job.key && !synced {
                        continue;
                    }
                    match decoder.push(&job.data, job.pts_us as i64, &mut win) {
                        Ok(_) => synced |= job.key,
                        Err(why) => {
                            tracing::debug!("phone-cast: decode failed: {why}");
                            decoder.flush();
                            synced = false;
                            (link.need_key)();
                        }
                    }
                    if win.fail.is_some() {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            break Exit::Stopped;
        }

        // Pictures per second, once a second.
        if fps_mark.0.elapsed() >= Duration::from_secs(1) {
            let shown = link.shared.shown.load(Ordering::Relaxed);
            let secs = fps_mark.0.elapsed().as_secs_f64();
            let fps = (shown - fps_mark.1) as f64 / secs;
            link.shared
                .fps_x10
                .store((fps * 10.0) as u32, Ordering::Relaxed);
            fps_mark = (Instant::now(), shown);
        }

        // Sleep until jff or the main thread has something. A flush that did not go through
        // also waits for room in the socket.
        let Some(guard) = queue.prepare_read() else {
            continue; // events are queued already
        };
        let flags = if want_out {
            PollFlags::IN | PollFlags::OUT
        } else {
            PollFlags::IN
        };
        let ready = {
            let conn_fd = guard.connection_fd();
            let mut fds = [
                PollFd::new(&conn_fd, flags),
                PollFd::new(&*link.wake, PollFlags::IN),
            ];
            let timeout = Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) => (
                    fds[0].revents().contains(PollFlags::IN),
                    fds[1].revents().contains(PollFlags::IN),
                ),
                Err(rustix::io::Errno::INTR) => (false, false),
                Err(err) => return Err(format!("poll: {err}")),
            }
        };
        if ready.1 {
            let mut sink = [0u8; 8];
            let _ = rustix::io::read(&*link.wake, &mut sink);
        }
        if ready.0 {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(format!("wayland read: {err}")),
            }
        } else {
            drop(guard);
        }
    };

    // Tear the window down in order, so jff sees a clean close and not a dead client.
    win.video_sub.destroy();
    win.video.destroy();
    win.toplevel.destroy();
    win.xdg_surface.destroy();
    win.surface.destroy();
    let _ = connection.flush();
    Ok(exit)
}
