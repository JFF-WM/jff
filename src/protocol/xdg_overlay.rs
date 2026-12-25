//! xdg-overlay-surface-v1: a client draws on top of another client's window, named by an
//! xdg-foreign handle.
//!
//! An overlay is drawn and hit-tested as part of its target, so it follows the target's stacking,
//! workspace and visibility. A target resize is held back until the overlays have redrawn for it
//! ("configure match"), for at most [`MATCH_TIMEOUT`].
//!
//! Not drawn over a `scale-resolution` window, in the overview or in captures of one window.

use std::time::Duration;

use smithay::backend::renderer::buffer_dimensions;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{Window, WindowSurfaceType};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Logical, Physical, Point, Scale, Serial, Size, SERIAL_COUNTER};
use smithay::wayland::compositor::{
    add_blocker, add_destruction_hook, add_pre_commit_hook, give_role, with_states, Barrier,
    BufferAssignment, Cacheable, CompositorHandler, SurfaceAttributes,
};
use smithay::wayland::shell::xdg::SurfaceCachedState;
use smithay::wayland::viewporter::ViewportCachedState;

use super::xdg_overlay_bindings::server::xdg_overlay_surface_manager_v1::{
    self as manager_v1, XdgOverlaySurfaceManagerV1 as Manager,
};
use super::xdg_overlay_bindings::server::xdg_overlay_surface_v1::{
    self as overlay_v1, XdgOverlaySurfaceV1 as OverlayObject,
};
use crate::render::effects::gamut;
use crate::render::elements::JffElement;
use crate::render::private;
use crate::state::{is_sandboxed, JffState};

const ROLE: &str = "xdg_overlay_surface_v1";
const MATCH_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_IN_FLIGHT: usize = 64;

/// The double-buffered requests of an overlay.
#[derive(Clone, Copy, Default, Debug)]
struct OverlayState {
    offset: (i32, i32),
    input: bool,
    keyboard: bool,
    acked: Option<u32>,
    /// Input or capture was enabled in this update: go to the top.
    raise: bool,
}

impl Cacheable for OverlayState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        let out = *self;
        self.raise = false;
        out
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        let raise = into.raise || self.raise;
        *into = self;
        into.raise = raise;
    }
}

struct Overlay {
    surface: WlSurface,
    object: OverlayObject,
    /// `None` once `closed` was sent.
    target: Option<WlSurface>,
    handle: String,
    sent: Vec<u32>,
    /// A serial was acknowledged, so buffers are allowed.
    configured: bool,
}

/// A target resize waiting for its overlays.
struct Wait {
    serial: u32,
    target: WlSurface,
    barrier: Barrier,
    pending: Vec<OverlayObject>,
    clients: Vec<Client>,
}

pub struct XdgOverlays {
    _global: GlobalId,
    /// Bottom to top.
    overlays: Vec<Overlay>,
    waits: Vec<Wait>,
    /// Targets that have our hooks, with the last committed content size.
    targets: Vec<(WlSurface, (i32, i32))>,
}

impl XdgOverlays {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            _global: display.create_global::<JffState, Manager, ()>(1, ()),
            overlays: Vec::new(),
            waits: Vec::new(),
            targets: Vec::new(),
        }
    }

    pub fn is_overlay(&self, surface: &WlSurface) -> bool {
        self.overlays.iter().any(|o| o.surface == *surface)
    }

    /// Whether anything is drawn over `target`.
    pub fn covers(&self, target: &WlSurface) -> bool {
        self.of(target).next().is_some()
    }

    /// Mapped overlays of `target`, top first.
    fn of<'a>(&'a self, target: &'a WlSurface) -> impl Iterator<Item = &'a Overlay> {
        self.overlays
            .iter()
            .rev()
            .filter(move |o| o.target.as_ref() == Some(target) && has_buffer(&o.surface))
    }

    pub fn surfaces_of(&self, target: &WlSurface) -> Vec<WlSurface> {
        self.of(target).map(|o| o.surface.clone()).collect()
    }

    /// The overlay that takes the keys meant for `target`.
    pub fn keyboard_capture(&self, target: &WlSurface) -> Option<WlSurface> {
        self.of(target)
            .find(|o| current(&o.surface).keyboard)
            .map(|o| o.surface.clone())
    }

    /// The overlay surface under `pos` for a target whose content is at `content`, and its origin.
    pub fn under(
        &self,
        window: &Window,
        content: (i32, i32),
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let target = window.toplevel()?.wl_surface();
        self.of(target).find_map(|o| {
            let state = current(&o.surface);
            if !state.input {
                return None;
            }
            let origin: Point<i32, Logical> = Point::from(content) + Point::from(state.offset);
            under_from_surface_tree(
                &o.surface,
                pos - origin.to_f64(),
                (0, 0),
                WindowSurfaceType::ALL,
            )
            .map(|(surface, loc)| (surface, (origin + loc).to_f64()))
        })
    }

    /// Render elements for the overlays of `window`, front to back.
    pub fn elements(
        &self,
        renderer: &mut GlesRenderer,
        window: &Window,
        content: Point<i32, Logical>,
        scale: Scale<f64>,
        opacity: f32,
        out: &mut Vec<JffElement>,
    ) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        if private::hides_window(window) {
            return;
        }
        for o in self.of(toplevel.wl_surface()) {
            let at = content + Point::from(current(&o.surface).offset);
            let loc: Point<i32, Physical> = at.to_physical_precise_round(scale);
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut *renderer,
                    &o.surface,
                    loc,
                    scale,
                    opacity,
                    Kind::Unspecified,
                );
            gamut::wrap_surfaces(&mut *renderer, &o.surface, elements, out);
        }
    }

    fn index_of(&self, object: &OverlayObject) -> Option<usize> {
        self.overlays.iter().position(|o| o.object == *object)
    }
}

fn current(surface: &WlSurface) -> OverlayState {
    with_states(surface, |states| {
        *states.cached_state.get::<OverlayState>().current()
    })
}

fn set_pending(surface: &WlSurface, change: impl FnOnce(&mut OverlayState)) {
    if surface.is_alive() {
        with_states(surface, |states| {
            change(states.cached_state.get::<OverlayState>().pending())
        });
    }
}

fn has_buffer(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

/// The content size `target` has once its pending update applies, `None` if it can't be told.
fn pending_size(target: &WlSurface) -> Option<(i32, i32)> {
    let current_size = with_renderer_surface_state(target, |state| state.surface_size()).flatten();
    with_states(target, |states| {
        let geometry = {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            cached.pending().geometry.or(cached.current().geometry)
        };
        if let Some(geometry) = geometry {
            return Some((geometry.size.w, geometry.size.h));
        }
        let destination = states
            .cached_state
            .get::<ViewportCachedState>()
            .pending()
            .dst;
        if let Some(size) = destination {
            return Some((size.w, size.h));
        }
        let mut cached = states.cached_state.get::<SurfaceAttributes>();
        let attributes = cached.pending();
        match &attributes.buffer {
            Some(BufferAssignment::NewBuffer(buffer)) => {
                let size: Size<i32, Logical> = buffer_dimensions(buffer)?
                    .to_logical(attributes.buffer_scale, attributes.buffer_transform.into());
                Some((size.w, size.h))
            }
            Some(BufferAssignment::Removed) => None,
            None => current_size.map(|size| (size.w, size.h)),
        }
    })
}

fn send_configure(overlay: &mut Overlay, serial: u32, size: (i32, i32)) {
    overlay.sent.push(serial);
    if overlay.sent.len() > MAX_IN_FLIGHT {
        overlay.sent.remove(0);
    }
    overlay.object.configure(serial, size.0, size.1);
}

impl JffState {
    fn overlay_watch_target(&mut self, target: &WlSurface) -> (i32, i32) {
        if let Some((_, size)) = self.xdg_overlays.targets.iter().find(|(t, _)| t == target) {
            return *size;
        }
        let size = pending_size(target).unwrap_or_default();
        self.xdg_overlays.targets.push((target.clone(), size));
        add_pre_commit_hook::<JffState, _>(target, |state, _, surface| {
            state.overlay_target_commit(surface)
        });
        add_destruction_hook::<JffState, _>(target, |state, surface| {
            state.overlay_target_gone(surface)
        });
        size
    }

    fn overlay_target_commit(&mut self, target: &WlSurface) {
        let Some(size) = pending_size(target) else {
            return;
        };
        let overlays = &mut self.xdg_overlays;
        let Some((_, last)) = overlays.targets.iter_mut().find(|(t, _)| t == target) else {
            return;
        };
        if *last == size {
            return;
        }
        *last = size;
        let serial = u32::from(SERIAL_COUNTER.next_serial());
        let mut pending = Vec::new();
        let mut clients: Vec<Client> = target.client().into_iter().collect();
        for overlay in &mut overlays.overlays {
            if overlay.target.as_ref() != Some(target) {
                continue;
            }
            send_configure(overlay, serial, size);
            // One that shows nothing yet has nothing to fall out of step.
            if has_buffer(&overlay.surface) {
                pending.push(overlay.object.clone());
                clients.extend(overlay.surface.client());
            }
        }
        if pending.is_empty() {
            return;
        }
        let barrier = Barrier::new(false);
        add_blocker(target, barrier.clone());
        overlays.waits.push(Wait {
            serial,
            target: target.clone(),
            barrier,
            pending,
            clients,
        });
        let timer = Timer::from_duration(MATCH_TIMEOUT);
        let inserted = self.loop_handle.insert_source(timer, move |_, _, state| {
            state.overlay_match_timed_out(serial);
            TimeoutAction::Drop
        });
        if inserted.is_err() {
            self.overlay_release(serial);
        }
    }

    /// Let the held updates up to `serial` apply, once the current request is done with.
    fn overlay_release(&mut self, serial: u32) {
        let Some(target) = self
            .xdg_overlays
            .waits
            .iter()
            .find(|w| w.serial == serial)
            .map(|w| w.target.clone())
        else {
            return;
        };
        let mut done = Vec::new();
        self.xdg_overlays.waits.retain_mut(|wait| {
            // Serials wrap.
            let earlier = serial.wrapping_sub(wait.serial) < u32::MAX / 2;
            let release = wait.target == target && earlier;
            if release {
                done.push((wait.barrier.clone(), std::mem::take(&mut wait.clients)));
            }
            !release
        });
        self.loop_handle.insert_idle(move |state| {
            for (barrier, _) in &done {
                barrier.signal();
            }
            let display = state.display_handle.clone();
            for client in done.iter().flat_map(|(_, clients)| clients) {
                // A disconnected client has no compositor state left to advance.
                if display
                    .backend_handle()
                    .get_client_data(client.id())
                    .is_ok()
                {
                    state
                        .client_compositor_state(client)
                        .blocker_cleared(state, &display);
                }
            }
        });
    }

    fn overlay_match_timed_out(&mut self, serial: u32) {
        let Some(wait) = self.xdg_overlays.waits.iter().find(|w| w.serial == serial) else {
            return;
        };
        for object in wait.pending.clone() {
            tracing::warn!(
                "xdg-overlay: {:?} did not answer a resize, closing it",
                object.id()
            );
            self.overlay_close(&object);
        }
        self.overlay_release(serial);
    }

    /// `object` no longer holds anything back.
    fn overlay_stop_waiting(&mut self, object: &OverlayObject) {
        let mut ready = Vec::new();
        for wait in &mut self.xdg_overlays.waits {
            wait.pending.retain(|o| o != object);
            if wait.pending.is_empty() {
                ready.push(wait.serial);
            }
        }
        for serial in ready {
            self.overlay_release(serial);
        }
    }

    fn overlay_close(&mut self, object: &OverlayObject) {
        if let Some(at) = self.xdg_overlays.index_of(object) {
            if self.xdg_overlays.overlays[at].target.take().is_some() {
                object.closed();
                self.queue_redraw_all();
            }
        }
    }

    fn overlay_target_gone(&mut self, target: &WlSurface) {
        let objects: Vec<_> = self
            .xdg_overlays
            .overlays
            .iter()
            .filter(|o| o.target.as_ref() == Some(target))
            .map(|o| o.object.clone())
            .collect();
        for object in objects {
            self.overlay_close(&object);
            self.overlay_stop_waiting(&object);
        }
        self.xdg_overlays.targets.retain(|(t, _)| t != target);
    }

    /// Close overlays whose handle was revoked. Runs every loop pass.
    pub fn refresh_overlays(&mut self) {
        crate::zone!("refresh_overlays");
        if self.xdg_overlays.overlays.is_empty() {
            return;
        }
        let revoked: Vec<_> = self
            .xdg_overlays
            .overlays
            .iter()
            .filter(|o| {
                o.target.is_some() && self.xdg_foreign_state.exported_surface(&o.handle) != o.target
            })
            .map(|o| o.object.clone())
            .collect();
        for object in revoked {
            self.overlay_close(&object);
            self.overlay_stop_waiting(&object);
        }
    }

    /// Before an overlay's commit: enforce the configure, and tie the update to a held resize.
    fn overlay_pre_commit(&mut self, surface: &WlSurface) {
        let Some(overlay) = self
            .xdg_overlays
            .overlays
            .iter_mut()
            .find(|o| o.surface == *surface)
        else {
            return;
        };
        let (acked, attaches) = with_states(surface, |states| {
            let acked = states.cached_state.get::<OverlayState>().pending().acked;
            let attaches = matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            );
            (acked, attaches)
        });
        overlay.configured |= acked.is_some();
        if attaches && !overlay.configured {
            overlay.object.post_error(
                overlay_v1::Error::UnconfiguredBuffer,
                "buffer committed before the first ack_configure",
            );
            return;
        }
        let Some(acked) = acked else {
            return;
        };
        let object = overlay.object.clone();
        let mut ready = Vec::new();
        for wait in &mut self.xdg_overlays.waits {
            let answered = acked.wrapping_sub(wait.serial) < u32::MAX / 2;
            if answered && wait.pending.contains(&object) {
                wait.pending.retain(|o| *o != object);
                add_blocker(surface, wait.barrier.clone());
                if wait.pending.is_empty() {
                    ready.push(wait.serial);
                }
            }
        }
        for serial in ready {
            self.overlay_release(serial);
        }
    }

    /// An applied commit of an overlay's surface tree.
    pub fn overlay_commit(&mut self, root: &WlSurface) {
        let overlays = &mut self.xdg_overlays.overlays;
        if let Some(at) = overlays.iter().position(|o| o.surface == *root) {
            if current(root).raise {
                with_states(root, |states| {
                    states.cached_state.get::<OverlayState>().current().raise = false;
                });
                let overlay = overlays.remove(at);
                overlays.push(overlay);
            }
        }
        self.queue_redraw_all();
    }
}

impl GlobalDispatch<Manager, ()> for JffState {
    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<Manager>,
        _data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        data_init.init(resource, ());
    }

    // It can read another app's keys.
    fn can_view(client: Client, _data: &()) -> bool {
        !is_sandboxed(&client)
    }
}

impl Dispatch<Manager, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        manager: &Manager,
        request: manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        let manager_v1::Request::GetOverlaySurface {
            id,
            surface,
            handle,
        } = request
        else {
            return;
        };
        let object = data_init.init(id, ());
        if give_role(&surface, ROLE).is_err() || state.xdg_overlays.is_overlay(&surface) {
            manager.post_error(manager_v1::Error::Role, "the wl_surface already has a role");
            return;
        }
        // Hooks stay on a surface for its life, so add this one once.
        let first = with_states(&surface, |states| {
            states.data_map.insert_if_missing_threadsafe(|| Hooked)
        });
        if first {
            add_pre_commit_hook::<JffState, _>(&surface, |state, _, surface| {
                state.overlay_pre_commit(surface)
            });
        }
        let target = state.xdg_foreign_state.exported_surface(&handle);
        let mut overlay = Overlay {
            surface,
            object,
            target: target.clone(),
            handle,
            sent: Vec::new(),
            configured: false,
        };
        match target {
            Some(target) => {
                let size = state.overlay_watch_target(&target);
                let serial = SERIAL_COUNTER.next_serial();
                send_configure(&mut overlay, serial.into(), size);
            }
            None => overlay.object.closed(),
        }
        state.xdg_overlays.overlays.push(overlay);
    }
}

/// Marks a surface that has the overlay pre-commit hook.
struct Hooked;

impl Dispatch<OverlayObject, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        object: &OverlayObject,
        request: overlay_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        let Some(overlay) = state
            .xdg_overlays
            .overlays
            .iter()
            .find(|o| o.object == *object)
        else {
            return;
        };
        let surface = &overlay.surface;
        match request {
            overlay_v1::Request::AckConfigure { serial } => {
                if overlay.sent.contains(&u32::from(Serial::from(serial))) {
                    set_pending(surface, |s| s.acked = Some(serial));
                } else {
                    object.post_error(overlay_v1::Error::InvalidSerial, "unknown serial");
                }
            }
            overlay_v1::Request::SetOffset { x, y } => set_pending(surface, |s| s.offset = (x, y)),
            overlay_v1::Request::SetInputEnabled { enabled } => set_pending(surface, |s| {
                s.input = enabled != 0;
                s.raise |= s.input;
            }),
            overlay_v1::Request::SetKeyboardCapture { enabled } => set_pending(surface, |s| {
                s.keyboard = enabled != 0;
                s.raise |= s.keyboard;
            }),
            overlay_v1::Request::Destroy => {}
        }
    }

    fn destroyed(state: &mut JffState, _client: ClientId, object: &OverlayObject, _data: &()) {
        if let Some(at) = state.xdg_overlays.index_of(object) {
            let overlay = state.xdg_overlays.overlays.remove(at);
            set_pending(&overlay.surface, |s| *s = OverlayState::default());
            state.overlay_stop_waiting(object);
            state.queue_redraw_all();
        }
    }
}
