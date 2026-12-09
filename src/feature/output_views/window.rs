//! The window of an output view: an xdg toplevel that jff opens itself, as a client of itself
//! (the way `protocol/transient_seat.rs` runs its registry probe), so a view needs no program
//! of its own. To the desk it is an ordinary window, so it opens in a tile or a tab like any
//! other, and the view is drawn in its middle (`sync_anchored_views`).
//!
//! The client has no thread: its socket is a source of jff's event loop, which reads it, lets
//! the client answer (a configure is acked and drawn at once), and flushes. Nothing here
//! blocks, because the other end of the socket is jff.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::state::JffState;

/// The colour of the window (premultiplied ARGB8888, little endian: B, G, R, A). It shows
/// around a view whose output is smaller than the window.
const FILL: [u8; 4] = [0x22, 0x18, 0x14, 0xff];
/// The size until the compositor says one.
const DEFAULT_SIZE: (i32, i32) = (1280, 720);

/// One window of a view, and its connection to jff.
pub(super) struct ViewWindow {
    connection: Connection,
    queue: EventQueue<Client>,
    state: Client,
}

struct Client {
    app_id: String,
    title: String,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    xdg: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    buffer: Option<wl_buffer::WlBuffer>,
    /// The size jff asked for last (0: as you like).
    size: (i32, i32),
    /// The window was closed: nothing is left of it.
    closed: bool,
}

impl Client {
    /// Make the toplevel once every global it needs has been seen.
    fn open(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_some() || self.shm.is_none() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (&self.compositor, &self.wm_base) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title(self.title.clone());
        toplevel.set_app_id(self.app_id.clone());
        surface.commit();
        self.surface = Some(surface);
        self.xdg = Some(xdg);
        self.toplevel = Some(toplevel);
    }

    /// Fill the window, at the size jff configured.
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let (Some(shm), Some(surface)) = (&self.shm, &self.surface) else {
            return;
        };
        let (w, h) = if self.size.0 > 0 && self.size.1 > 0 {
            self.size
        } else {
            DEFAULT_SIZE
        };
        let Some(buffer) = fill_buffer(shm, qh, w, h) else {
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, w, h);
        surface.commit();
        if let Some(old) = self.buffer.replace(buffer) {
            old.destroy();
        }
    }

    /// jff asked the window to close: let go of everything, so the toplevel is gone.
    fn close(&mut self) {
        if let Some(toplevel) = self.toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg) = self.xdg.take() {
            xdg.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        self.closed = true;
    }
}

/// A shm buffer of `w` x `h` filled with [`FILL`].
fn fill_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<Client>,
    w: i32,
    h: i32,
) -> Option<wl_buffer::WlBuffer> {
    let dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let path = format!("{dir}/jff-view-window-{}-{w}x{h}", std::process::id());
    fs::remove_file(&path).ok();
    let made = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path);
    let mut file = match made {
        Ok(file) => file,
        Err(err) => {
            tracing::warn!("view window: cannot make the shm file {path}: {err}");
            return None;
        }
    };
    // The open file keeps the data alive.
    fs::remove_file(&path).ok();
    let row: Vec<u8> = FILL
        .iter()
        .copied()
        .cycle()
        .take(w.max(1) as usize * 4)
        .collect();
    for _ in 0..h.max(1) {
        if let Err(err) = file.write_all(&row) {
            tracing::warn!("view window: cannot fill the shm file: {err}");
            return None;
        }
    }
    let pool = shm.create_pool(file.as_fd(), w * h * 4, qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    Some(buffer)
}

impl JffState {
    /// Open the window of view `view_id`: a toplevel with this app id and title. It does not
    /// exist yet when this returns, it opens as jff and the client talk to each other in
    /// the next passes of the event loop.
    pub(super) fn start_view_window(
        &mut self,
        view_id: u32,
        app_id: String,
        title: String,
    ) -> anyhow::Result<()> {
        let (ours, theirs) = UnixStream::pair()?;
        // Both ends share one file description, so this also makes the client's reads not block.
        theirs.set_nonblocking(true)?;
        let wake = theirs.try_clone()?;
        let connection = Connection::from_socket(theirs)?;
        let queue = connection.new_event_queue::<Client>();
        connection.display().get_registry(&queue.handle(), ());
        connection.flush()?;
        self.insert_client(ours);
        self.loop_handle
            .insert_source(
                Generic::new(wake, Interest::READ, Mode::Level),
                move |_, _, state: &mut JffState| Ok(state.run_view_window(view_id)),
            )
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        self.output_views.windows.insert(
            view_id,
            ViewWindow {
                connection,
                queue,
                state: Client {
                    app_id,
                    title,
                    compositor: None,
                    shm: None,
                    wm_base: None,
                    surface: None,
                    xdg: None,
                    toplevel: None,
                    buffer: None,
                    size: (0, 0),
                    closed: false,
                },
            },
        );
        Ok(())
    }

    /// The socket of a view's window has something: read it, let the client answer.
    fn run_view_window(&mut self, view_id: u32) -> PostAction {
        let Some(window) = self.output_views.windows.get_mut(&view_id) else {
            // The view is gone, and with it the client.
            return PostAction::Remove;
        };
        let mut broken = None;
        if let Some(guard) = window.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => broken = Some(err.to_string()),
            }
        }
        if broken.is_none() {
            if let Err(err) = window.queue.dispatch_pending(&mut window.state) {
                broken = Some(err.to_string());
            }
        }
        if broken.is_none() {
            if let Err(err) = window.connection.flush() {
                broken = Some(err.to_string());
            }
        }
        let closed = window.state.closed;
        if let Some(err) = &broken {
            tracing::warn!("view {view_id}: its window's connection stopped: {err}");
        }
        if broken.is_some() || closed {
            self.output_views.windows.remove(&view_id);
            return PostAction::Remove;
        }
        PostAction::Continue
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base =
                        Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(name, 1, qh, ()));
                }
                _ => {}
            }
            state.open(qh);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.draw(qh);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => state.size = (width, height),
            xdg_toplevel::Event::Close => state.close(),
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
