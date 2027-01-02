//! Monitors in the shared desktop space: where each one sits, and what that means for windows
//! and the pointer. Backend-agnostic, the TTY backend calls in when monitors come and go.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use smithay::backend::input::{AbsolutePositionEvent, InputBackend, InputTime};
use smithay::desktop::space::SpaceElement;
use smithay::desktop::{layer_map_for_output, Window, WindowSurfaceType};
use smithay::input::pointer::ClickGrab;
use smithay::input::pointer::MotionEvent;
use smithay::output::{Output, Scale as OutputScale};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WireTransform;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::IsAlive;
use smithay::utils::{Logical, Point, Rectangle, Size, Transform, SERIAL_COUNTER};
use smithay::wayland::compositor::{send_surface_state, with_states, SurfaceData};
use smithay::wayland::fractional_scale::with_fractional_scale;

use crate::config::{Config, ModeRequest, OutputConfig, RuleOutput, WindowRule};
use crate::desk::{Side, WindowId, WindowMode};
use crate::input::grabs::scaled_click::ScaledClickGrab;
use crate::ipc::OutputOp;
use crate::primitives::edid::Identity;
use crate::primitives::geom;
use crate::primitives::layout::{self, Rect};
use crate::primitives::preferred_buffer::follow_monitor;
use crate::primitives::suspend::{behind_cover, suspended};
use crate::state::JffState;

/// Area used when there is no monitor at all.
const NO_OUTPUT: Rect = (0, 0, 800, 600);

/// Create the `wl_output` global of `output`. A client that was given one monitor
/// (`ClientState::single_output`) only sees the global of that one, every other client sees
/// all of them. The monitors present at startup and the ones plugged in later both go through
/// here, so the filter applies to all of them.
pub fn advertise_output(
    display: &smithay::reexports::wayland_server::DisplayHandle,
    output: &Output,
) -> smithay::reexports::wayland_server::backend::GlobalId {
    let name = output.name();
    output.create_global_with_filter::<JffState, _>(display, move |client: &Client| {
        client
            .get_data::<crate::state::ClientState>()
            .and_then(|state| state.single_output.as_deref())
            .is_none_or(|only| only == name)
    })
}

pub(crate) const EDGE_MARGIN: f64 = 2.0;

/// The longest an unplugged monitor's global stays around for clients to react first.
pub const GLOBAL_GRACE: Duration = Duration::from_secs(10);

/// What a removed global waits for before it is destroyed. A client that bound a global at the
/// moment it was removed gets an error, so it is kept for [`GLOBAL_GRACE`], or until every
/// client that saw it has left. `C` is a client's id.
#[derive(Clone, Debug)]
pub struct Retirement<C> {
    since: Instant,
    /// Clients that were connected at the removal. Later ones never saw the global.
    clients: HashSet<C>,
}

impl<C: Eq + Hash> Retirement<C> {
    pub fn new(since: Instant, clients: HashSet<C>) -> Self {
        Self { since, clients }
    }

    /// Whether the global can be destroyed now, given the clients still `connected`.
    pub fn ready(&self, now: Instant, connected: &HashSet<C>) -> bool {
        now.duration_since(self.since) >= GLOBAL_GRACE || self.clients.is_disjoint(connected)
    }
}

/// One video mode a connected monitor offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorMode {
    pub width: i32,
    pub height: i32,
    /// Refresh in mHz, as `wl_output` reports it.
    pub refresh: i32,
    pub preferred: bool,
}

/// A connected monitor, lit or not, and its modes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// Connector name, like `DP-1`.
    pub name: String,
    /// Physical size in mm, `(0, 0)` when unknown.
    pub size_mm: (i32, i32),
    pub modes: Vec<MonitorMode>,
    /// Who made it and which one it is, from its EDID.
    pub identity: Identity,
}

impl Monitor {
    /// What a person would call the monitor: `make model (name)`, or just the connector name
    /// when the EDID says neither make nor model.
    pub fn description(&self) -> String {
        if self.identity.make.is_none() && self.identity.model.is_none() {
            return self.name.clone();
        }
        format!(
            "{} {} ({})",
            self.identity.make(),
            self.identity.model(),
            self.name
        )
    }

    /// Whether the monitor offers the requested size (and refresh, when one is given).
    pub fn has_mode(&self, request: &ModeRequest) -> bool {
        self.modes.iter().any(|m| {
            (m.width, m.height) == (request.width, request.height)
                && request
                    .refresh
                    .map_or(true, |hz| mhz_to_hz(m.refresh) == hz)
        })
    }
}

/// `wl_output` refresh (mHz) to whole Hz, as the config uses.
pub fn mhz_to_hz(mhz: i32) -> i32 {
    (mhz + 500) / 1000
}

/// The size of the picture drawn for `output`, in pixels: its mode in the orientation the
/// monitor is used in, so width and height are swapped for a quarter turn. The output's
/// compositor turns the frame onto the panel, so everything is drawn upright at this size.
/// `None` when the monitor has no mode (is off).
pub fn frame_size(output: &Output) -> Option<(i32, i32)> {
    let mode = output.current_mode()?;
    let size = output.current_transform().transform_size(mode.size);
    Some((size.w, size.h))
}

/// The scale `name` is asked to be drawn at, 1 when the config says nothing.
pub fn wanted_scale(config: &Config, name: &str) -> f64 {
    config.output(name).map_or(1.0, OutputConfig::scale)
}

/// The area `output` covers in the shared space, in logical pixels: the size of its picture
/// divided by its scale.
pub fn output_rect(output: &Output) -> Rect {
    let loc = output.current_location();
    let size = frame_size(output).unwrap_or((0, 0));
    let scale = output.current_scale().fractional_scale();
    let logical = |pixels: i32| (f64::from(pixels) / scale).round() as i32;
    (loc.x, loc.y, logical(size.0), logical(size.1))
}

/// The transform that undoes `transform`. Smithay's `Transform::invert` swaps 90 and 270, which is
/// right for a turn, but it also swaps `Flipped90` and `Flipped270`. Those two are reflections
/// across a diagonal, and a reflection is its own inverse, so they stay as they are.
fn undo(transform: Transform) -> Transform {
    match transform {
        Transform::Flipped90 | Transform::Flipped270 => transform,
        other => other.invert(),
    }
}

/// Where a point of a panel's own picture (`native` pixels, `point` in them) is in the upright
/// frame drawn for it: what `transform` did to the frame, undone.
pub fn upright_point(transform: Transform, native: (i32, i32), point: (f64, f64)) -> (f64, f64) {
    let area: Size<f64, Logical> = (f64::from(native.0), f64::from(native.1)).into();
    let upright = undo(transform).transform_point_in(Point::from(point), &area);
    (upright.x, upright.y)
}

impl JffState {
    /// Where an absolute device (touchscreen, pen) event is on `output`, from the monitor's own
    /// top left, in logical pixels. The device reports where it was touched on the panel as
    /// built, so on a turned monitor that is turned back to the upright frame the windows are in,
    /// and a scaled one is divided by its scale. (Winit has no turned panel: its output only
    /// mirrors the picture on its way into the host's window.)
    pub fn absolute_on_output<B: InputBackend, E: AbsolutePositionEvent<B>>(
        &self,
        output: &Output,
        event: &E,
    ) -> Point<f64, Logical> {
        let (native, transform) = match output.current_mode() {
            Some(mode) if self.backend.is_tty() => {
                ((mode.size.w, mode.size.h), output.current_transform())
            }
            _ => {
                let rect = output_rect(output);
                ((rect.2, rect.3), Transform::Normal)
            }
        };
        let at = event.position_transformed(Size::<i32, Logical>::from(native));
        let scale = output.current_scale().fractional_scale();
        let (x, y) = upright_point(transform, native, (at.x, at.y));
        (x / scale, y / scale).into()
    }

    /// Area of every monitor, in the order they were added.
    pub fn output_rects(&self) -> Vec<Rect> {
        self.outputs.iter().map(output_rect).collect()
    }

    /// Where a mouse or touchpad (relative motion) may take the pointer: [`JffState::pointer_bounds`]
    /// without the transient (virtual) outputs, unless `pointer-on-transient-outputs` is on or
    /// there is no real monitor. Absolute devices (tablet, touch, a remote desktop's virtual
    /// pointer) keep using `pointer_bounds`, so an output shown on a tablet stays reachable.
    pub fn relative_pointer_bounds(&self) -> Vec<Rect> {
        if self.config.pointer_on_transient_outputs() {
            return self.pointer_bounds();
        }
        // Only a player's mouse is on a virtual output (see `shared_pointer`), and stays on it.
        let at = self.pointer().current_location();
        if let Some(rect) = self.transient_rect_at(at) {
            return vec![rect];
        }
        let real: Vec<Rect> = self
            .outputs
            .iter()
            .filter(|o| !self.transient_outputs.contains(o))
            .map(output_rect)
            .collect();
        if real.is_empty() {
            self.pointer_bounds()
        } else {
            real
        }
    }

    /// Monitor the pointer is on, or the closest one.
    pub fn rect_at_pointer(&self) -> Rect {
        let rects = self.output_rects();
        let p = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        layout::nearest((p.x, p.y), &rects)
            .map(|i| rects[i])
            .unwrap_or(NO_OUTPUT)
    }

    /// The monitor a new window should open on, as an index into `outputs`.
    ///
    /// The monitor the pointer is on, unless a window already fills it (there is no free room
    /// there). Then the closest monitor with room is used, so a second window doesn't open on
    /// top of a maximized first one. A window that isn't shown yet counts
    /// as filling its monitor when new windows are maximized, since that is what it will do.
    /// A monitor with a tiling container on it is filled too. Transient (virtual) outputs
    /// are never chosen while a real monitor exists.
    pub fn placement_output_index(&self) -> Option<usize> {
        let rects = self.output_rects();
        if rects.is_empty() {
            return None;
        }
        let pointer = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        let pointer = (pointer.x, pointer.y);
        // Virtual monitors (transient outputs) are never where a new window opens, unless
        // they are all there is.
        let real: Vec<bool> = self
            .outputs
            .iter()
            .map(|o| !self.transient_outputs.contains(o))
            .collect();
        let any_real = real.iter().any(|&r| r);
        let usable = |i: usize| !any_real || real[i];
        let home = layout::nearest(pointer, &rects)?;
        let home = if usable(home) {
            home
        } else {
            (0..rects.len())
                .filter(|&i| usable(i))
                .min_by(|&a, &b| {
                    let d = |i: usize| {
                        let r = rects[i];
                        let c = layout::center((r.0, r.1), (r.2, r.3));
                        (c.0 - pointer.0).powi(2) + (c.1 - pointer.1).powi(2)
                    };
                    d(a).total_cmp(&d(b))
                })
                .unwrap_or(home)
        };

        let auto_maximize = self.config.maximize_new_windows();
        let mut filled = vec![false; rects.len()];
        for entry in self.desk.all_top_down() {
            if !self.desk.is_visible(entry) {
                continue;
            }
            // A container fills its monitor, whatever the modes of its members say: they are
            // placed by the tree, and float as far as the desk is concerned.
            if let Some(area) = entry
                .container
                .and_then(|id| self.desk.container(id))
                .and_then(|container| container.area())
            {
                let at = layout::center((area.0, area.1), (area.2, area.3));
                if let Some(i) = layout::nearest(at, &rects) {
                    filled[i] = true;
                }
                continue;
            }
            let fills = match entry.mode {
                WindowMode::Maximized | WindowMode::Fullscreen => true,
                WindowMode::Floating => auto_maximize && !entry.fitted,
                WindowMode::Snapped(_) => false,
            };
            if !fills {
                continue;
            }
            let size = entry.window.geometry().size;
            let at = layout::center(entry.pos, (size.w, size.h));
            if let Some(i) = layout::nearest(at, &rects) {
                filled[i] = true;
            }
        }
        if !filled[home] {
            return Some(home);
        }
        let distance = |i: usize| {
            let r = rects[i];
            let c = layout::center((r.0, r.1), (r.2, r.3));
            (c.0 - pointer.0).powi(2) + (c.1 - pointer.1).powi(2)
        };
        (0..rects.len())
            .filter(|&i| !filled[i] && usable(i))
            .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
            .or(Some(home))
    }

    /// [`JffState::placement_output_index`], except that the monitor a window rule names comes
    /// first: `open-on-output "DP-1"` is the monitor with that name, `"pointer"` the one the
    /// pointer is on. A monitor that isn't connected (the rule is for a setup that isn't
    /// plugged in) is skipped with a warning, and the usual choice stands.
    pub fn placement_output_index_for(&self, rule: Option<&WindowRule>) -> Option<usize> {
        match rule.and_then(|rule| rule.output.as_ref()) {
            Some(RuleOutput::Pointer) => {
                let rects = self.output_rects();
                let pointer = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                if let Some(i) = layout::nearest((pointer.x, pointer.y), &rects) {
                    return Some(i);
                }
            }
            Some(RuleOutput::Named(name)) => {
                if let Some(i) = self.outputs.iter().position(|o| o.name() == *name) {
                    return Some(i);
                }
                tracing::warn!("window rule: output {name:?} is not connected");
            }
            None => {}
        }
        self.placement_output_index()
    }

    pub fn edge_drop_mode(&self, at: Point<f64, Logical>) -> Option<WindowMode> {
        self.edge_drop_mode_within(at, EDGE_MARGIN)
    }

    /// [`JffState::edge_drop_mode`] with an edge `margin` px wide.
    pub fn edge_drop_mode_within(
        &self,
        at: Point<f64, Logical>,
        margin: f64,
    ) -> Option<WindowMode> {
        let rects = self.output_rects();
        let i = layout::nearest((at.x, at.y), &rects)?;
        match geom::edge_at(rects[i], (at.x, at.y), margin) {
            Some(side @ (Side::Left | Side::Right)) => Some(WindowMode::Snapped(side)),
            Some(_) => Some(WindowMode::Maximized),
            // The bottom edge makes tabs, where containers are on.
            None if self.config.tiling_containers()
                && geom::at_bottom_edge(rects[i], (at.x, at.y), margin) =>
            {
                Some(WindowMode::Snapped(Side::Bottom))
            }
            None => None,
        }
    }

    /// Monitor a window of `size` at `pos` belongs to: the one under its center.
    pub fn rect_for_window(&self, pos: (i32, i32), size: (i32, i32)) -> Rect {
        // Called for every window on every event-loop iteration (`window_list`): no `Vec`.
        layout::nearest_rect(
            layout::center(pos, size),
            self.outputs.iter().map(output_rect),
        )
        .unwrap_or(NO_OUTPUT)
    }

    /// Start using a monitor: advertise it, lay it out with the others.
    pub fn add_output(&mut self, output: Output) {
        crate::zone!("add_output");
        let global = advertise_output(&self.display_handle, &output);
        let name = output.name();
        self.output_globals.insert(name.clone(), global);
        let slot = self.monitor_slot(&name);
        self.outputs.insert(slot, output);
        self.relayout_outputs();
        self.bring_windows_back(&name);
    }

    /// Stop using a monitor: windows move to the remaining ones, clients are told it's gone.
    pub fn remove_output(&mut self, output: &Output) {
        crate::zone!("remove_output");
        self.note_monitor_leaves(output);
        self.outputs.retain(|o| o != output);
        self.open_on.forget(&output.name());
        // Panels on a monitor that's gone have nowhere to be: tell them to quit (or move).
        for layer in smithay::desktop::layer_map_for_output(output).layers() {
            layer.layer_surface().send_close();
        }
        // The ones `layer-all hide` put aside on it as well.
        self.hidden_layers.retain(|hidden| {
            let stays = &hidden.output != output;
            if !stays {
                hidden.layer.layer_surface().send_close();
            }
            stays
        });
        if self.overview.as_ref().is_some_and(|ov| ov.shows(output)) {
            self.abort_overview();
        }
        if self.screenshot.as_ref().is_some_and(|ui| ui.shows(output)) {
            self.cancel_screenshot();
        }
        // Before the global goes: an app forgets the monitor with it and would be told that its
        // window left nothing, which some (kitty) crash on.
        output.leave_all();
        if let Some(global) = self.output_globals.remove(&output.name()) {
            self.display_handle.disable_global::<Self>(global.clone());
            let retirement = Retirement::new(Instant::now(), crate::state::connected_clients());
            self.retiring_globals.push((global, retirement));
        }
        // Every window, including ones on workspaces that aren't shown.
        for entry in self.desk.all_top_down() {
            entry.window.output_leave(output);
        }
        self.relayout_outputs();
        self.note_monitor_left();
    }

    /// Destroy globals of unplugged monitors that are done waiting, see [`Retirement`].
    pub fn reap_globals(&mut self) {
        if self.retiring_globals.is_empty() {
            return;
        }
        let now = Instant::now();
        let connected = crate::state::connected_clients();
        for (global, retirement) in std::mem::take(&mut self.retiring_globals) {
            if retirement.ready(now, &connected) {
                self.display_handle.remove_global::<Self>(global);
            } else {
                self.retiring_globals.push((global, retirement));
            }
        }
    }

    /// `output on|off|toggle MONITOR`: the `off` of the monitor's `output` block, changed until
    /// the config is reloaded, then the monitors lit again as it says. Returns whether `name` is
    /// lit now. `Err` is a sentence for the user.
    pub fn set_output_enabled(&mut self, op: OutputOp, name: &str) -> Result<bool, String> {
        if !self.backend.is_tty() {
            return Err("a monitor can only be switched on a display jff drives directly".into());
        }
        if !self.monitors().iter().any(|monitor| monitor.name == name) {
            return Err(format!("there is no monitor {name:?}"));
        }
        let lit = self.outputs.iter().any(|output| output.name() == name);
        let enable = match op {
            OutputOp::On => true,
            OutputOp::Off => false,
            OutputOp::Toggle => !lit,
        };
        // Never leave the user with every monitor dark, as with wlr-output-management.
        if !enable && lit && self.outputs.iter().all(|output| output.name() == name) {
            return Err(format!(
                "{name} is the only monitor that is lit, switching it off would leave no screen"
            ));
        }
        if enable != lit {
            self.config
                .update_output(name, |config| config.off = !enable);
            self.reconcile_outputs();
            self.queue_redraw_all();
        }
        let now_lit = self.outputs.iter().any(|output| output.name() == name);
        if now_lit != enable {
            return Err(format!(
                "{name} could not be switched {} (no free CRTC or no usable mode)",
                if enable { "on" } else { "off" },
            ));
        }
        Ok(now_lit)
    }

    /// Read (`None`) or set the scale of a lit monitor, as `output "NAME" { scale }` of the config
    /// at runtime: lasts until the config is reloaded. The monitor is not lit again, only drawn
    /// at the new scale (see `reconcile_device`). Gives the scale the monitor has afterwards.
    /// `Err` is a sentence for the user.
    pub fn set_output_scale(&mut self, name: &str, scale: Option<f64>) -> Result<f64, String> {
        if !self.backend.is_tty() {
            return Err(
                "a monitor's scale can only be set on a display jff drives directly".into(),
            );
        }
        if !self.outputs.iter().any(|output| output.name() == name) {
            return Err(format!("there is no lit monitor {name:?}"));
        }
        if let Some(scale) = scale {
            // checked first, so a refused scale leaves no entry behind in the config
            if !OutputConfig::default().set_scale(scale) {
                return Err(format!("{scale} is out of range, a scale is 0.25 to 10"));
            }
            let transient = self
                .outputs
                .iter()
                .find(|o| o.name() == name && self.transient_outputs.contains(o))
                .cloned();
            if let Some(output) = transient {
                // no connector behind it for `reconcile_outputs` to find
                output.change_current_state(None, None, Some(OutputScale::Fractional(scale)), None);
                self.relayout_outputs();
            } else {
                self.config.update_output(name, |config| {
                    config.set_scale(scale);
                });
                self.reconcile_outputs();
            }
            self.queue_redraw_all();
        }
        self.outputs
            .iter()
            .find(|output| output.name() == name)
            .map(|output| output.current_scale().fractional_scale())
            .ok_or_else(|| format!("monitor {name:?} went away"))
    }

    /// Apply a changed config to the monitors that are already connected.
    pub fn reconcile_outputs(&mut self) {
        if self.backend.is_tty() {
            self.scan_tty_outputs();
        }
        self.relayout_outputs();
    }

    /// Place every monitor in the shared space, then bring windows and the pointer along:
    /// maximized windows follow their monitor, anything left out of reach is moved back.
    pub fn relayout_outputs(&mut self) {
        crate::zone!("relayout_outputs");
        let fastest = self.outputs.iter().filter_map(|o| o.current_mode());
        if let Some(mhz) = fastest.map(|mode| mode.refresh).max().filter(|r| *r > 0) {
            crate::primitives::hwga::set_budget(Duration::from_secs_f64(1000.0 / f64::from(mhz)));
        }
        let sizes: Vec<(i32, i32)> = self.output_rects().iter().map(|r| (r.2, r.3)).collect();
        let fixed: Vec<Option<(i32, i32)>> = self
            .outputs
            .iter()
            .map(|o| self.config.output(&o.name()).and_then(|c| c.position))
            .collect();
        for (output, pos) in self.outputs.iter().zip(layout::arrange(&sizes, &fixed)) {
            let loc = output.current_location();
            if (loc.x, loc.y) != pos {
                output.change_current_state(None, None, None, Some(pos.into()));
            }
        }

        // Monitors may have changed size: lay panels out again before windows look at their room.
        self.arrange_layers();
        let pointer = self.follow_moved_monitors();

        let rects = self.output_rects();
        let usable: Vec<Rect> = rects.iter().map(|r| self.usable_rect(*r)).collect();
        let free: Vec<Rect> = rects.iter().map(|r| self.panel_free_rect(*r)).collect();
        let (inset, snap_gap) = (self.config.maximize_inset(), self.config.snap_gap());
        // Zones keep their place on their monitor, the windows below then only see what is left.
        self.zones_follow_outputs();
        // A frozen app is sent nothing (see `is_frozen`): its new size stays pending and goes
        // out when it thaws (`thaw_at`), in one piece instead of one configure per change.
        let frozen: Vec<_> = self
            .desk
            .all_top_down()
            .filter(|entry| self.is_window_frozen(&entry.window))
            .map(|entry| entry.window.clone())
            .collect();
        if !rects.is_empty() {
            for entry in self.desk.iter_mut() {
                let size = entry.window.geometry().size;
                let size = (size.w, size.h);
                if entry.mode != WindowMode::Floating {
                    let Some(i) = layout::nearest(layout::center(entry.pos, size), &rects) else {
                        continue;
                    };
                    let rect = match entry.mode {
                        WindowMode::Fullscreen => rects[i],
                        WindowMode::Snapped(side) => {
                            geom::snapped_rect(free[i], inset, snap_gap, side)
                        }
                        _ => usable[i],
                    };
                    entry.pos = (rect.0, rect.1);
                    // A fullscreen window with a `scale-resolution` keeps its render size.
                    let (configured_w, configured_h) = entry.configured_size(rect);
                    if let Some(toplevel) = entry.window.toplevel() {
                        toplevel.with_pending_state(|s| {
                            s.size = Some((configured_w, configured_h).into());
                        });
                        if !frozen.contains(&entry.window) {
                            toplevel.send_pending_configure();
                        }
                    }
                } else if !layout::reachable(entry.pos, size, &rects) {
                    let Some(i) = layout::nearest(layout::grab_point(entry.pos, size), &rects)
                    else {
                        continue;
                    };
                    entry.pos = layout::fit_into(entry.pos, size, rects[i]);
                }
            }
        }

        // A container fills its monitor, so it follows the monitor's new size.
        self.refit_containers();
        self.relayout_lock_surfaces();
        if let Some(at) = pointer {
            self.move_cursor(at);
        }
        self.clamp_pointer();
        self.reconcile_window_workspaces();
        self.refresh_window_outputs();
        // wlr-output-management clients (wlr-randr, kanshi) want to know about any change.
        self.output_management_changed();
    }

    /// Pull the pointer back onto a monitor if its previous one is gone or moved.
    fn clamp_pointer(&mut self) {
        let rects = self.output_rects();
        if rects.is_empty() {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let loc = pointer.current_location();
        let (x, y) = layout::clamp_to_rects((loc.x, loc.y), &rects);
        if (x, y) == (loc.x, loc.y) {
            return;
        }
        let pos: Point<f64, Logical> = (x, y).into();
        let under = self.pointer_focus_under(pos);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location: pos,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);
    }

    /// The window that covers the monitor at `rect` with a fullscreen window the windows behind
    /// it can't be seen through (see `fullscreen_covers`): the topmost one there. `None` when
    /// nothing covers the monitor.
    fn fullscreen_cover_id(&self, rect: Rect) -> Option<WindowId> {
        if !crate::protocol::layer_shell::fullscreen_covers(&self.desk, rect) {
            return None;
        }
        self.desk
            .top_down()
            .find(|entry| layout::intersects(entry.cover_rect(rect), rect))
            .map(|entry| entry.id)
    }

    /// Whether `entry` is hidden by a fullscreen window on every monitor it is on, `covers`
    /// being what [`Self::fullscreen_cover_id`] says for each of `outputs`.
    fn behind_a_cover(
        &self,
        entry: &crate::desk::Entry<smithay::desktop::Window>,
        outputs: &[(&Output, Rect)],
        covers: &[Option<WindowId>],
    ) -> bool {
        let size = entry.window.geometry().size;
        let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
        behind_cover(
            entry.id,
            outputs
                .iter()
                .zip(covers)
                .map(|((_, rect), cover)| (layout::intersects(area, *rect), *cover)),
        )
    }

    /// A hash of what [`Self::refresh_window_outputs`] decides from: every monitor's name, place
    /// and scale, and every window's surface, position, size and whether it is visible. Costs one
    /// pass over the windows and nothing is sent or locked, unlike the pass it guards.
    fn window_outputs_signature(
        &self,
        outputs: &[(&Output, Rect)],
        covers: &[Option<WindowId>],
    ) -> u64 {
        let mut hasher = FastHasher::default();
        outputs.len().hash(&mut hasher);
        for (output, rect) in outputs {
            output.name().hash(&mut hasher);
            rect.hash(&mut hasher);
            output
                .current_scale()
                .fractional_scale()
                .to_bits()
                .hash(&mut hasher);
            // A monitor that turns tells its windows the transform to draw in.
            (WireTransform::from(output.current_transform()) as u32).hash(&mut hasher);
        }
        for entry in self.desk.all_top_down() {
            // A window with no toplevel (X11) is told apart by its place alone.
            entry
                .window
                .toplevel()
                .map(|toplevel| toplevel.wl_surface().id())
                .hash(&mut hasher);
            let size = entry.window.geometry().size;
            entry.pos.hash(&mut hasher);
            (size.w, size.h).hash(&mut hasher);
            self.desk.is_visible(entry).hash(&mut hasher);
            // Hidden or covered, and not shown yet, decide `suspended`.
            entry.fitted.hash(&mut hasher);
            // A render size (or none) changes the scale the window is told.
            entry
                .view
                .map(|view| (view.render, view.factor))
                .hash(&mut hasher);
            (entry.mode == WindowMode::Fullscreen).hash(&mut hasher);
            self.behind_a_cover(entry, outputs, covers)
                .hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Ask `refresh_window_outputs` for a full pass if the commit of `surface` (in the tree of
    /// `root`) may have changed what it tells: the surface commits for the first time, or its
    /// tree has gained or lost a surface since its last commit. A commit that only brings a new
    /// buffer, as every frame of a video does, asks for nothing: a window that moved or
    /// resized is seen by the signature.
    pub fn note_commit_for_outputs(&self, surface: &WlSurface, root: &WlSurface) {
        let mut surfaces = 0usize;
        smithay::wayland::compositor::with_surface_tree_downward(
            root,
            (),
            |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
            |_, _, _| surfaces += 1,
            |_, _, _| true,
        );
        let changed = with_states(surface, |states| {
            let seen = states.data_map.get_or_insert_threadsafe(TreeSeen::default);
            let mut seen = seen.0.lock().unwrap_or_else(|e| e.into_inner());
            let changed = *seen != Some(surfaces);
            *seen = Some(surfaces);
            changed
        });
        if changed {
            self.window_outputs_dirty.store(true, Ordering::Relaxed);
        }
    }

    /// Tell every window which monitors it's on (clients use it for scale, and to pause
    /// animations on windows nobody can see). A window on a hidden workspace is on no monitor.
    /// A window nobody can see (on a workspace that is not shown, put away or minimized, or
    /// behind a fullscreen window that covers its monitor) is also told it is suspended
    /// (`xdg_toplevel` state `suspended`), and is told it is not any more when it shows again.
    ///
    /// Runs every frame of every monitor, so it does nothing unless something it reads has
    /// changed: a commit that may have changed the surfaces (see `note_commit_for_outputs`), or
    /// the signature of the monitors and the windows' places differs from the last pass.
    pub fn refresh_window_outputs(&self) {
        crate::zone!("refresh_window_outputs");
        let outputs: Vec<(&Output, Rect)> =
            self.outputs.iter().map(|o| (o, output_rect(o))).collect();
        let dirty = self.window_outputs_dirty.swap(false, Ordering::Relaxed);
        let covers: Vec<Option<WindowId>> = outputs
            .iter()
            .map(|(_, rect)| self.fullscreen_cover_id(*rect))
            .collect();
        let signature = self.window_outputs_signature(&outputs, &covers);
        if !dirty && self.window_outputs_sig.load(Ordering::Relaxed) == signature {
            return;
        }
        self.window_outputs_sig.store(signature, Ordering::Relaxed);
        let overlap = Rectangle::<i32, Logical>::from_size(Size::from((i32::MAX, i32::MAX)));
        for entry in self.desk.all_top_down() {
            // A frozen app is sent nothing (see `is_frozen`). `thaw_at` marks this pass dirty,
            // so the app is told where it is once it runs again.
            if self.is_window_frozen(&entry.window) {
                continue;
            }
            let size = entry.window.geometry().size;
            let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
            let visible = self.desk.is_visible(entry);
            let scaled = entry.view.is_some() && entry.mode == WindowMode::Fullscreen;
            if let Some(toplevel) = entry.window.toplevel() {
                let behind = self.behind_a_cover(entry, &outputs, &covers);
                set_suspended(toplevel, suspended(visible, entry.fitted, behind));
            }
            for (output, rect) in &outputs {
                if visible && layout::intersects(area, *rect) {
                    entry.window.output_enter(output, overlap);
                    // wp_fractional_scale_v1: the window learns this monitor's scale.
                    // A window drawn at a render size gets a scale of 1: its buffer is the
                    // render size in pixels, whatever the monitor's scale is.
                    let scale = if scaled {
                        1.0
                    } else {
                        output.current_scale().fractional_scale()
                    };
                    entry.window.with_surfaces(|_, states| {
                        with_fractional_scale(states, |fractional| {
                            fractional.set_preferred_scale(scale)
                        });
                    });
                } else {
                    entry.window.output_leave(output);
                }
            }
            // wl_surface.preferred_buffer_scale and preferred_buffer_transform, for every
            // surface of the window (subsurfaces, popups): clients without wp_fractional_scale
            // use the whole number, and a client that draws in the transform of a turned monitor
            // can go to the plane as it is.
            let home = outputs.iter().position(|(o, _)| o.name() == entry.output);
            let followed = follow_monitor(
                outputs.iter().map(|(output, rect)| {
                    (
                        visible && layout::intersects(area, *rect),
                        output.current_scale().fractional_scale(),
                    )
                }),
                home,
            );
            if let Some((output, _)) = followed.and_then(|i| outputs.get(i)) {
                let scale = if scaled {
                    1
                } else {
                    output.current_scale().integer_scale()
                };
                let transform = output.current_transform();
                entry.window.with_surfaces(|surface, states| {
                    send_preferred(surface, states, scale, transform);
                });
            }
        }
        // Panels and wallpapers learn the scale of their monitor as well.
        for output in &self.outputs {
            let scale = output.current_scale().fractional_scale();
            let whole = output.current_scale().integer_scale();
            let transform = output.current_transform();
            for layer in layer_map_for_output(output).layers() {
                layer.with_surfaces(|surface, states| {
                    with_fractional_scale(states, |fractional| {
                        fractional.set_preferred_scale(scale)
                    });
                    send_preferred(surface, states, whole, transform);
                });
            }
        }
    }
}

/// Where the cursor surface of a client is: what it was told last.
#[derive(Default)]
pub struct CursorOutput(Option<(WlSurface, Output, f64)>);

impl JffState {
    /// Tell the client that draws the cursor which monitor it is on and at what scale. GTK 3
    /// draws its cursor at a scale of 1 when it never hears of one.
    pub fn refresh_cursor_output(&mut self) {
        let surface = self.cursor.client_surface().cloned();
        if surface.is_none() && self.cursor_output.0.is_none() {
            return;
        }
        let now = surface.and_then(|surface| {
            let output = self.output_at_pointer()?;
            let scale = output.current_scale().fractional_scale();
            Some((surface, output, scale))
        });
        if now == self.cursor_output.0 {
            return;
        }
        let before = std::mem::replace(&mut self.cursor_output.0, now);
        let now = self.cursor_output.0.as_ref();
        if let Some((surface, output, _)) = &before {
            let same = now.is_some_and(|(s, o, _)| s == surface && o == output);
            if !same && surface.alive() {
                output.leave(surface);
            }
        }
        let Some((surface, output, scale)) = now else {
            return;
        };
        output.enter(surface);
        with_states(surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(*scale));
            let whole = output.current_scale().integer_scale();
            send_preferred(surface, states, whole, output.current_transform());
        });
    }
}

/// Set or clear the `suspended` state of a toplevel, and send the change at once when the
/// initial configure has gone out (before it, the state goes along with it).
fn set_suspended(toplevel: &smithay::wayland::shell::xdg::ToplevelSurface, suspended: bool) {
    let changed = toplevel.with_pending_state(|state| {
        let was = state.states.contains(xdg_toplevel::State::Suspended);
        if suspended {
            state.states.set(xdg_toplevel::State::Suspended);
        } else {
            state.states.unset(xdg_toplevel::State::Suspended);
        }
        was != suspended
    });
    if changed && toplevel.is_initial_configure_sent() {
        let _ = toplevel.send_pending_configure();
    }
}

/// A small non-cryptographic hasher (FxHash). The signatures below only tell whether something
/// changed since the last pass, so SipHash's protection against crafted input buys nothing,
/// and they are computed on every frame.
#[derive(Default)]
struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.write_u64(u64::from_le_bytes(<[u8; 8]>::try_from(chunk).unwrap()));
        }
        for &byte in chunks.remainder() {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }
    fn write_u16(&mut self, n: u16) {
        self.write_u64(u64::from(n));
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// Whether a commit may ask for frames on the monitors that show its window only, instead of on
/// all of them. On unless `JFF_NARROW_REDRAW=0` is set: see `JffState::queue_redraw_for_commit`.
/// A video on one monitor would otherwise redraw every other monitor for each of its frames,
/// and those frames come out empty.
fn narrow_redraws() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !matches!(std::env::var("JFF_NARROW_REDRAW").as_deref(), Ok("0")))
}

/// What the requests of one batch of client requests (one pass of the display source in
/// `app/run.rs`) did to the frames that are needed, see `JffState::begin_client_batch`.
#[derive(Default)]
pub struct CommitBatch {
    /// Window commits that asked for a frame on their monitors only.
    narrow_commits: u32,
    /// Something needs a frame on every monitor.
    needs_all: bool,
    /// `scene_signature` when the batch began.
    scene: u64,
}

/// Whether a cursor that went from `from` to `to`, both counted from the corner of a monitor of
/// `scale`, is drawn where it was and over the same things.
pub fn same_pixel(from: (f64, f64), to: (f64, f64), scale: f64) -> bool {
    // The cursor is put on the nearest pixel, what is under it goes by the pixel it is in.
    let drawn = |at: (f64, f64)| ((at.0 * scale).round(), (at.1 * scale).round());
    let over = |at: (f64, f64)| (at.0.floor(), at.1.floor());
    // With a fractional scale the pixel depends on the picture of the cursor too.
    from == to || (scale.fract() == 0.0 && drawn(from) == drawn(to) && over(from) == over(to))
}

/// How long a change that nothing noticed can stay off the screen, see
/// `JffState::redraw_to_be_safe`.
const SAFETY_REDRAW_AFTER: Duration = Duration::from_millis(50);

/// The longest frame of a game (40 fps) that the cursor waits for, see [`GamePace`].
const GAME_FRAME: Duration = Duration::from_millis(25);

/// The frame that follows requests that seem to change nothing.
#[derive(Default)]
pub struct SafetyRedraw {
    /// The timer runs.
    armed: bool,
    /// No frame was asked for on every monitor since.
    pub wanted: bool,
    /// When it was last asked for.
    asked: Option<Instant>,
}

/// The last two commits of the fullscreen window of a monitor.
#[derive(Clone, Copy, Debug, Default)]
pub struct GamePace {
    last: Option<Instant>,
    gap: Option<Duration>,
}

impl GamePace {
    pub fn commit(&mut self, now: Instant) {
        self.gap = self.last.map(|last| now.saturating_duration_since(last));
        self.last = Some(now);
    }

    /// Whether the window's next frame comes soon enough to bring the cursor along. A frame
    /// only for the cursor would hold up the game's. With VRR or tearing the game sets the
    /// pace, else it has to draw at half the refresh rate at least.
    pub fn brings_cursor(&self, refresh: Duration, game_sets_pace: bool, now: Instant) -> bool {
        let mut limit = refresh * 2;
        if game_sets_pace {
            limit = limit.max(GAME_FRAME);
        }
        match (self.last, self.gap) {
            (Some(last), Some(gap)) => gap <= limit && now.saturating_duration_since(last) <= limit,
            _ => false,
        }
    }
}

/// Whether a cursor that takes `cursor` around the pointer shows on the monitor `rect` with the
/// pointer at `at`.
pub fn cursor_touches(
    cursor: Rectangle<i32, Logical>,
    at: Point<f64, Logical>,
    rect: Rect,
) -> bool {
    let at = at.to_i32_floor::<i32>();
    // a pixel more on each side, for the rounding of the scale
    let area = (
        at.x + cursor.loc.x - 1,
        at.y + cursor.loc.y - 1,
        cursor.size.w + 3,
        cursor.size.h + 3,
    );
    layout::intersects(area, rect)
}

/// What a monitor needs when the timer of [`SafetyRedraw`] ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafetyNeed {
    /// It drew a frame since, and a frame is always the whole scene.
    Nothing,
    /// It keeps drawing. A frame of ours would take the place of a game's next one.
    Wait,
    Frame,
}

/// See [`SafetyNeed`]. `drawn` is when the monitor drew its last frame.
pub fn safety_need(asked: Instant, drawn: Option<Instant>, now: Instant) -> SafetyNeed {
    match drawn {
        Some(drawn) if drawn >= asked => SafetyNeed::Nothing,
        Some(drawn) if now.saturating_duration_since(drawn) < SAFETY_REDRAW_AFTER => {
            SafetyNeed::Wait
        }
        _ => SafetyNeed::Frame,
    }
}

impl JffState {
    /// A batch of client requests begins. Remembers how the scene looks, so that its end can
    /// tell whether the requests changed anything besides the buffers of windows.
    pub fn begin_client_batch(&mut self) {
        if !narrow_redraws() {
            return;
        }
        self.commit_batch = CommitBatch {
            narrow_commits: 0,
            needs_all: false,
            scene: self.scene_signature(),
        };
    }

    /// A request that needs a frame on every monitor and that `scene_signature` cannot see
    /// (a cursor image, input from a client, a capture, a gamma table, a monitor switched on or
    /// off).
    pub fn redraw_all_after_batch(&mut self) {
        self.commit_batch.needs_all = true;
    }

    /// A batch of client requests ended: ask for the frames it needs.
    pub fn redraw_after_batch(&mut self) {
        let batch = &self.commit_batch;
        if !narrow_redraws()
            || batch.needs_all
            || self.overlay_holds_the_scene()
            || batch.scene != self.scene_signature()
        {
            crate::zone!("why: clients, all monitors");
            self.queue_redraw_all();
        } else if batch.narrow_commits == 0 {
            self.redraw_to_be_safe();
        }
        // Else all it did was commits of buffers, and `queue_redraw_for_commit` asked for frames
        // on the monitors that show them.
    }

    /// The mouse moved from `from`, with the focus on `focused`. A fast one does so a thousand
    /// times a second, and all that changes most of the time is the cursor.
    pub fn redraw_after_motion(&mut self, from: Point<f64, Logical>, focused: Option<&Window>) {
        let pointer = self.pointer();
        // A button held on a window only sends it the motion. Other grabs move things on screen.
        let grabbed = pointer
            .with_grab(|_, grab| !(grab.is::<ClickGrab<Self>>() || grab.is::<ScaledClickGrab>()))
            .unwrap_or(false);
        if narrow_redraws()
            && grabbed
            && !self.overlay_holds_the_scene()
            && self.focused_window.as_ref() == focused
        {
            let all = self.outputs.clone();
            self.redraw_for_cursor(all);
            return;
        }
        if !narrow_redraws()
            || grabbed
            || self.overlay_holds_the_scene()
            || self.focused_window.as_ref() != focused
        {
            crate::zone!("why: motion, all monitors");
            self.queue_redraw_all();
            return;
        }
        let to = pointer.current_location();
        let millis = self.start_time.elapsed().as_millis() as u32;
        // `None` in a game that hides the cursor and draws its own.
        let cursor = self.cursor.render_cursor().area(millis);
        if let Some(cursor) = cursor.filter(|_| to != from) {
            let near = |at: Point<f64, Logical>, output: &Output| {
                cursor_touches(cursor, at, output_rect(output))
            };
            let zoomed = self.zoomed();
            let moved = |output: &Output| {
                let rect = output_rect(output);
                let place =
                    |at: Point<f64, Logical>| (at.x - f64::from(rect.0), at.y - f64::from(rect.1));
                let scale = output.current_scale().fractional_scale();
                zoomed || !same_pixel(place(from), place(to), scale)
            };
            let shown: Vec<Output> = self
                .outputs
                .iter()
                .filter(|output| (near(from, output) || near(to, output)) && moved(output))
                .cloned()
                .collect();
            if !shown.is_empty() {
                self.redraw_for_cursor(shown);
                return;
            }
        }
        self.redraw_to_be_safe();
    }

    /// Ask for a frame on `outputs`, but not where a game's next one shows the cursor as well.
    /// Should that one not come, the safety redraw does.
    fn redraw_for_cursor(&mut self, mut outputs: Vec<Output>) {
        outputs.retain(|output| !self.game_brings_cursor(output));
        if !outputs.is_empty() {
            crate::zone!("why: cursor moved");
            self.queue_redraw_on(&outputs);
        }
        self.redraw_to_be_safe();
    }

    /// Nothing that is known to be drawn changed (an answer to a ping, a destroyed buffer).
    /// A frame comes a little later all the same, for what `scene_signature` may not see, unless
    /// every monitor is asked for one before. A monitor that draws anyway is left alone.
    fn redraw_to_be_safe(&mut self) {
        self.safety_redraw.wanted = true;
        self.safety_redraw.asked = Some(Instant::now());
        if self.safety_redraw.armed {
            return;
        }
        let armed = self.loop_handle.insert_source(
            Timer::from_duration(SAFETY_REDRAW_AFTER),
            |_, _, state: &mut JffState| {
                if state.safety_redraw.wanted && state.safety_redraw_waits() {
                    return TimeoutAction::ToDuration(SAFETY_REDRAW_AFTER);
                }
                state.safety_redraw.armed = false;
                state.safety_redraw.wanted = false;
                TimeoutAction::Drop
            },
        );
        self.safety_redraw.armed = armed.is_ok();
        if armed.is_err() {
            self.queue_redraw_all();
        }
    }

    /// Ask for the frames of [`Self::redraw_to_be_safe`]. Returns whether a monitor has to be
    /// looked at again later.
    fn safety_redraw_waits(&mut self) -> bool {
        let Some(asked) = self.safety_redraw.asked else {
            return false;
        };
        let now = Instant::now();
        let mut waits = false;
        let mut stale = Vec::new();
        for output in &self.outputs {
            match safety_need(asked, self.drawn_at(output), now) {
                SafetyNeed::Nothing => {}
                SafetyNeed::Wait => waits = true,
                SafetyNeed::Frame => stale.push(output.clone()),
            }
        }
        if !stale.is_empty() {
            crate::zone!("why: to be safe");
            self.queue_redraw_on(&stale);
        }
        waits
    }

    /// `root`, the toplevel at the root of a surface tree that just committed, has new content.
    /// Frames are asked for on the monitors that show the window, when that is certain, and on
    /// all of them otherwise (a surface that is not a window, a window that is hidden or has not
    /// had its first commit, a tree that changed).
    pub fn queue_redraw_for_commit(&mut self, root: &WlSurface) {
        if narrow_redraws() {
            if let Some(shown) = self.monitors_showing(root) {
                crate::zone!("why: commit");
                self.commit_batch.narrow_commits += 1;
                self.note_game_commit(root, &shown);
                self.queue_redraw_on(&shown);
                return;
            }
            self.commit_batch.needs_all = true;
        }
        self.queue_redraw_all();
    }

    /// The monitors that draw the window or panel whose surface is `root`, by the same test the
    /// frame uses to take a window in. `None` when it is not certain.
    fn monitors_showing(&self, root: &WlSurface) -> Option<Vec<Output>> {
        // The commit that maps something, or changes the tree, may change the monitors a window
        // is on.
        if self.window_outputs_dirty.load(Ordering::Relaxed) {
            return None;
        }
        // A panel is drawn on its own monitor only.
        let of_panel = self.layer_outputs().find(|output| {
            layer_map_for_output(output)
                .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                .is_some()
        });
        if let Some(output) = of_panel {
            return Some(vec![output.clone()]);
        }
        let entry = self
            .desk
            .find_by(|w| w.toplevel().is_some_and(|t| t.wl_surface() == root))?;
        if !self.desk.is_visible(entry) || !entry.window.toplevel()?.is_initial_configure_sent() {
            return None;
        }
        let geo = entry.window.geometry();
        let drawn = crate::feature::containers::drawn_pos(&self.desk, entry);
        let origin: Point<i32, Logical> = Point::from(drawn) - geo.loc;
        let bbox = entry.window.bbox();
        let area = (
            origin.x + bbox.loc.x,
            origin.y + bbox.loc.y,
            bbox.size.w,
            bbox.size.h,
        );
        let shown: Vec<Output> = self
            .outputs
            .iter()
            .filter(|output| layout::intersects(area, output_rect(output)))
            .cloned()
            .collect();
        (!shown.is_empty()).then_some(shown)
    }

    /// Things drawn by jff itself that follow the clients' requests in ways `scene_signature`
    /// does not see.
    fn overlay_holds_the_scene(&self) -> bool {
        self.overview.is_some()
            || self.screenshot.is_some()
            || self.session_locked()
            || self.dnd_icon.is_some()
            || self.dragging_window.is_some()
    }

    /// What, besides the buffers of windows, decides what is drawn: the monitors, the panels,
    /// where each window is and what room it takes with its popups, which one has the focus.
    /// A batch of requests that leaves it as it was has only changed buffers.
    fn scene_signature(&self) -> u64 {
        let mut hasher = FastHasher::default();
        self.outputs.len().hash(&mut hasher);
        for output in &self.outputs {
            output.name().hash(&mut hasher);
            output_rect(output).hash(&mut hasher);
            layer_map_for_output(output)
                .layers()
                .count()
                .hash(&mut hasher);
        }
        for entry in self.desk.all_top_down() {
            let toplevel = entry.window.toplevel();
            toplevel.map(|t| t.wl_surface().id()).hash(&mut hasher);
            entry.pos.hash(&mut hasher);
            crate::feature::containers::drawn_pos(&self.desk, entry).hash(&mut hasher);
            let geo = entry.window.geometry();
            (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h).hash(&mut hasher);
            let bbox = entry.window.bbox_with_popups();
            (bbox.loc.x, bbox.loc.y, bbox.size.w, bbox.size.h).hash(&mut hasher);
            self.desk.is_visible(entry).hash(&mut hasher);
            // The titles of the tabs of a container are drawn by jff.
            if let (Some(_), Some(toplevel)) = (entry.container, toplevel) {
                crate::feature::osd::hash_toplevel_names(toplevel.wl_surface(), &mut hasher);
            }
        }
        self.focused_window
            .as_ref()
            .and_then(|w| w.toplevel())
            .map(|t| t.wl_surface().id())
            .hash(&mut hasher);
        hasher.finish()
    }
}

/// How many surfaces the tree of a surface's root had when the surface last committed
/// (`None` before its first commit), see `note_commit_for_outputs`.
#[derive(Default)]
struct TreeSeen(Mutex<Option<usize>>);

/// What a surface was last told with `wl_surface.preferred_buffer_scale` and
/// `preferred_buffer_transform`.
#[derive(Default)]
struct LastPreferred(Mutex<Option<(i32, u32)>>);

/// Tell `surface` the whole-number scale and the transform it should draw in, when that is not
/// what it was told last. `refresh_window_outputs` runs for every commit, and the events would
/// otherwise go out each time.
fn send_preferred(
    surface: &WlSurface,
    data: &SurfaceData,
    scale: i32,
    transform: smithay::utils::Transform,
) {
    let now = (scale, WireTransform::from(transform) as u32);
    let last = data
        .data_map
        .get_or_insert_threadsafe(LastPreferred::default);
    let Ok(mut last) = last.0.lock() else {
        return;
    };
    if *last == Some(now) {
        return;
    }
    *last = Some(now);
    send_surface_state(surface, data, scale, transform);
}
