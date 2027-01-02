//! Workspaces: several sets of windows, one shown at a time.
//!
//! Bookkeeping lives in `desk.rs` (pure, unit-tested): each window knows its workspace, the desk
//! knows the current one. Everything that draws, hit-tests, or sends frame callbacks walks
//! [`Desk::top_down`](crate::desk::Desk::top_down), which only yields windows of the current
//! workspace, so a hidden window is simply not there: no pixels, no pointer, no frame
//! callbacks (clients stop animating), and `refresh_window_outputs` tells it it left every
//! monitor. Position and size are kept while hidden.
//!
//! By default workspaces are shared by all monitors: switching changes the windows everywhere
//! at once. With `workspaces { per-output }` every monitor shows a workspace of its own: a window
//! lives on the monitor its center is on (the desk keeps that up to date, see
//! [`JffState::reconcile_window_workspaces`]) and is shown while that monitor shows its
//! workspace, switching acts on the monitor the pointer is on, and a window dragged to another
//! monitor lands on the workspace that monitor shows. Panels and wallpapers (layer surfaces)
//! belong to a monitor and are always shown.
//!
//! This file is the Smithay side: switching, sending windows around, and handing the keyboard
//! to whatever is on top afterwards.

use std::time::Instant;

use smithay::backend::input::InputTime;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::SERIAL_COUNTER;

use crate::desk::{self, Desk, Entry, Goto};
use crate::feature::outputs::output_rect;
use crate::primitives::layout::{self, Rect};
use crate::primitives::ws_slide::{self, Motion, Release, Side};
use crate::state::JffState;

/// The workspaces sliding along with three fingers, settling after they lifted, or sliding over
/// after a key. The desk always says which workspace is shown: while the fingers are down it is the
/// one the swipe began on, and a release that counts switches it at once, the slide only
/// carries the picture over (see `primitives/ws_slide.rs`).
pub struct WorkspaceSlide {
    /// The monitor that slides. `None` while every monitor shows the same workspace: all slide.
    pub output: Option<String>,
    /// The workspace the desk shows, which the position is relative to.
    pub base: usize,
    /// The workspace this slide came from and the side it is on, not always the one next to
    /// `base`: a key goes to any of them.
    pub from: Option<(Side, usize)>,
    pub motion: Motion,
}

impl WorkspaceSlide {
    /// The workspace on `side`, out of `count`.
    fn neighbour(&self, side: Side, count: usize) -> usize {
        match (self.from, side) {
            (Some((from, workspace)), _) if from == side => workspace,
            (_, Side::Prev) => desk::resolve(Goto::Prev, self.base, count),
            (_, Side::Next) => desk::resolve(Goto::Next, self.base, count),
        }
    }
}

/// What a monitor draws of the slide in one frame.
#[derive(Clone, Copy, Debug)]
pub struct SlideView {
    /// The neighbour that slides in or out next to the shown workspace.
    pub other: usize,
    /// Where the shown workspace and the neighbour sit, in logical pixels from where they rest.
    pub shown_dx: i32,
    pub other_dx: i32,
    /// Only the windows of this monitor slide.
    pub per_output: bool,
}

/// What a monitor draws, front to back, with how far each window is moved sideways: the shown
/// workspace, then the neighbour sliding next to it. Sticky windows do not move. Without a slide
/// this is the shown workspace where it is.
pub fn slide_stack<'a>(
    desk: &'a Desk<Window>,
    view: Option<SlideView>,
    output: &'a str,
) -> Vec<(&'a Entry<Window>, i32)> {
    let Some(view) = view else {
        return desk.top_down().map(|entry| (entry, 0)).collect();
    };
    let only = view.per_output.then_some(output);
    let mut stack: Vec<(&Entry<Window>, i32)> = desk
        .top_down()
        .map(|entry| {
            let moves = !entry.sticky && only.is_none_or(|name| entry.output == name);
            (entry, if moves { view.shown_dx } else { 0 })
        })
        .collect();
    stack.extend(
        desk.top_down_on(view.other, only)
            .filter(|entry| !entry.sticky)
            .map(|entry| (entry, view.other_dx)),
    );
    stack
}

impl JffState {
    /// How many workspaces there are.
    pub fn workspace_count(&self) -> usize {
        self.config.workspaces()
    }

    /// The monitor the user is working on: the one the pointer is on. Empty without monitors.
    pub fn active_output_name(&self) -> String {
        self.output_at_pointer()
            .map(|output| output.name())
            .unwrap_or_default()
    }

    /// The workspace shown on the monitor in use (0-based). The shared one, unless every
    /// monitor has its own workspace.
    pub fn current_workspace(&self) -> usize {
        if self.desk.per_output() {
            self.desk.current_on(&self.active_output_name())
        } else {
            self.desk.current()
        }
    }

    /// With per-output workspaces: tell the desk which monitor every window is on, from where
    /// its center is. A window that was shown and moved to another monitor goes on the
    /// workspace that monitor shows, so it follows the drag instead of disappearing. Called
    /// before every frame and when monitors change. Does nothing otherwise.
    pub fn reconcile_window_workspaces(&mut self) {
        // The windows of apps with a session are saved as they are, before every frame.
        self.session_flush();
        // With `restore-apps`, the apps that are open, for the next session.
        self.app_restore_enforce();
        self.app_restore_flush_soon();
        // Before the monitors are looked at: a member that left its zone's monitor is out of
        // the zone by then.
        self.zones_sync();
        if !self.desk.per_output() {
            return;
        }
        let monitors: Vec<(String, Rect)> = self
            .outputs
            .iter()
            .map(|output| (output.name(), output_rect(output)))
            .collect();
        if monitors.is_empty() {
            return;
        }
        let rects: Vec<Rect> = monitors.iter().map(|(_, rect)| *rect).collect();
        let zones = &self.zones;
        self.desk.assign_outputs(|entry| {
            // Members of a zone live on the monitor of the zone.
            if let Some(name) = zones.output_of(&entry.window) {
                return Some(name);
            }
            let size = entry.window.geometry().size;
            let at = layout::center(entry.pos, (size.w, size.h));
            let i = layout::nearest(at, &rects)?;
            Some(monitors[i].0.clone())
        });
    }

    /// Slide over to the workspace `goto` leads to on the monitor in use.
    pub fn goto_workspace(&mut self, goto: Goto) {
        let output = self.active_output_name();
        let current = self.desk.current_on(&output);
        let target = desk::resolve(goto, current, self.workspace_count());
        if target == current {
            return;
        }
        self.switch_workspace_on(&output, target);
        let side = match goto {
            Goto::Prev => Side::Prev,
            Goto::Next => Side::Next,
            Goto::To(_) if target < current => Side::Prev,
            Goto::To(_) => Side::Next,
        };
        let now = Instant::now();
        let output = self.desk.per_output().then_some(output);
        let last = self
            .ws_slide
            .take()
            .filter(|last| last.output == output && last.base == current);
        self.ws_slide = Some(WorkspaceSlide {
            output,
            base: target,
            from: Some((side.opposite(), current)),
            motion: Motion::glide(side, last.as_ref().map(|last| &last.motion), now),
        });
        self.slide_pill(now);
        self.queue_redraw_all();
    }

    /// Three fingers began to move sideways: the workspaces start to follow them. Fingers that
    /// come down on a slide still settling take hold of it where it is. Does nothing with one
    /// workspace.
    pub fn slide_begin(&mut self, touchscreen: bool) {
        let now = Instant::now();
        self.slide_step(now);
        if let Some(slide) = self.ws_slide.as_mut() {
            slide.motion.grab(now);
            return;
        }
        if self.workspace_count() < 2 {
            return;
        }
        // An open overview, a move or an open menu hold windows that are about to slide away.
        self.let_go_of_windows();
        let output = self.active_output_name();
        self.ws_slide = Some(WorkspaceSlide {
            output: self.desk.per_output().then(|| output.clone()),
            base: self.desk.current_on(&output),
            from: None,
            motion: if touchscreen {
                Motion::on_touchscreen(now)
            } else {
                Motion::new(now)
            },
        });
    }

    /// The fingers moved sideways by `dx` touchpad pixels (left is negative).
    pub fn slide_drag(&mut self, dx: f64) {
        let Some(slide) = self.ws_slide.as_mut() else {
            return;
        };
        slide.motion.drag(dx, Instant::now());
        self.queue_redraw_all();
    }

    /// The fingers moved sideways by `dx` pixels of the monitor they are on: the picture stays
    /// under them.
    pub fn slide_drag_touch(&mut self, dx: f64) {
        let width = self
            .output_at_pointer()
            .map_or(1, |output| output_rect(&output).2.max(1));
        self.slide_drag(dx * ws_slide::TRAVEL / f64::from(width));
    }

    /// The fingers lifted. When the slide counts, the neighbour becomes the shown workspace right
    /// now and the picture carries on to it with the speed of the fingers, otherwise it goes
    /// back to where it was.
    pub fn slide_release(&mut self) {
        if self.overview_swipe_release() {
            return;
        }
        let Some(slide) = self.ws_slide.as_mut() else {
            return;
        };
        if !slide.motion.is_dragging() {
            return;
        }
        let output = slide.output.clone();
        if let Release::Commit(side) = slide.motion.release(Instant::now()) {
            let output = output.unwrap_or_else(|| self.active_output_name());
            let count = self.workspace_count();
            let Some(target) = self.ws_slide.as_ref().map(|s| s.neighbour(side, count)) else {
                return;
            };
            self.switch_workspace_on(&output, target);
            if let Some(slide) = self.ws_slide.as_mut() {
                slide.from = Some((side.opposite(), slide.base));
                slide.base = target;
            }
        }
        self.slide_pill(Instant::now());
        self.queue_redraw_all();
    }

    /// Show the number of the workspace the slide goes to, the one a lift would lead to while the
    /// fingers are down.
    fn slide_pill(&mut self, now: Instant) {
        if !self.config.workspace_indicator() {
            return;
        }
        let Some(slide) = &self.ws_slide else {
            return;
        };
        let count = self.workspace_count();
        let held = slide.motion.is_dragging();
        let target = slide
            .motion
            .would_commit(now)
            .map_or(slide.base, |side| slide.neighbour(side, count));
        self.ws_pill
            .show(slide.output.as_deref(), target, count, held, now);
    }

    /// Before a frame: a slide that has come to rest is over, and so is one whose workspace was
    /// changed by something else (a taskbar click, a window sent away): the picture jumps to what is shown.
    pub fn slide_step(&mut self, now: Instant) {
        // The fingers can rest or be gone without another move.
        if self
            .ws_slide
            .as_ref()
            .is_some_and(|s| s.motion.is_dragging())
        {
            self.slide_pill(now);
        } else {
            self.ws_pill.let_go(now);
        }
        self.ws_pill.expire(now);
        let Some(slide) = &self.ws_slide else {
            return;
        };
        let shown = self
            .desk
            .current_on(slide.output.as_deref().unwrap_or_default());
        if shown != slide.base || slide.motion.arrived(now) {
            self.ws_slide = None;
        }
    }

    /// What `output` draws of the slide at `now`, `None` when nothing slides there.
    pub fn slide_view(&self, output: &Output, now: Instant) -> Option<SlideView> {
        let slide = self.ws_slide.as_ref()?;
        if slide
            .output
            .as_deref()
            .is_some_and(|name| name != output.name())
        {
            return None;
        }
        let pos = slide.motion.pos(now);
        if pos == 0.0 {
            return None;
        }
        let other = slide.neighbour(Side::of(pos), self.workspace_count());
        let (shown_dx, other_dx) = ws_slide::offsets(pos, output_rect(output).2);
        Some(SlideView {
            other,
            shown_dx,
            other_dx,
            per_output: slide.output.is_some(),
        })
    }

    /// Show workspace `target` (0-based, clamped) on the monitor in use. Keyboard goes to the
    /// topmost window there, or to nobody when it's empty.
    pub fn switch_workspace(&mut self, target: usize) {
        let output = self.active_output_name();
        self.switch_workspace_on(&output, target);
    }

    /// [`JffState::switch_workspace`] for the monitor `output`. Without per-output workspaces
    /// the monitor makes no difference.
    pub fn switch_workspace_on(&mut self, output: &str, target: usize) {
        let target = target.min(self.workspace_count().max(1) - 1);
        let before = self.desk.current_on(output);
        if target == before {
            return;
        }

        self.let_go_of_windows();

        if self.desk.per_output() {
            tracing::info!("workspace {} -> {} on {output}", before + 1, target + 1);
        } else {
            tracing::info!("workspace {} -> {}", before + 1, target + 1);
        }
        self.desk.set_current_on(output, target);
        self.refocus_topmost();
        // Not only with the next frame: that may be a while on an idle screen.
        self.app_restore_flush_soon();
        self.refresh_pointer_focus();
    }

    /// The overview, a move/resize, and an open menu all hold windows that are about to
    /// disappear or move away (a workspace switch, a window sent to another monitor), let go
    /// of them first. Panel menus go too, they'd otherwise stay open over a place they weren't
    /// opened on.
    pub fn let_go_of_windows(&mut self) {
        self.dismiss_popups();
        self.abort_overview();
        if let Some(pointer) = self.seat.get_pointer() {
            if pointer.is_grabbed() {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
            }
        }
    }

    /// Show the workspace `window` lives on (it may be hidden right now), on its monitor. A
    /// window that was minimized or put in the scratchpad comes back where it was, so a taskbar
    /// click or an activation request brings it up. When it comes back from out of sight and
    /// its app is frozen (`minimize-on-freeze`, or a minimize after `toggle-freeze`), the app is
    /// thawed first: it could neither draw the window nor take the keyboard, and would be sent
    /// both at once when it ran again (see `JffState::is_frozen`).
    pub fn show_workspace_of(&mut self, window: &Window) {
        if self.desk.is_hidden(|w| w == window) {
            self.thaw_window(window);
        }
        if self.desk.unhide_where(|w| w == window) {
            self.back_to_container(window);
        }
        if let Some((output, workspace)) = self.desk.home_of(|w| w == window) {
            self.switch_workspace_on(&output, workspace);
        }
    }

    /// Send the focused window to workspace `target` (0-based).
    pub fn move_focused_to_workspace(&mut self, target: usize) {
        if let Some(window) = self.focused_window() {
            self.send_to_workspace(&window, target);
        }
    }

    /// Send `window` to workspace `target` (0-based, clamped). One that leaves the shown
    /// workspace disappears, keyboard moves to what's on top now. One that arrives on the shown
    /// workspace appears on top and takes the keyboard.
    pub fn send_to_workspace(&mut self, window: &Window, target: usize) {
        let target = target.min(self.workspace_count().max(1) - 1);
        let Some((output, from)) = self.desk.home_of(|w| w == window) else {
            return;
        };
        // Sending a window somewhere is how it leaves the scratchpad.
        self.desk.set_scratch_where(|w| w == window, false);
        if from == target {
            return;
        }
        // The window stays on its monitor, so it is that monitor's workspace that counts.
        let shown = self.desk.current_on(&output);
        // The zone goes along: its other members first, so the window ends up on top.
        for mate in self.zones_mates(window) {
            self.desk.move_to_workspace(|w| *w == mate, target);
        }
        self.desk.move_to_workspace(|w| w == window, target);

        if from == shown {
            // A move or resize on this window must not carry on out of sight.
            if let Some(pointer) = self.seat.get_pointer() {
                if pointer.is_grabbed() && !self.overview_active() {
                    pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
                }
            }
            self.refocus_topmost();
            self.refresh_pointer_focus();
        } else if target == shown {
            self.focus_window(window);
            self.refresh_pointer_focus();
        }
    }

    /// The config may have changed the workspace count or `per-output`: fold windows that no longer have one
    /// into the last, and fix the focus if the shown workspace went away.
    pub fn apply_workspace_count(&mut self) {
        // `per-output` may have been turned on or off.
        let per_output = self.config.workspaces_per_output();
        let mode_changed = per_output != self.desk.per_output();
        if mode_changed {
            let active = self.active_output_name();
            self.desk.set_per_output(per_output, &active);
            self.reconcile_window_workspaces();
        }
        let before = self.current_workspace();
        self.desk.clamp_workspaces(self.workspace_count());
        if mode_changed || self.current_workspace() != before {
            self.refocus_topmost();
            self.refresh_pointer_focus();
        }
    }
}
