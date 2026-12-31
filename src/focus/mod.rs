//! Keyboard focus.
//!
//! Who has the keyboard is derived, not pushed around by whoever acts last. The inputs are
//! plain state: the window the user picked (`focused_window`), the panel they clicked
//! (`layer_on_demand_focus`), launchers that asked for every key (exclusive layer surfaces), and
//! whether the overview is open. `JffState::update_keyboard_focus` turns that into one answer
//! and hands it to the seat, only when the answer changed.
//!
//! Runs once per event-loop iteration (see `main.rs`) and right after the discrete actions that
//! change the inputs (a click, a new window, a workspace switch). So a window that went away, a
//! launcher that closed, or an overview that finished can never leave the keyboard pointing at
//! nobody or at a dead surface: the next pass puts it where it belongs.
//!
//! The same pass keeps the `Activated` state of toplevels in step with the focus, and ends a
//! menu grab when the window that owns the menu stops having the keyboard.

use smithay::backend::input::{InputTime, KeyState};
use smithay::desktop::{
    layer_map_for_output, PopupGrab, PopupKind, PopupManager, PopupUngrabStrategy, Window,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{IsAlive, Logical, Point, Serial, SERIAL_COUNTER};
use smithay::wayland::pointer_constraints::{with_pointer_constraint, PointerConstraint};
use smithay::wayland::shell::wlr_layer::KeyboardInteractivity;

use crate::desk::WindowMode;
use crate::protocol::layer_shell::{is_mapped, Under};
use crate::state::JffState;

/// Who the seat's keyboard belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyboardFocus {
    /// Nothing that takes keys is open.
    Nobody,
    /// Overview is open: it reads the keys itself, no client gets any.
    Overview,
    /// Area screenshot selection is open: it reads the keys itself, no client gets any.
    Screenshot,
    /// A window (its toplevel surface), including while one of its menus has a grab.
    Window(WlSurface),
    /// A panel or launcher (its layer surface).
    Layer(WlSurface),
}

impl KeyboardFocus {
    /// The surface that gets the keys, if any.
    pub fn surface(&self) -> Option<&WlSurface> {
        match self {
            KeyboardFocus::Window(surface) | KeyboardFocus::Layer(surface) => Some(surface),
            KeyboardFocus::Nobody | KeyboardFocus::Overview | KeyboardFocus::Screenshot => None,
        }
    }

    fn into_surface(self) -> Option<WlSurface> {
        match self {
            KeyboardFocus::Window(surface) | KeyboardFocus::Layer(surface) => Some(surface),
            KeyboardFocus::Nobody | KeyboardFocus::Overview | KeyboardFocus::Screenshot => None,
        }
    }
}

/// A menu (`xdg_popup.grab`) of a window that takes keyboard and pointer right now.
pub struct PopupGrabState {
    /// Toplevel at the root of the menu.
    pub root: WlSurface,
    pub grab: PopupGrab<JffState>,
    /// Serial the seat grabs were taken with, so we can recognise them.
    pub serial: Serial,
    /// Root is a window, so the grab is tied to that window keeping the keyboard. (Panel menus
    /// are left to the popup grab itself, a panel often can't take the keyboard at all.)
    pub window_root: bool,
}

/// Whether a seat grab (pointer or keyboard) is somebody else's, so a menu's grab request must
/// be refused: it is grabbed, and neither the request's serial, nor the menu's parent grab, nor
/// the overview's own grab (which a menu opened from a panel in the overview replaces) holds it.
pub fn seat_grab_is_foreign(
    grabbed: bool,
    held_by_serial: bool,
    held_by_parent_grab: bool,
    held_by_overview: bool,
) -> bool {
    grabbed && !(held_by_serial || held_by_parent_grab || held_by_overview)
}

/// Whether a menu's grab has to end because of where the keyboard is now (see
/// `update_keyboard_focus`). `elsewhere` is the keyboard being on another surface than the
/// menu's root, `focus_changed` that it moved there in this pass. `panel_takes_keys` is only
/// asked for a panel's menu that has the keyboard elsewhere.
pub fn popup_grab_outlived(
    window_root: bool,
    elsewhere: bool,
    focus: &KeyboardFocus,
    focus_changed: bool,
    panel_takes_keys: impl FnOnce() -> bool,
) -> bool {
    if window_root {
        return elsewhere;
    }
    // Only when the keyboard just went to the overview or the selection: a menu opened while
    // either was already there is theirs to close (`end_overview`), not this pass's. They have
    // no surface, so "elsewhere" is always true there and says nothing about the menu.
    let modal = matches!(focus, KeyboardFocus::Overview | KeyboardFocus::Screenshot);
    (focus_changed && modal) || (elsewhere && !modal && panel_takes_keys())
}

/// The surface a window or a panel is made of, `surface` being it or a part of it.
pub(crate) fn surface_root(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
        root = parent;
    }
    root
}

impl JffState {
    /// Raise a window and make it the one the user is working in. The keyboard follows, unless a
    /// launcher that asked for every key, or the overview, has it.
    pub fn focus_window(&mut self, window: &Window) {
        let target = window.clone();
        self.desk.raise_where(|w| *w == target);
        self.focused_window = Some(window.clone());
        // Clicking a window takes the keyboard back from a panel that had it.
        self.layer_on_demand_focus = None;
        self.update_keyboard_focus();
    }

    /// Whether a window that just opened must not take the keyboard (`focus-new-windows` off):
    /// a locked session, the screenshot selection, a panel or launcher that has the keyboard, or
    /// a window on the monitor in use (`anchor`, taken before the new window was added) is where
    /// the user is working. With the overview open and no window to return to, the new window is
    /// the first one and takes over as usual.
    pub fn keeps_focus_from_new_window(&self, anchor: Option<&Window>) -> bool {
        self.session_locked()
            || self.screenshot.is_some()
            || self.layer_on_demand_focus.is_some()
            || self.exclusive_layer_surface().is_some()
            || anchor.is_some()
    }

    /// `focus-urgent`: go to the window that asked for attention last (see
    /// [`JffState::newest_urgent`]), on whatever workspace it is on, and give it the keyboard.
    /// A minimized window comes back, with the overview open it closes in favour of the window.
    /// The window stops being urgent, so the next call goes to the one that asked before it.
    /// Returns the window, or `None`, having changed nothing, when none is urgent.
    pub fn focus_urgent(&mut self) -> Option<Window> {
        let window = self.newest_urgent()?;
        let hidden = self
            .desk
            .find_by(|w| *w == window)
            .is_some_and(|entry| entry.hidden.is_some());
        if self.overview_active() {
            self.show_workspace_of(&window);
            self.end_overview(Some(window.clone()));
        } else if hidden {
            self.unminimize_window(&window);
        } else {
            self.show_workspace_of(&window);
            self.focus_window(&window);
        }
        self.set_urgent(&window, false);
        Some(window)
    }

    /// A window that just showed (`join_container_on_map`) takes the keyboard, like a new window
    /// does. With `focus-new-windows` off it does not, unless it has the keyboard already (it
    /// opened with nothing to take it from, see `keeps_focus_from_new_window`).
    pub(crate) fn focus_mapped_window(&mut self, window: &Window) {
        if (self.config.focus_new_windows() && !self.is_player_window(window))
            || self.focused_window.as_ref() == Some(window)
        {
            self.focus_window(window);
        }
    }

    /// Keep a window above the others (`on`) or let it stack like any other again, true when that changed anything.
    pub fn set_always_on_top(&mut self, window: &Window, on: bool) -> bool {
        let changed = self.desk.set_above_where(|w| w == window, on);
        if changed {
            tracing::info!("always on top {on} for a window");
        }
        changed
    }

    /// Show a window on every workspace of its monitor (`on`) or on the one it is on only, true when that changed anything.
    pub fn set_sticky(&mut self, window: &Window, on: bool) -> bool {
        let changed = self.desk.set_sticky_where(|w| w == window, on);
        if changed {
            tracing::info!("sticky {on} for a window");
        }
        changed
    }

    /// Hand the keyboard to the topmost window of the shown workspace, or to nobody when there
    /// is none.
    pub fn refocus_topmost(&mut self) {
        self.focused_window = None;
        self.layer_on_demand_focus = None;
        self.update_keyboard_focus();
    }

    /// A panel was clicked: give it the keyboard if it takes keys.
    pub fn focus_layer_on_demand(&mut self, surface: &WlSurface) {
        self.layer_on_demand_focus = Some(surface.clone());
        self.update_keyboard_focus();
    }

    /// `hide-after-idle` may hide the cursor only while the window that has the keyboard is
    /// fullscreen and jff has no use for the cursor itself. Derived like the focus, every pass,
    /// with the setting off it costs one check. The cursor comes back the moment this turns
    /// false (and hides at once when it turns true after the pointer already rested long enough).
    fn update_cursor_gate(&mut self, focus: &KeyboardFocus) {
        if !self.cursor.fullscreen_hide_enabled() {
            self.cursor.set_fullscreen_gate(false);
            return;
        }
        let gate = self.cursor_may_hide_fullscreen(focus);
        let was_hidden = self.cursor.is_hidden();
        if !self.cursor.set_fullscreen_gate(gate) {
            return;
        }
        if gate {
            // The pointer may have rested long enough before the window went fullscreen, with
            // no timer running to say so (nothing moved since the start, or since a reload).
            if self.cursor.idle_remaining().is_some() {
                self.arm_cursor_idle_timer();
            }
        }
        if self.cursor.is_hidden() != was_hidden {
            self.queue_redraw_all();
        }
    }

    fn cursor_may_hide_fullscreen(&self, focus: &KeyboardFocus) -> bool {
        let KeyboardFocus::Window(_) = focus else {
            return false;
        };
        let Some(window) = &self.focused_window else {
            return false;
        };
        if self.desk.mode_of(|w| w == window) != WindowMode::Fullscreen {
            return false;
        }
        // Everything jff itself draws or drags with the pointer needs the cursor. The move,
        // resize, tile and overview drags and the screenshot selection are all pointer grabs,
        // a client's popup or drag-and-drop grab shows the cursor too, which is what a menu
        // over a video wants.
        if self.overview_active()
            || self.session_locked()
            || self.screenshot.is_some()
            || self.resize.is_some()
            || self.dragging_window.is_some()
            || self.tile_carry.is_some()
        {
            return false;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        if pointer.is_grabbed() {
            return false;
        }
        // A client that locked or confined the pointer and drew its own cursor wants it seen.
        if self.cursor.client_surface().is_some() {
            if let Some(surface) = pointer.current_focus() {
                let constrained = with_pointer_constraint(&surface, &pointer, |constraint| {
                    constraint.is_some_and(|c| c.is_active())
                });
                if constrained {
                    return false;
                }
            }
        }
        true
    }

    /// Work out who should have the keyboard and make it so. Cheap when nothing changed.
    pub fn update_keyboard_focus(&mut self) {
        crate::zone!("update_keyboard_focus");
        self.refresh_popup_grab();
        if self.popup_grab.is_none() {
            // a menu raised in the overview took its pointer grab, and has let go of it
            self.restore_overview_grab();
        }
        self.keep_released_layer_focus();
        self.forget_stale_on_demand_focus();

        let layout = self.layout_focus();
        self.focused_window.clone_from(&layout);
        // The window in a container that has the focus is the one `container-next` goes on from.
        if let Some(window) = &layout {
            self.desk.set_container_focus(|w| w == window);
        }

        let focus = self.compute_keyboard_focus(layout.as_ref());
        // While the overview owns the keyboard, no window is "active": a window must not claim
        // activation without the keyboard.
        let shown_active = if matches!(focus, KeyboardFocus::Overview) || self.session_locked() {
            None
        } else {
            layout.as_ref()
        };
        self.refresh_window_states(shown_active);
        self.update_cursor_gate(&focus);
        self.warp_mouse_to_focus(shown_active.cloned());

        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };

        // Decided once, before `keyboard_focus` is overwritten below. This pass runs on every
        // event-loop iteration, so anything that is not guarded by this flag is repeated
        // hundreds of times a second.
        let focus_changed = self.keyboard_focus != focus;
        if focus_changed {
            tracing::debug!("keyboard focus: {:?} -> {:?}", self.keyboard_focus, focus);
            self.key_repeat_stop();
        }

        // A menu belongs to its window: when the window loses the keyboard, the menu closes and
        // lets go of the seat, or it would keep input nobody can see.
        //
        // A panel's menu only closes when the keyboard goes somewhere it can't follow: to the
        // overview (which reads every key itself), or, for a panel that takes keys, to another
        // surface than the panel. A panel that refuses the keyboard never has it, so a focus
        // change says nothing about its menu. That one ends with an outside click. A menu raised
        // from a panel while the overview is already open is fine: the keyboard did not move.
        let grab_outlived = self.popup_grab.as_ref().is_some_and(|grab| {
            popup_grab_outlived(
                grab.window_root,
                Some(&grab.root) != focus.surface(),
                &focus,
                focus_changed,
                || self.layer_takes_keys(&grab.root),
            )
        });
        if grab_outlived {
            self.end_popup_grab();
        }

        let to_client = focus.surface().is_some();
        // A client that is left while a key is down never sees that key come up: the overview
        // and the screenshot selection keep every release from reaching anyone, and the key
        // that opened them is often still down (`jff msg toggle-overview` typed in a terminal:
        // the terminal got the Enter press, so it repeats Enter until told otherwise, and not
        // every client stops repeating on a leave). Tell it the keys came up, before it
        // loses the keyboard. Keys whose press it never saw (a binding took them) stay out.
        if focus_changed && !to_client && self.keyboard_focus.surface().is_some() {
            let held: Vec<_> = keyboard
                .pressed_keys()
                .into_iter()
                .filter(|key| !self.suppressed_keys.contains(key))
                .collect();
            for key in held {
                keyboard.input_forward(
                    self,
                    key,
                    KeyState::Released,
                    SERIAL_COUNTER.next_serial(),
                    InputTime::now(),
                    false,
                );
            }
        }
        if let (true, KeyboardFocus::Window(surface)) = (focus_changed, &focus) {
            self.note_x11_focus(surface);
        }
        let before = std::mem::replace(&mut self.keyboard_focus, focus.clone());
        keyboard.set_focus(self, focus.into_surface(), SERIAL_COUNTER.next_serial());
        // Modifiers can change while no client has the keyboard: the Alt release that opened
        // the overview is kept from everybody, and the window that was left never saw it. Its
        // idea of the modifiers would stay "Alt held" and every key typed in it would arrive as
        // Alt+key. Whoever gets the keyboard next is told the modifiers as they are now.
        //
        // Only when the keyboard changed hands. That covers the case above (Nobody, Overview
        // or Screenshot -> a client), and a client that already has the keyboard already knows
        // the modifiers. Sending them on every pass flooded the focused client with identical
        // `wl_keyboard.modifiers` events, enough to overflow its queue while it was busy.
        if to_client && focus_changed {
            keyboard.advertise_modifier_state(self);
        }
        if focus_changed {
            self.pc_keyboard_moved(before.surface());
            self.sync_pointer_constraint();
        }
        self.update_player_seats();
    }

    /// The window the user is working in: the one they picked while it's still on the shown
    /// workspace, otherwise whatever is on top there.
    pub(crate) fn layout_focus(&self) -> Option<Window> {
        if let Some(window) = &self.focused_window {
            if self.desk.top_down().any(|entry| entry.window == *window) {
                return Some(window.clone());
            }
        }
        // A workspace per monitor: the topmost window on the monitor in use comes first.
        if self.desk.per_output() {
            let active = self.active_output_name();
            if let Some(entry) = self
                .desk
                .top_down()
                .find(|entry| entry.output == active && !self.is_player_window(&entry.window))
            {
                return Some(entry.window.clone());
            }
        }
        // The game of a player is not what comes up when nothing else has the keyboard.
        self.desk
            .top_down()
            .find(|entry| !self.is_player_window(&entry.window))
            .map(|entry| entry.window.clone())
    }

    /// The decision, in priority order: overview, launcher that wants every key, panel the user
    /// clicked, the window they work in.
    fn compute_keyboard_focus(&self, layout: Option<&Window>) -> KeyboardFocus {
        // Locked session: the screen locker has the keyboard, nobody else.
        if self.session_locked() {
            return self
                .lock_keyboard_surface()
                .map_or(KeyboardFocus::Nobody, KeyboardFocus::Layer);
        }
        // With the pointer on another monitor than the overview's the keyboard is not the
        // overview's: it goes the normal way, so a window started there is typed into at once.
        if self.overview_active() && !self.overview_pointer_elsewhere() {
            // A panel's popover raised in the overview (a search field in it, say) owns the keys
            // while its grab lasts: the overview's own search must not read them. The grab ends
            // by itself (an outside click, Escape in the popover) or with the overview.
            if let Some(grab) = self.popup_grab.as_ref().filter(|grab| !grab.window_root) {
                return KeyboardFocus::Layer(grab.root.clone());
            }
            return KeyboardFocus::Overview;
        }
        if self.screenshot.is_some() {
            return KeyboardFocus::Screenshot;
        }
        if let Some(surface) = self.exclusive_layer_surface() {
            return KeyboardFocus::Layer(surface);
        }
        if let Some(surface) = &self.layer_on_demand_focus {
            return KeyboardFocus::Layer(surface.clone());
        }
        layout
            .and_then(|window| window.toplevel())
            .map(|toplevel| {
                let window = toplevel.wl_surface();
                // An open menu of the window keeps the keys.
                let menu = self.popup_grab.as_ref().is_some_and(|g| g.root == *window);
                let overlay = (!menu)
                    .then(|| self.xdg_overlays.keyboard_capture(window))
                    .flatten();
                KeyboardFocus::Window(overlay.unwrap_or_else(|| window.clone()))
            })
            .unwrap_or(KeyboardFocus::Nobody)
    }

    /// The panel the user clicked stops being the keyboard owner when it went away, hid itself,
    /// or no longer takes keys.
    fn forget_stale_on_demand_focus(&mut self) {
        let Some(surface) = &self.layer_on_demand_focus else {
            return;
        };
        let good = surface.alive()
            && is_mapped(surface)
            && self.layer_takes_keys(surface)
            && !self.layer_covered_by_fullscreen(surface);
        if !good {
            self.layer_on_demand_focus = None;
        }
    }

    /// A launcher that wanted every key and now takes them on demand keeps the keyboard, like a
    /// panel that was clicked: until a window is clicked or opens. The panel whose button opened
    /// the launcher was clicked before it, so the launcher wins.
    fn keep_released_layer_focus(&mut self) {
        let exclusive = self.exclusive_layer_surface();
        let before = std::mem::replace(&mut self.layer_exclusive_focus, exclusive);
        if self.layer_exclusive_focus.is_some() {
            return;
        }
        // One that closed leaves the keyboard where it was.
        let released = before.filter(|s| s.alive() && is_mapped(s) && self.layer_takes_keys(s));
        if released.is_some() {
            self.layer_on_demand_focus = released;
        }
    }

    /// Whether `surface` is a layer surface in a layer map that doesn't refuse the keyboard.
    fn layer_takes_keys(&self, surface: &WlSurface) -> bool {
        self.outputs.iter().any(|output| {
            layer_map_for_output(output).layers().any(|layer| {
                layer.wl_surface() == surface
                    && layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None
            })
        })
    }

    /// Only the window the user works in is shown as active, on every workspace. A configure
    /// only goes out for a window whose state really changes.
    fn refresh_window_states(&mut self, layout: Option<&Window>) {
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            // A player's game always runs as the active window, many pause when they are not.
            let active = layout == Some(&entry.window) || self.is_player_window(&entry.window);
            // A window that has the keyboard has nothing left to ask attention for.
            if active {
                self.set_urgent(&entry.window, false);
            }
            let changed = toplevel.with_pending_state(|state| {
                let was = state.states.contains(xdg_toplevel::State::Activated);
                if active {
                    state.states.set(xdg_toplevel::State::Activated);
                } else {
                    state.states.unset(xdg_toplevel::State::Activated);
                }
                was != active
            });
            // Before the initial configure, the state just goes along with it.
            if changed && toplevel.is_initial_configure_sent() {
                let _ = toplevel.send_pending_configure();
            }
        }
    }

    /// `focus-follows-mouse`: the pointer is at `pos` after a move. When a window is under it
    /// that is not the one with the keyboard, that window gets the keyboard, without being
    /// raised. Nothing happens over a panel, while the overview, the screenshot selection or the
    /// lock screen is up, while a panel or launcher has the keyboard, a menu is open, or the
    /// pointer is grabbed (a button is held, a window is dragged).
    pub(crate) fn focus_follows_mouse(&mut self, pos: Point<f64, Logical>) {
        if !self.config.focus_follows_mouse()
            || self.session_locked()
            || self.overview_active()
            || self.screenshot.is_some()
            || self.layer_on_demand_focus.is_some()
            || self.popup_grab.is_some()
        {
            return;
        }
        if self.seat.get_pointer().is_none_or(|p| p.is_grabbed()) {
            return;
        }
        let Some(Under::Window(window, _, _)) = self.under(pos) else {
            return;
        };
        if self.focused_window.as_ref() == Some(&window) {
            return;
        }
        // The pointer is on it already, `warp-mouse-to-focus` has nothing to follow.
        self.warped_focus = Some(window.clone());
        self.focused_window = Some(window);
        self.update_keyboard_focus();
    }

    /// `warp-mouse-to-focus`: when `window` (the one that has the keyboard, `None` while the
    /// overview or the lock screen has it) is not the one dealt with last, move the pointer to
    /// its center, also when the pointer is over it already (a maximized window covers the whole
    /// monitor). Nothing moves when the focus came from a click (the click marks the window as
    /// dealt with, see `pointer_button_with`), when a client has locked the pointer, or while a
    /// window is dragged. A window that has no size yet is left for the next pass.
    fn warp_mouse_to_focus(&mut self, window: Option<Window>) {
        let Some(window) = window else {
            return;
        };
        if !self.config.warp_mouse_to_focus() {
            // Turned on later, it must not jump to a window that has had the focus for hours.
            self.warped_focus = Some(window);
            return;
        }
        if self.warped_focus.as_ref() == Some(&window) {
            return;
        }
        let size = window.geometry().size;
        let Some(pos) = self.desk.pos_of(|w| *w == window) else {
            return;
        };
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        self.warped_focus = Some(window);
        if self.dragging_window.is_some() {
            tracing::debug!("warp-mouse-to-focus: a window is being dragged, pointer left alone");
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let at = pointer.current_location();
        let (x, y) = (f64::from(pos.0), f64::from(pos.1));
        if let Some(surface) = pointer.current_focus() {
            let locked = smithay::wayland::pointer_constraints::with_pointer_constraint(
                &surface,
                &pointer,
                |constraint| constraint.is_some_and(|c| c.is_active()),
            );
            if locked {
                tracing::debug!(
                    "warp-mouse-to-focus: the pointer is locked by a client, left alone"
                );
                return;
            }
        }
        // A window drawn through a `view` is where its display rect is, not where `pos` and
        // its render size say.
        let display = self
            .desk
            .find_by(|w| Some(w) == self.warped_focus.as_ref())
            .and_then(|entry| self.view_area(entry))
            .map(|(_, display)| display);
        let (x, y, w, h) = match display {
            Some((dx, dy, dw, dh)) => (f64::from(dx), f64::from(dy), f64::from(dw), f64::from(dh)),
            None => (x, y, f64::from(size.w), f64::from(size.h)),
        };
        let to = self.move_cursor((x + w / 2.0, y + h / 2.0));
        tracing::debug!(
            "warp-mouse-to-focus: pointer from ({:.0}, {:.0}) to {to:?}, the center of the window at ({}, {}) {}x{}",
            at.x,
            at.y,
            pos.0,
            pos.1,
            size.w,
            size.h
        );
    }

    /// Take the pointer back from a client that locked or confined it (a game, wine): the
    /// active constraint on the surface under the pointer is deactivated, so the client is told
    /// it is unlocked, and the next motion no longer treats the pointer as held.
    pub(crate) fn release_pointer_constraints(&mut self) {
        self.locked_pointer_under = None;
        self.confined_pointer_home = None;
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(surface) = pointer.current_focus() else {
            return;
        };
        with_pointer_constraint(&surface, &pointer, |constraint| {
            if let Some(constraint) = constraint {
                if constraint.is_active() {
                    constraint.deactivate();
                }
            }
        });
    }

    /// Whether `surface`, or the window it is a part of, is the one that has the keyboard.
    pub(crate) fn surface_has_keyboard(&self, surface: &WlSurface) -> bool {
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .is_some_and(|focus| surface_root(&focus) == surface_root(surface))
    }

    /// Whether `window` holds the pointer in place now.
    pub(crate) fn window_locks_pointer(&self, window: &Window) -> bool {
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let Some(surface) = pointer.current_focus() else {
            return false;
        };
        let locked = with_pointer_constraint(&surface, &pointer, |constraint| {
            constraint.is_some_and(|c| c.is_active() && matches!(&*c, PointerConstraint::Locked(_)))
        });
        locked
            && window
                .toplevel()
                .is_some_and(|toplevel| *toplevel.wl_surface() == surface_root(&surface))
    }

    /// A pointer lock or confine only holds while its window has the keyboard. Called when the
    /// keyboard changes hands: the window that lost it is let go of, the one that got it (with
    /// the pointer already on it) is held at once, without waiting for the pointer to move.
    pub(crate) fn sync_pointer_constraint(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(surface) = pointer.current_focus() else {
            return;
        };
        let allowed =
            !self.overview_active() && self.screenshot.is_none() && !self.session_locked();
        let has_keyboard = allowed && self.surface_has_keyboard(&surface);
        let location = pointer.current_location();
        let origin = if has_keyboard {
            self.pointer_focus_under(location)
                .filter(|(under, _)| *under == surface)
                .map(|(_, origin)| origin)
        } else {
            None
        };
        with_pointer_constraint(&surface, &pointer, |constraint| {
            let Some(constraint) = constraint else {
                return;
            };
            if !has_keyboard {
                if constraint.is_active() {
                    constraint.deactivate();
                }
            } else if !constraint.is_active() {
                if let Some(origin) = origin {
                    let local = (location - origin).to_i32_round();
                    if constraint.region().map_or(true, |r| r.contains(local)) {
                        constraint.activate();
                    }
                }
            }
        });
        if !has_keyboard {
            self.locked_pointer_under = None;
        }
    }

    /// Forget a menu grab that ended by itself (the menu was dismissed, a click outside it).
    fn refresh_popup_grab(&mut self) {
        if self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| grab.grab.has_ended())
        {
            self.popup_grab = None;
        }
    }

    /// Close the menu that has a grab and give keyboard and pointer back. Only grabs that are
    /// still the menu's own are touched, a move or resize in progress is left alone.
    ///
    /// Locks the seat's grabs, so not from the `unset` of a grab while a menu is open: end the
    /// menu before that grab starts.
    pub(crate) fn end_popup_grab(&mut self) {
        let Some(mut state) = self.popup_grab.take() else {
            return;
        };
        let keyboard = self.seat.get_keyboard();
        let pointer = self.seat.get_pointer();
        let keyboard_held = keyboard.as_ref().is_some_and(|k| k.has_grab(state.serial));
        let pointer_held = pointer.as_ref().is_some_and(|p| p.has_grab(state.serial));
        tracing::debug!(
            "end popup grab: root={:?} window_root={} keyboard_held={keyboard_held} pointer_held={pointer_held}",
            state.root.id(),
            state.window_root
        );

        state.grab.ungrab(PopupUngrabStrategy::All);
        if keyboard_held {
            if let Some(keyboard) = keyboard {
                keyboard.unset_grab(self);
            }
        }
        if pointer_held {
            if let Some(pointer) = pointer {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
            }
        }
    }

    /// Close every menu and popover, whatever kind it is, and give keyboard and pointer back.
    ///
    /// Two things can be open, and a menu can be either or both:
    ///
    /// A menu with an `xdg_popup.grab`: `popup_grab` knows it and the seat grabs belong to it.
    /// Ended here whether its root is a window or a panel.
    ///
    /// A menu without a grab (some toolkits never ask for one): nothing on our side knows it's
    /// open, and the client only closes it on a click or a pointer leave. So every popup of every
    /// layer surface and window is told to go away with `popup_done`.
    ///
    /// Called when something takes over the screen (the overview opens or closes, the workspace
    /// changes). A client that wants its menu back just opens a new one.
    pub(crate) fn dismiss_popups(&mut self) {
        let had_grab = self.popup_grab.is_some();
        self.end_popup_grab();

        // Collect the roots first: no layer map may stay locked while clients are written to.
        let mut roots: Vec<WlSurface> = Vec::new();
        for output in &self.outputs {
            let map = layer_map_for_output(output);
            roots.extend(map.layers().map(|layer| layer.wl_surface().clone()));
        }
        roots.extend(self.desk.all_top_down().filter_map(|entry| {
            entry
                .window
                .toplevel()
                .map(|toplevel| toplevel.wl_surface().clone())
        }));

        let mut found = 0usize;
        for root in &roots {
            let popups: Vec<PopupKind> = PopupManager::popups_for_surface(root)
                .map(|(popup, _)| popup)
                .collect();
            found += popups.len();
            // Children go first: a popup is only ever dismissed after the ones on top of it.
            for popup in popups.iter().rev() {
                let _ = PopupManager::dismiss_popup(root, popup);
            }
        }
        if found > 0 || had_grab {
            tracing::debug!("dismiss popups: had_grab={had_grab} popups_found={found}");
        }
    }

    /// Whether `surface` is the root of a window (as opposed to a panel).
    pub fn is_window_root(&self, surface: &WlSurface) -> bool {
        self.desk.all_top_down().any(|entry| {
            entry
                .window
                .toplevel()
                .is_some_and(|t| t.wl_surface() == surface)
        })
    }
}
