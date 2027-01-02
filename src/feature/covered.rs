//! Windows that are fully behind others, a maximized one say. They go on drawing, but not for
//! every refresh of a monitor that shows nothing of it: their frame callbacks come from a slow
//! timer. Behind a fullscreen window there are none at all, see `send_frame_callbacks`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::desktop::Window;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};

use crate::app::winit::waits_for_callback;
use crate::desk::{Entry, WindowId};
use crate::feature::outputs::output_rect;
use crate::primitives::alpha;
use crate::primitives::layout::{self, Rect};
use crate::render::effects::surface_alpha::window_multiplier;
use crate::state::JffState;

/// How often a covered window may draw.
const EVERY: Duration = Duration::from_millis(100);

/// Whether the timer for the covered windows runs.
#[derive(Default)]
pub struct CoveredTimer(AtomicBool);

fn rectangle(rect: Rect) -> Rectangle<i32, Logical> {
    Rectangle::new((rect.0, rect.1).into(), (rect.2, rect.3).into())
}

/// Whether nothing of `area` shows on the monitor `rect` with `solid` in front of it.
pub fn is_covered(area: Rect, rect: Rect, solid: &[Rectangle<i32, Logical>]) -> bool {
    let Some(shown) = rectangle(area).intersection(rectangle(rect)) else {
        return false;
    };
    !solid.is_empty() && shown.subtract_rects(solid.iter().copied()).is_empty()
}

fn area_of(entry: &Entry<Window>) -> Rect {
    let size = entry.window.geometry().size;
    (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1))
}

/// Add what of `entry` can't be seen through to `solid`.
fn add_solid(entry: &Entry<Window>, solid: &mut Vec<Rectangle<i32, Logical>>) {
    let see_through = entry.opacity < 1.0
        || entry.view.is_some()
        || entry
            .csd
            .is_some_and(|csd| csd.opacity.is_some_and(|opacity| opacity < 1.0))
        || !alpha::is_opaque(window_multiplier(&entry.window));
    let Some(toplevel) = entry.window.toplevel().filter(|_| !see_through) else {
        return;
    };
    let origin = Point::<i32, Logical>::from(entry.pos) - entry.window.geometry().loc;
    with_surface_tree_downward(
        toplevel.wl_surface(),
        origin,
        |_, states, at| {
            let view = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().unwrap().view());
            match view {
                Some(view) => TraversalAction::DoChildren(*at + view.offset),
                None => TraversalAction::SkipChildren,
            }
        },
        |_, states, at| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return;
            };
            let data = data.lock().unwrap();
            if let (Some(view), Some(regions)) = (data.view(), data.opaque_regions()) {
                solid.extend(regions.iter().map(|region| {
                    let mut region = *region;
                    region.loc += *at + view.offset;
                    region
                }));
            }
        },
        |_, _, _| true,
    );
}

impl JffState {
    /// Whether a window is streamed or captured.
    fn shares_windows(&self) -> bool {
        self.window_streams.watch_windows() || self.captures_windows()
    }

    /// Whether the lock screen hides the windows and panels, and nobody else looks at them.
    pub(crate) fn hidden_by_lock(&self) -> bool {
        self.session_locked() && !self.shares_windows()
    }

    /// The windows on the monitor `rect` that others cover.
    pub(crate) fn covered_windows(&self, rect: Rect) -> Vec<WindowId> {
        // The overview shows them all, and one that is shared has to keep up.
        if self.overview.is_some() || self.shares_windows() {
            return Vec::new();
        }
        let (open, _) = self.config.window_animation_times();
        let now = Instant::now();
        let mut covered = Vec::new();
        let mut solid = Vec::new();
        let mut above: Option<&Entry<Window>> = None;
        for entry in self.desk.top_down() {
            let area = area_of(entry);
            if !layout::intersects(area, rect) {
                continue;
            }
            if let Some(above) = above.replace(entry) {
                // One that fades in does not hide anything yet.
                let fades = above
                    .shown
                    .is_some_and(|at| now.saturating_duration_since(at) < open);
                if !fades {
                    add_solid(above, &mut solid);
                }
            }
            if is_covered(area, rect, &solid) {
                covered.push(entry.id);
                // What it hides is hidden already.
                above = None;
            }
        }
        covered
    }

    /// Start the timer that lets covered windows draw, unless it runs.
    pub(crate) fn arm_covered_timer(&self) {
        if self.covered_timer.0.swap(true, Ordering::Relaxed) {
            return;
        }
        let timer = Timer::from_duration(EVERY);
        if let Err(err) = self.loop_handle.insert_source(timer, |_, _, state| {
            if state.draw_covered_windows() {
                return TimeoutAction::ToDuration(EVERY);
            }
            state.covered_timer.0.store(false, Ordering::Relaxed);
            TimeoutAction::Drop
        }) {
            self.covered_timer.0.store(false, Ordering::Relaxed);
            tracing::warn!("no timer for the covered windows: {err}");
        }
    }

    /// Send the covered windows their frame callbacks. False when none waits for one.
    fn draw_covered_windows(&self) -> bool {
        if self.hidden_by_lock() {
            return false;
        }
        let time = self.start_time.elapsed();
        let mut sent = false;
        for output in self
            .outputs
            .iter()
            .filter(|output| self.output_seen(output))
        {
            let covered = self.covered_windows(output_rect(output));
            for entry in self.desk.top_down().filter(|e| covered.contains(&e.id)) {
                if !waits_for_callback(&entry.window) {
                    continue;
                }
                sent = true;
                if entry
                    .fps_limit
                    .is_none_or(|hz| entry.fps_gate.admit(time, hz))
                {
                    entry
                        .window
                        .send_frame(output, time, Some(Duration::ZERO), |_, _| {
                            Some(output.clone())
                        });
                }
            }
        }
        sent
    }
}
