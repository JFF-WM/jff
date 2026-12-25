//! `content-frame-rate "auto"` of a `window-rule`: the content frame rate of a window is measured
//! from the timing of its commits that carry a new buffer (the signal of the stats overlay's
//! client rate), kept per surface of the window's tree so a page redrawing at the monitor's rate
//! does not hide the video subsurface, only for windows a rule opted in. The result goes to the
//! surface (`protocol::content_frame_rate::set_auto_rate`) and `sync_frame_rate` picks it up,
//! a rate the client states itself always wins there. Windows without the rule keep nothing.
//!
//! Detection and hold times are in `primitives::rate_detect`. A 500 ms timer polls it while some
//! tracked window is fullscreen and covering a monitor or still holds state, and stops after.

use std::collections::HashMap;
use std::time::Duration;

use smithay::backend::renderer::utils::{with_renderer_surface_state, CommitCounter};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;

use crate::primitives::rate_detect::RateDetector;
use crate::state::JffState;

const POLL: Duration = Duration::from_millis(500);
/// Surfaces of one tree remembered for the new-buffer test.
const MAX_SURFACES: usize = 64;

struct Track {
    root: WlSurface,
    detector: RateDetector,
    commits: HashMap<u32, CommitCounter>,
}

/// The windows whose rule asks for detection, by the protocol id of their root surface.
#[derive(Default)]
pub struct AutoRate {
    tracks: HashMap<u32, Track>,
    timer_armed: bool,
}

impl JffState {
    /// Start timing the commits of the window of `root`. Safe to call again.
    pub fn auto_rate_track(&mut self, root: &WlSurface) {
        self.auto_rate
            .tracks
            .entry(root.id().protocol_id())
            .or_insert_with(|| Track {
                root: root.clone(),
                detector: RateDetector::default(),
                commits: HashMap::new(),
            });
    }

    /// Called by every commit. One check when no window has the rule.
    #[inline]
    pub fn auto_rate_commit(&mut self, surface: &WlSurface, root: &WlSurface) {
        let Some(track) = self.auto_rate.tracks.get_mut(&root.id().protocol_id()) else {
            return;
        };
        let Some(current) = with_renderer_surface_state(surface, |state| state.current_commit())
        else {
            return;
        };
        if track.commits.len() > MAX_SURFACES {
            track.commits.clear();
        }
        if track.commits.insert(surface.id().protocol_id(), current) == Some(current) {
            return;
        }
        track.detector.push(
            surface.id().protocol_id(),
            crate::protocol::presentation::monotonic_now(),
        );
        self.arm_auto_rate_timer();
    }

    fn arm_auto_rate_timer(&mut self) {
        if self.auto_rate.timer_armed {
            return;
        }
        self.auto_rate.timer_armed = true;
        let armed = self
            .loop_handle
            .insert_source(Timer::from_duration(POLL), |_, _, state| {
                if state.auto_rate_poll() {
                    TimeoutAction::ToDuration(POLL)
                } else {
                    state.auto_rate.timer_armed = false;
                    TimeoutAction::Drop
                }
            });
        if armed.is_err() {
            self.auto_rate.timer_armed = false;
        }
    }

    /// Advance every detector. Returns whether the timer should keep running.
    fn auto_rate_poll(&mut self) -> bool {
        crate::zone!("auto_rate_poll");
        let now = crate::protocol::presentation::monotonic_now();
        let rects = self.output_rects();
        let ids: Vec<u32> = self.auto_rate.tracks.keys().copied().collect();
        let mut changed = false;
        let mut keep = false;
        for id in ids {
            let Some(root) = self.auto_rate.tracks.get(&id).map(|t| t.root.clone()) else {
                continue;
            };
            let mapped = self
                .desk
                .find_by(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
                .is_some();
            if !mapped || !root.is_alive() {
                self.auto_rate.tracks.remove(&id);
                continue;
            }
            let covering = rects.iter().any(|rect| {
                crate::protocol::layer_shell::fullscreen_surface(&self.desk, *rect).as_ref()
                    == Some(&root)
            });
            let live = covering && crate::protocol::content_frame_rate::frame_rate(&root).is_none();
            let Some(track) = self.auto_rate.tracks.get_mut(&id) else {
                continue;
            };
            let before = track.detector.published();
            let gave_up_before = track.detector.gave_up();
            let after = track.detector.poll(now, live);
            if track.detector.gave_up() && !gave_up_before {
                tracing::info!(
                    "content-frame-rate auto: the rate keeps changing, leaving the monitor at its own rate until the window is out of fullscreen"
                );
            }
            tracing::debug!(
                "content-frame-rate auto: root={id} covering={covering} live={live} measured={:?} published={after:?} surfaces(id,commits,hz)={:?}",
                track.detector.detect(now),
                track.detector.survey(now)
            );
            keep |= live || !track.detector.is_idle();
            if after != before {
                crate::protocol::content_frame_rate::set_auto_rate(&root, after);
                tracing::info!(
                    "content-frame-rate auto: {}",
                    after.map_or("released".to_string(), |r| format!(
                        "{}/{} fps",
                        r.num, r.den
                    ))
                );
                changed = true;
            }
        }
        if changed {
            self.queue_redraw_all();
        }
        keep
    }
}
