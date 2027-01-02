//! Minimize and the scratchpad: windows put out of sight on purpose.
//!
//! A hidden window keeps its workspace, monitor, place and size, it just isn't shown, drawn or
//! reachable, the same as a window on a workspace nobody is looking at (see
//! [`Desk::is_visible`](crate::desk::Desk::is_visible)). The bookkeeping is the desk's, what is
//! here is the Smithay side: handing the keyboard on and bringing a window back.
//!
//! Two kinds go together:
//! - Minimized: `minimize` puts the focused window away, `unminimize` brings the one that went
//!   last back to the workspace it came from. A taskbar can do both too, and activating a
//!   minimized window (a taskbar click, an activation request) brings it back as well.
//! - The scratchpad: `move-to-scratchpad` puts the focused window in it, `scratchpad` shows one
//!   on the monitor in use, centered and on top, and puts it away again when it has the
//!   keyboard. With several the key steps through them, each time the one that has been away the
//!   longest. Sending a scratchpad window to a workspace takes it out of the scratchpad.

use smithay::desktop::Window;
use smithay::utils::SERIAL_COUNTER;

use crate::desk::WindowMode;
use crate::feature::outputs::output_rect;
use crate::primitives::layout;
use crate::state::JffState;

impl JffState {
    /// Put `window` out of sight, into the scratchpad when `scratch`. The keyboard moves on to
    /// what is on top now when the window had it. A member of a container leaves it first (the
    /// others take its room), and a minimized one goes back to its place when it is shown again,
    /// see [`JffState::back_to_container`]. Returns false, having changed nothing, when it could
    /// not be hidden: it is gone, hidden already, or a fullscreen member of a container.
    fn hide_window(&mut self, window: &Window, scratch: bool) -> bool {
        // A member of a hidden container must not be taken out of it.
        if self.desk.is_hidden(|w| w == window) {
            return false;
        }
        if !scratch {
            if let Some(container) = self.desk.park_where(|w| w == window) {
                self.retile_container(container);
            }
        } else if self.desk.container_of(|w| w == window).is_some() {
            let size = window.geometry().size;
            let pos = self.desk.pos_of(|w| w == window).unwrap_or_default();
            let middle = (
                f64::from(pos.0) + f64::from(size.w) / 2.0,
                f64::from(pos.1) + f64::from(size.h) / 2.0,
            );
            self.eject_from_container(window, middle.into());
        }
        let had_keyboard = self.focused_window().is_some_and(|w| w == *window);
        if !self.desk.hide_where(|w| w == window, scratch) {
            return false;
        }
        self.after_hiding(had_keyboard);
        true
    }

    /// A minimized `window` is shown again: back to its place in the container it was in, or
    /// floating when it can not go back there.
    pub(crate) fn back_to_container(&mut self, window: &Window) {
        let parked = self.desk.find_by(|w| w == window).filter(|entry| {
            entry.parked.is_some() && entry.hidden.is_none() && entry.mode != WindowMode::Fullscreen
        });
        let Some(pos) = parked.map(|entry| entry.pos) else {
            return;
        };
        if self.leave_fullscreen_to_container(window, WindowMode::Floating) {
            return;
        }
        self.float_half_size(window, pos);
    }

    /// Windows just went out of sight: hand the keyboard on when one of them had it.
    fn after_hiding(&mut self, had_keyboard: bool) {
        // A move or resize must not carry on out of sight.
        if let Some(pointer) = self.seat.get_pointer() {
            if pointer.is_grabbed() && !self.overview_active() {
                pointer.unset_grab(
                    self,
                    SERIAL_COUNTER.next_serial(),
                    smithay::backend::input::InputTime::now(),
                );
            }
        }
        if had_keyboard {
            self.refocus_topmost();
        }
        self.refresh_pointer_focus();
    }

    /// Minimize `window`: out of sight until [`JffState::unminimize_window`] or an activation.
    ///
    /// When the taskbar that asked told where its button is (`wlr-foreign-toplevel`
    /// `set_rectangle`), the window flies into the button while it fades.
    pub fn minimize_window(&mut self, window: &Window) {
        // The picture has to be taken while the window is shown, and a ghost is only kept when
        // the window did go away.
        let ghost = self
            .foreign_toplevel_rectangle(window)
            .and_then(|button| self.minimize_ghost(window, button));
        if self.hide_window(window, false) {
            if let Some(ghost) = ghost {
                self.closing.push(ghost);
            }
            tracing::info!("window minimized");
        }
    }

    /// `minimize`: the focused window goes.
    pub fn minimize_focused(&mut self) {
        if let Some(window) = self.focused_window() {
            self.minimize_window(&window);
        }
    }

    /// Bring a minimized `window` back, on the workspace it came from, and give it the
    /// keyboard. Does nothing for one that is not hidden. A frozen window is thawed first, by
    /// [`JffState::show_workspace_of`].
    pub fn unminimize_window(&mut self, window: &Window) {
        let minimized = self
            .desk
            .find_by(|w| w == window)
            .filter(|e| e.hidden.is_some())
            .map(|e| !e.scratch);
        let Some(minimized) = minimized else {
            return;
        };
        self.show_workspace_of(window);
        self.focus_window(window);
        self.refresh_pointer_focus();
        // A window of the scratchpad did not go into a button.
        if minimized {
            if let Some(button) = self.foreign_toplevel_rectangle(window) {
                self.start_restore_fly(window, button);
            }
        }
    }

    /// `unminimize`: the window that was minimized last comes back.
    pub fn unminimize_last(&mut self) {
        let window = self
            .desk
            .newest_hidden(false)
            .map(|entry| entry.window.clone());
        match window {
            Some(window) => self.unminimize_window(&window),
            None => self.show_error("Nothing minimized", "There is no minimized window."),
        }
    }

    /// `show-desktop`: every window that is shown on the monitor in use (the one the pointer is
    /// on) goes away at once (minimized, so a taskbar lists them), and the next press on that
    /// monitor brings those same windows back, in their old stacking order, the one that was on
    /// top getting the keyboard. The other monitors are left as they are, and each monitor keeps
    /// its own set of windows. Scratchpad windows are left alone. The windows keep their mode,
    /// size and place. A container goes and comes back whole, also when only one of its windows
    /// is brought back from a taskbar. The windows go at once, without the flight into the
    /// taskbar, so the desktop is there on the next frame.
    pub fn toggle_show_desktop(&mut self) {
        let Some(output) = self.output_at_pointer() else {
            return;
        };
        let name = output.name();
        let rect = output_rect(&output);

        // What this monitor put away, taken out of the stash. The other monitors' stay.
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.show_desktop_stash)
            .into_iter()
            .partition(|(on, _)| *on == name);
        self.show_desktop_stash = others;
        // A shell draws its desktop from the events: these don't wait for `EVENTS_MIN_GAP`.
        self.publish_now();
        // Only what is still minimized: a window the user brought back by hand, closed, or put
        // in the scratchpad in the meantime is not ours to touch.
        let back: Vec<Window> = mine
            .into_iter()
            .map(|(_, window)| window)
            .filter(|window| {
                self.desk
                    .find_by(|w| w == window)
                    .is_some_and(|e| e.hidden.is_some() && !e.scratch)
            })
            .collect();
        if !back.is_empty() {
            self.restore_desktop(&back);
            tracing::info!("show-desktop: {} windows restored on {name}", back.len());
            return;
        }

        // Bottom of the stack first: `top_down` is the other way round.
        let mut shown: Vec<Window> = self
            .desk
            .top_down()
            .filter(|entry| !entry.scratch && self.window_is_on(entry, rect))
            .map(|entry| entry.window.clone())
            .collect();
        shown.reverse();
        if shown.is_empty() {
            self.show_error("Desktop is clear", "There is no window to put away.");
            return;
        }
        // All of them first, the keyboard after: it must not go through the ones still shown.
        let had_keyboard = self.focused_window().is_some_and(|w| shown.contains(&w));
        for window in &shown {
            match self.desk.container_of(|w| w == window) {
                Some(id) => self.desk.hide_container(id),
                None => self.desk.hide_where(|w| w == window, false),
            };
        }
        self.after_hiding(had_keyboard);
        let put_away: Vec<(String, Window)> = shown
            .into_iter()
            .filter(|window| self.desk.is_hidden(|w| w == window))
            .map(|window| (name.clone(), window))
            .collect();
        tracing::info!(
            "show-desktop: {} windows minimized on {name}",
            put_away.len()
        );
        self.show_desktop_stash.extend(put_away);
    }

    /// Bring back what `show-desktop` put away, bottom of the stack first. The keyboard goes to
    /// the top one, or to the window its container had focused.
    fn restore_desktop(&mut self, back: &[Window]) {
        for window in back {
            self.thaw_window(window);
            self.desk.unhide_where(|w| w == window);
        }
        let Some(top) = back.last() else {
            return;
        };
        let focused = self
            .desk
            .container_of(|w| w == top)
            .and_then(|id| self.desk.container(id))
            .and_then(|container| self.desk.find_by_id(container.focused()))
            .map_or_else(|| top.clone(), |entry| entry.window.clone());
        self.show_workspace_of(&focused);
        self.focus_window(&focused);
        self.refresh_pointer_focus();
        for window in back {
            let tab_away = self
                .desk
                .find_by(|w| w == window)
                .is_none_or(|entry| self.desk.inactive_tab(entry));
            if tab_away {
                continue;
            }
            if let Some(button) = self.foreign_toplevel_rectangle(window) {
                self.start_restore_fly(window, button);
            }
        }
    }

    /// How many windows `show-desktop` has put away from the monitor `output` and that are still
    /// minimized. While there are some, that monitor is empty on purpose, which
    /// `overview { auto-open }` must not mistake for its last window having closed. Same test
    /// as the one `show-desktop` makes before it brings its windows back: one the user restored
    /// by hand, closed or sent to the scratchpad does not count.
    pub fn show_desktop_windows_on(&self, output: &str) -> usize {
        self.show_desktop_stash
            .iter()
            .filter(|(on, _)| on == output)
            .filter(|(_, window)| {
                self.desk
                    .find_by(|w| w == window)
                    .is_some_and(|e| e.hidden.is_some() && !e.scratch)
            })
            .count()
    }

    /// `move-to-scratchpad`: the focused window goes into the scratchpad, out of sight.
    pub fn move_to_scratchpad_focused(&mut self) {
        if let Some(window) = self.focused_window() {
            self.move_to_scratchpad_window(&window);
        }
    }

    /// Put `window` into the scratchpad, out of sight. Returns false, having changed nothing,
    /// when it could not be hidden (see [`JffState::hide_window`]).
    pub fn move_to_scratchpad_window(&mut self, window: &Window) -> bool {
        let done = self.hide_window(window, true);
        if done {
            tracing::info!("window put in the scratchpad");
        }
        done
    }

    /// Whether any window belongs to the scratchpad, shown or away.
    pub fn scratchpad_has_windows(&self) -> bool {
        self.desk.all_top_down().any(|entry| entry.scratch)
    }

    /// `scratchpad` for one window: an away window of the scratchpad comes to the monitor in
    /// use, a shown one goes away. Returns false, having changed nothing, when `window` is not
    /// in the scratchpad.
    pub fn toggle_scratchpad_window(&mut self, window: &Window) -> bool {
        let away = self
            .desk
            .find_by(|w| w == window)
            .filter(|entry| entry.scratch)
            .map(|entry| entry.hidden.is_some());
        match away {
            Some(true) => self.summon_to_active_monitor(window),
            Some(false) => {
                self.hide_window(window, true);
            }
            None => return false,
        }
        true
    }

    /// `scratchpad`: a scratchpad window that has the keyboard goes away. Otherwise the one
    /// that has been away the longest comes to the monitor in use, and when none is away, a
    /// scratchpad window that is shown goes away.
    pub fn toggle_scratchpad(&mut self) {
        let focused_scratch = self.focused_window().filter(|window| {
            self.desk
                .find_by(|w| w == window)
                .is_some_and(|e| e.scratch)
        });
        if let Some(window) = focused_scratch {
            self.hide_window(&window, true);
            return;
        }
        let away = self
            .desk
            .oldest_hidden(true)
            .map(|entry| entry.window.clone());
        if let Some(window) = away {
            self.summon_to_active_monitor(&window);
            return;
        }
        let shown = self
            .desk
            .top_down()
            .find(|entry| entry.scratch)
            .map(|entry| entry.window.clone());
        match shown {
            Some(window) => {
                self.hide_window(&window, true);
            }
            None => self.show_error(
                "Scratchpad is empty",
                "Put a window in it with move-to-scratchpad.",
            ),
        }
    }

    /// Show the hidden `window` on the workspace the monitor in use shows, centered on that
    /// monitor and on top, and give it the keyboard. A maximized or snapped one is fitted to
    /// the monitor and goes back to the same place there.
    fn summon_to_active_monitor(&mut self, window: &Window) {
        let output = self.active_output_name();
        let rects = self.output_rects();
        let Some(&target) = self
            .outputs
            .iter()
            .position(|o| o.name() == output)
            .and_then(|i| rects.get(i))
        else {
            return;
        };
        let Some(entry) = self.desk.find_by(|w| w == window) else {
            return;
        };
        let size = window.geometry().size;
        let size = (size.w, size.h);
        let (pos, restore) = (entry.pos, entry.restore);
        let source = self.rect_for_window(pos, size);

        self.let_go_of_windows();
        let workspace = self.current_workspace();
        self.desk.unhide_where(|w| w == window);
        self.desk.set_output_where(|w| w == window, &output);
        self.desk.move_to_workspace(|w| w == window, workspace);
        self.desk
            .set_pos_where(|w| w == window, layout::center_in(size, target));
        if let Some((restore_pos, restore_size)) = restore {
            self.desk.set_restore_pos_where(
                |w| w == window,
                layout::carry_pos(restore_pos, restore_size, source, target),
            );
            self.relayout_outputs();
        }
        self.focus_window(window);
        self.refresh_window_outputs();
        self.refresh_pointer_focus();
        tracing::info!("scratchpad window shown on {output}");
    }
}
