//! `ext-session-lock-v1`: how a screen locker (swaylock, hyprlock, gtklock, ...) locks the
//! session.
//!
//! Smithay does the protocol, this file says what "locked" means.
//!
//! The lock surface gets frame callbacks like a window, see `JffState::extra_surfaces`, or a locker
//! that animates (gtklock) would stop after its first frame.
//!
//! Nothing else is shown. On every monitor jff draws the locker's lock surface (and the cursor)
//! on a black background: no window, no panel, no popup, no overview, no input-method popup. A
//! monitor without a lock surface yet is black.
//!
//! The on-screen keyboard. With `on-screen-keyboard` in the config a tap on the lock screen starts
//! it, or a machine with only a touchscreen could not be unlocked. Its panel is the one other
//! thing that is drawn and can be reached: a layer surface made while the session is locked, by
//! the very process jff started for it. One from before the lock is ended, and no other client's
//! counts, whatever it calls itself. A command that starts the keyboard has to `exec` it.
//!
//! Nothing else gets input. The keyboard goes to a lock surface, the pointer can only reach one.
//! Key and mouse bindings are off, with one exception: `Ctrl+Alt+F1..F12` (virtual terminal
//! switching) still works, since it's the way out when a locker misbehaves.
//!
//! Nothing can be read from the screen. Screenshots and screen capture are refused.
//!
//! The lock holds. It ends when the locker asks to unlock. A locker that dies without asking
//! leaves the session locked, as the protocol demands (the way out is a virtual terminal). A
//! second client that asks to lock while the session is locked is told it can't.
//!
//! Confirmation. The locker is told "locked" once every monitor has presented a frame drawn with
//! nothing but the lock (or black). A monitor that is off or gone is not waited for.
//!
//! Lock surfaces follow their monitor: a new mode sends the locker a new size.
//!
//! Opening the overview, an area screenshot, menus, and drags are ended when the lock starts.

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::{layer_map_for_output, LayerSurface, WindowSurfaceType};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{Logical, Physical, Point, Scale, SERIAL_COUNTER};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use crate::feature::outputs::output_rect;
use crate::render::elements::JffElement;
use crate::state::JffState;

/// What a locked monitor is cleared to.
pub const LOCKED_BACKGROUND: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Everything the protocol needs to keep between requests.
pub struct SessionLock {
    /// Only has to stay alive: it owns the global.
    #[allow(dead_code)]
    manager: SessionLockManagerState,
    locked: bool,
    /// The locker is waiting to be told the session is locked.
    confirmation: Option<SessionLocker>,
    /// Monitors that have not presented a frame with nothing but the lock yet.
    awaiting: Vec<Output>,
    /// The lock surfaces, and the monitor each one covers.
    surfaces: Vec<(LockSurface, Output)>,
    /// The panels of the on-screen keyboard jff started since the lock, and their monitors.
    keyboard: Vec<(LayerSurface, Output)>,
}

impl SessionLock {
    /// Create the protocol global.
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            manager: SessionLockManagerState::new::<JffState, _>(display, |client| {
                !crate::state::is_sandboxed(client)
            }),
            locked: false,
            confirmation: None,
            awaiting: Vec::new(),
            surfaces: Vec::new(),
            keyboard: Vec::new(),
        }
    }

    /// Whether the session is locked.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// A frame drawn with nothing but the lock reached `output`'s screen.
    pub fn presented_locked(&mut self, output: &Output) {
        self.awaiting.retain(|o| o != output);
    }

    /// The panels of the on-screen keyboard in front of the lock on `output`.
    pub fn keyboard_on<'a>(&'a self, output: &'a Output) -> impl Iterator<Item = &'a LayerSurface> {
        self.keyboard
            .iter()
            .filter(move |(_, on)| on == output)
            .map(|(panel, _)| panel)
    }

    /// The lock surfaces on `output` that are still there.
    pub fn surfaces_on<'a>(&'a self, output: &'a Output) -> impl Iterator<Item = &'a WlSurface> {
        self.surfaces
            .iter()
            .filter(move |(surface, on)| on == output && surface.alive())
            .map(|(surface, _)| surface.wl_surface())
    }
}

/// Render elements of the lock surface on `output` (nothing when it has none), in that
/// monitor's coordinates.
pub fn lock_surface_elements(
    renderer: &mut GlesRenderer,
    lock: &SessionLock,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<JffElement> {
    let mut out = Vec::new();
    for (surface, on) in lock.surfaces.iter().rev() {
        if on != output || !surface.alive() {
            continue;
        }
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                surface.wl_surface(),
                Point::<i32, Physical>::from((0, 0)),
                scale,
                1.0,
                Kind::Unspecified,
            );
        crate::render::effects::gamut::wrap_surfaces(
            &mut *renderer,
            surface.wl_surface(),
            elements,
            &mut out,
        );
    }
    out
}

/// Render elements of the on-screen keyboard on the locked `output`. In front of the lock surface.
pub fn lock_keyboard_elements(
    renderer: &mut GlesRenderer,
    lock: &SessionLock,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<JffElement> {
    let mut out = Vec::new();
    for (panel, on) in &lock.keyboard {
        if on != output || !lock.locked {
            continue;
        }
        let Some(geo) = layer_map_for_output(output).layer_geometry(panel) else {
            continue;
        };
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                panel.wl_surface(),
                geo.loc.to_physical_precise_round(scale),
                scale,
                1.0,
                Kind::Unspecified,
            );
        crate::render::effects::gamut::wrap_surfaces(
            &mut *renderer,
            panel.wl_surface(),
            elements,
            &mut out,
        );
    }
    out
}

impl JffState {
    /// A panel was made. While locked it is let through when it is the on-screen keyboard's.
    pub(crate) fn lock_new_panel(&mut self, panel: &LayerSurface, output: &Output) {
        if !self.session_lock.locked {
            return;
        }
        let pid = panel
            .wl_surface()
            .client()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .map(|creds| creds.pid);
        if pid.is_some() && pid == self.osk_pid() {
            self.session_lock
                .keyboard
                .push((panel.clone(), output.clone()));
        }
    }

    /// The on-screen keyboard was ended.
    pub(crate) fn lock_forget_keyboard(&mut self) {
        self.session_lock.keyboard.clear();
    }

    /// The surface of the on-screen keyboard under `pos` and its origin, while locked.
    fn lock_keyboard_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.session_lock.keyboard.iter().find_map(|(panel, on)| {
            let rect = output_rect(on);
            let geo = layer_map_for_output(on).layer_geometry(panel)?;
            let origin = Point::<i32, Logical>::from((rect.0, rect.1)) + geo.loc;
            let (surface, at) =
                panel.surface_under(pos - origin.to_f64(), WindowSurfaceType::TOPLEVEL)?;
            Some((surface, (origin + at).to_f64()))
        })
    }

    /// Whether the session is locked.
    pub fn session_locked(&self) -> bool {
        self.session_lock.locked
    }

    /// The lock surface that gets the keyboard: the one on the monitor with the pointer, else
    /// the first one that exists.
    pub fn lock_keyboard_surface(&self) -> Option<WlSurface> {
        let pointer = self.seat.get_pointer().map(|p| p.current_location());
        let live = || self.session_lock.surfaces.iter().filter(|(s, _)| s.alive());
        pointer
            .and_then(|pos| {
                live().find(|(_, output)| {
                    crate::primitives::layout::contains(output_rect(output), (pos.x, pos.y))
                })
            })
            .or_else(|| live().next())
            .map(|(surface, _)| surface.wl_surface().clone())
    }

    /// The lock surface under `pos` and its origin, while the session is locked: the only thing
    /// the pointer can reach then, but for the on-screen keyboard in front of it.
    pub fn lock_surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some(found) = self.lock_keyboard_under(pos) {
            return Some(found);
        }
        self.session_lock
            .surfaces
            .iter()
            .rev()
            .filter(|(surface, _)| surface.alive())
            .find(|(_, output)| {
                crate::primitives::layout::contains(output_rect(output), (pos.x, pos.y))
            })
            .map(|(surface, output)| {
                let rect = output_rect(output);
                (
                    surface.wl_surface().clone(),
                    Point::from((rect.0 as f64, rect.1 as f64)),
                )
            })
    }

    /// Once per event-loop iteration: tells the locker it's locked when every monitor shows
    /// the lock, forgets dead lock surfaces.
    pub fn service_session_lock(&mut self) {
        if !self.session_lock.locked {
            return;
        }
        let before = self.session_lock.surfaces.len();
        self.session_lock
            .surfaces
            .retain(|(surface, _)| surface.alive());
        let changed = self.session_lock.surfaces.len() != before;
        // A monitor that is gone or switched off shows nothing, there is nothing to wait for.
        let waiting: Vec<Output> = self
            .session_lock
            .awaiting
            .iter()
            .filter(|o| self.outputs.contains(o) && self.output_powered(o))
            .cloned()
            .collect();
        self.session_lock.awaiting = waiting;
        if self.session_lock.awaiting.is_empty() {
            if let Some(confirmation) = self.session_lock.confirmation.take() {
                confirmation.lock();
            }
        }
        if changed {
            self.update_keyboard_focus();
        }
    }

    /// Give every lock surface the size of its monitor, after a mode or layout change.
    pub fn relayout_lock_surfaces(&mut self) {
        for (surface, output) in &self.session_lock.surfaces {
            if !surface.alive() {
                continue;
            }
            let (_, _, width, height) = output_rect(output);
            let size = (width.max(1) as u32, height.max(1) as u32).into();
            surface.with_pending_state(|state| state.size = Some(size));
            // Does nothing when the size is the one the locker already has.
            surface.send_configure();
        }
    }
}

impl SessionLockHandler for JffState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock.manager
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Already locked: dropping `confirmation` tells this client it can't lock.
        if self.session_lock.locked {
            return;
        }
        tracing::info!("session locked");
        // Let go of everything that holds input or shows windows.
        self.cancel_screenshot();
        self.abort_overview();
        self.dismiss_popups();
        self.control_end("locked");
        self.osk_stop();
        if let Some(pointer) = self.seat.get_pointer() {
            if pointer.is_grabbed() {
                pointer.unset_grab(
                    self,
                    SERIAL_COUNTER.next_serial(),
                    smithay::backend::input::InputTime::now(),
                );
            }
        }
        self.session_lock.locked = true;
        crate::app::supervise::note_locked(true);
        self.session_lock.confirmation = Some(confirmation);
        // The locker hears "locked" when each of these has shown a frame with only the lock.
        self.session_lock.awaiting = self
            .outputs
            .iter()
            .filter(|o| self.output_powered(o))
            .cloned()
            .collect();
        self.queue_redraw_all();
        self.update_keyboard_focus();
        self.refresh_pointer_focus();
    }

    fn unlock(&mut self) {
        if !self.session_lock.locked {
            return;
        }
        tracing::info!("session unlocked");
        self.osk_stop();
        self.session_lock.locked = false;
        crate::app::supervise::note_locked(false);
        self.session_lock.confirmation = None;
        self.session_lock.awaiting.clear();
        self.session_lock.surfaces.clear();
        self.update_keyboard_focus();
        self.refresh_pointer_focus();
    }

    fn lock_destroyed(
        &mut self,
        _lock: &smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
    ) {
        // A locker that goes away without `unlock` leaves the session locked.
    }

    fn new_surface(&mut self, surface: LockSurface, wl_output: WlOutput) {
        let Some(output) = Output::from_resource(&wl_output) else {
            return;
        };
        let (_, _, width, height) = output_rect(&output);
        surface.with_pending_state(|state| {
            state.size = Some((width.max(1) as u32, height.max(1) as u32).into());
        });
        surface.send_configure();
        self.session_lock.surfaces.push((surface, output));
        self.update_keyboard_focus();
        self.refresh_pointer_focus();
    }
}
