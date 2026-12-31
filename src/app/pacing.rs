//! What decides when a frame is drawn and when clients hear about it: the frame callback
//! cycle of each monitor and the test for animations that need frames without any event.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::IsAlive;

use crate::app::tty::CURSOR_MARGIN;
use crate::feature::outputs::output_rect;
use crate::primitives::layout;
use crate::state::JffState;

/// Number of the output's current frame cycle, stored on the output. It moves on when a frame
/// is queued on the display, or when the timer that stands in for a vblank goes off.
#[derive(Default)]
struct FrameSequence(AtomicU32);

/// The last cycle a surface got its frame callback in, with the monitor it was for.
#[derive(Default)]
pub struct LastCallback(Mutex<Option<(String, u32)>>);

impl LastCallback {
    /// True the first time it is asked in a cycle of `output`, false after that: a client
    /// that commits without damage must not be answered again within the same cycle, or it
    /// would spin.
    pub fn first_in_cycle(&self, output: &str, sequence: u32) -> bool {
        let mut last = self.0.lock().unwrap();
        if matches!(&*last, Some((name, seq)) if name == output && *seq == sequence) {
            return false;
        }
        *last = Some((output.to_string(), sequence));
        true
    }
}

/// The current frame cycle of `output`.
pub fn frame_sequence(output: &Output) -> u32 {
    output
        .user_data()
        .get_or_insert_threadsafe(FrameSequence::default)
        .0
        .load(Ordering::Relaxed)
}

/// Start the next frame cycle of `output`: every surface may be sent a callback again.
pub fn advance_frame_sequence(output: &Output) {
    output
        .user_data()
        .get_or_insert_threadsafe(FrameSequence::default)
        .0
        .fetch_add(1, Ordering::Relaxed);
}

impl JffState {
    /// Surfaces drawn on `output` that are neither windows nor layer surfaces: the lock surface,
    /// the cursor a client drew, the drag icon and the candidate windows of an input method.
    /// They wait for frame callbacks like any other surface, or an animated one stalls.
    pub fn extra_surfaces(&self, output: &Output) -> Vec<WlSurface> {
        let rect = output_rect(output);
        let mut surfaces: Vec<WlSurface> = self.session_lock.surfaces_on(output).cloned().collect();
        // The cursor and the drag icon are drawn on every monitor the pointer is near.
        let near = self.seat.get_pointer().is_some_and(|pointer| {
            let at = pointer.current_location();
            layout::contains(layout::grow(rect, CURSOR_MARGIN), (at.x, at.y))
        });
        if near {
            surfaces.extend(self.cursor.client_surface().cloned());
            surfaces.extend(self.dnd_icon.iter().filter(|icon| icon.alive()).cloned());
        }
        // Not drawn here, but on the phone of the player.
        surfaces.extend(self.player_cursor_surfaces(rect));
        // Not drawn while the session is locked.
        if !self.session_locked() {
            surfaces.extend(self.xdg_pip.surfaces_on(rect));
            for entry in self.desk.top_down() {
                let (Some(toplevel), size) =
                    (entry.window.toplevel(), entry.window.geometry().size)
                else {
                    continue;
                };
                let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
                if layout::intersects(area, rect) {
                    surfaces.extend(self.xdg_overlays.surfaces_of(toplevel.wl_surface()));
                }
            }
            let placed = crate::protocol::text_input::place_input_popups(
                &self.text_input,
                &self.desk,
                &self.outputs,
            );
            surfaces.extend(crate::protocol::text_input::input_popup_surfaces(
                &placed, rect,
            ));
        }
        surfaces
    }

    /// Something on screen changes by itself, without any event to ask for the frame: the
    /// monitor keeps redrawing at the refresh rate while this is true.
    ///
    /// Deliberately generous: a false positive costs frames, a false negative freezes an
    /// animation halfway.
    pub fn animations_ongoing(&mut self, output: &Output) -> bool {
        // slides, the carried thumbnail and the selection ring run on the wall clock
        if self.overview.is_some() {
            crate::zone!("moving: overview");
            return true;
        }
        // workspaces sliding along with the fingers or settling after them
        if self.ws_slide.is_some() {
            crate::zone!("moving: workspace slide");
            return true;
        }
        // the number of the workspace, until it has faded
        if self.ws_pill.is_shown() {
            crate::zone!("moving: workspace number");
            self.ws_pill.expire(Instant::now());
            return true;
        }
        // tiled windows gliding to their new place
        if self.tile_anim.active(Instant::now()) {
            crate::zone!("moving: tiles");
            return true;
        }
        // the highlight of a tab strip sliding to another tab
        if self.tab_strips.animating(Instant::now()) {
            crate::zone!("moving: tab highlight");
            return true;
        }
        // fading windows that were closed, toasts (they fade and expire while drawn)
        if !self.closing.is_empty() || !self.osd.is_empty() {
            crate::zone!("moving: closing or toast");
            // Behind a fullscreen game they are not drawn, but their time is up all the same.
            // The frame asked for here is the first one without them.
            let (_, close) = self.config.window_animation_times();
            crate::feature::window_anim::drop_finished(&mut self.closing, close, Instant::now());
            self.osd.expire(Instant::now());
            return true;
        }
        if self.cursor.is_animated() {
            crate::zone!("moving: cursor");
            return true;
        }
        // the screen zooming in or out
        if self.zoom_animating() {
            crate::zone!("moving: zoom");
            return true;
        }
        // the borders of a window being carried run on their own clock
        if self.tile_carry.as_ref().is_some_and(|carry| carry.shown) {
            crate::zone!("moving: carried tile");
            return true;
        }
        let now = Instant::now();
        if crate::render::effects::border::animating(now) {
            crate::zone!("moving: border");
            return true;
        }
        let clock = self.start_time.elapsed();
        // a window held to a frame rate has a callback waiting: its monitor keeps cycling so
        // the cycle that lets it through comes (nothing else would ask for one)
        let rect = output_rect(output);
        if self.desk.top_down().any(|entry| {
            let size = entry.window.geometry().size;
            entry.fps_limit.is_some()
                && entry.fps_gate.wants_cycles(clock)
                && layout::intersects((entry.pos.0, entry.pos.1, size.w, size.h), rect)
        }) {
            crate::zone!("moving: fps limit");
            return true;
        }
        if self.config.window_animations() {
            let (open, _) = self.config.window_animation_times();
            if self.desk.top_down().any(|entry| {
                entry
                    .shown
                    .is_some_and(|at| now.saturating_duration_since(at) < open)
            }) {
                crate::zone!("moving: opening");
                return true;
            }
        }
        let timed = self.commit_timers_in_use();
        if timed {
            crate::zone!("moving: timed commit");
        }
        timed
    }
}
