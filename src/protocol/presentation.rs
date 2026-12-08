//! wp_presentation: tells clients when their frames actually reached the screen, so video players
//! and games can keep audio and video in sync and pace themselves.
//!
//! The flow, for both backends: a client asks for feedback with `wp_presentation.feedback`
//! before a `wl_surface.commit`. When jff draws a frame it collects the feedback of every
//! surface shown in it (`take_feedback`). Once the frame is on the screen, the feedback is
//! answered with `presented`: on the TTY backend at the vblank that showed it, with the kernel's
//! timestamp, on winit right after submitting, since the host window system gives no timestamps.
//!
//! wp_fifo_v1 rides on the same moments: a client's `set_barrier` clears once the frame it was
//! committed with is on screen (`JffState::release_fifo_barriers`), which lets its next
//! `wait_barrier` commit apply. One new frame per refresh, no busy loop.
//!
//! wp_commit_timing_v1 is the other direction: a client can ask for a commit to show up no
//! earlier than some time. Before each frame is drawn, the commits due by the time that frame
//! will be on screen are let through (`JffState::release_commit_timers`).
//!
//! A feedback dropped without an answer (the client left, the frame was never shown) is reported
//! as discarded by Smithay.

use std::collections::HashMap;
use std::time::Duration;

use smithay::backend::renderer::element::RenderElementStates;
use smithay::desktop::layer_map_for_output;
use smithay::desktop::utils::{
    surface_presentation_feedback_flags_from_states, OutputPresentationFeedback,
};
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{Clock, Monotonic, Time};
use smithay::wayland::commit_timing::CommitTimerBarrierStateUserData;
use smithay::wayland::compositor::{with_states, CompositorHandler, SurfaceData};
use smithay::wayland::drm_syncobj::DrmSyncobjCachedState;
use smithay::wayland::fifo::FifoBarrierCachedState;

use crate::desk::Desk;
use crate::feature::outputs::output_rect;
use crate::primitives::layout;
use crate::primitives::stats::ClientSync;

/// The presentation clock (`CLOCK_MONOTONIC`) right now. Timestamps given to clients are on this
/// clock.
pub fn monotonic_now() -> Duration {
    Duration::from(Clock::<Monotonic>::new().now())
}

/// Time between two refreshes of `output`, or `None` when it has no mode.
pub fn refresh_interval(output: &Output) -> Option<Duration> {
    let mhz = output.current_mode()?.refresh;
    (mhz > 0).then(|| Duration::from_nanos(1_000_000_000_000 / mhz as u64))
}

/// Collect the feedback requests of everything shown on `output` in the frame that was just
/// rendered (`states` is what the renderer reports for it). Windows on other monitors and on
/// hidden workspaces keep their requests until they're shown.
pub fn take_feedback(
    desk: &Desk<Window>,
    output: &Output,
    states: &RenderElementStates,
) -> OutputPresentationFeedback {
    take_feedback_with(desk, output, &[], states)
}

/// [`take_feedback`], with what the output views in `hosted` showed in the same frame: their
/// windows and layers are presented on `output`, with the monitor's vblank.
pub fn take_feedback_with(
    desk: &Desk<Window>,
    output: &Output,
    hosted: &[Output],
    states: &RenderElementStates,
) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    let rects: Vec<layout::Rect> = std::iter::once(output)
        .chain(hosted)
        .map(output_rect)
        .collect();

    for entry in desk.top_down() {
        let size = entry.window.geometry().size;
        let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
        if !rects.iter().any(|rect| layout::intersects(area, *rect)) {
            continue;
        }
        entry.window.take_presentation_feedback(
            &mut feedback,
            |_, _| Some(output.clone()),
            |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
        );
    }

    for source in std::iter::once(output).chain(hosted) {
        for layer in layer_map_for_output(source).layers() {
            layer.take_presentation_feedback(
                &mut feedback,
                |_, _| Some(output.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
            );
        }
    }

    feedback
}

impl crate::state::JffState {
    /// Call `f` for every surface shown on `output` (windows with their subsurfaces, and the
    /// monitor's layer-shell surfaces). Windows on other monitors and on hidden workspaces are
    /// skipped: they keep their barriers and timers until they're shown.
    fn for_each_shown_surface(&self, output: &Output, f: impl FnMut(&WlSurface, &SurfaceData)) {
        self.for_each_shown_tree(output, |_| true, f);
    }

    /// [`JffState::for_each_shown_surface`], but only the trees whose root surface `wanted`
    /// says yes to. Walking a tree locks every surface in it, so a caller that can tell from the
    /// root alone that nothing in the tree is of interest saves the walk.
    fn for_each_shown_tree(
        &self,
        output: &Output,
        wanted: impl Fn(&WlSurface) -> bool,
        mut f: impl FnMut(&WlSurface, &SurfaceData),
    ) {
        let rect = output_rect(output);
        for entry in self.desk.top_down() {
            let size = entry.window.geometry().size;
            let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
            if !layout::intersects(area, rect) {
                continue;
            }
            // A window without a toplevel is always walked: there is no root to ask about.
            if entry
                .window
                .toplevel()
                .is_some_and(|toplevel| !wanted(toplevel.wl_surface()))
            {
                continue;
            }
            entry
                .window
                .with_surfaces(|surface, states| f(surface, states));
        }
        for layer in layer_map_for_output(output).layers() {
            if !wanted(layer.wl_surface()) {
                continue;
            }
            layer.with_surfaces(|surface, states| f(surface, states));
        }
    }

    /// Smithay only re-checks a client's blocked commits when told a blocker was cleared, so
    /// after signaling barriers or timers, every affected client has to be told.
    fn blockers_cleared(&mut self, clients: HashMap<ClientId, Client>) {
        let dh = self.display_handle.clone();
        for client in clients.into_values() {
            self.client_compositor_state(&client)
                .blocker_cleared(self, &dh);
        }
    }

    /// Whether a surface shown on any monitor belongs to a client that uses wp_commit_timing_v1.
    /// Its timed commits are released only when a frame is drawn, so the monitor has to keep
    /// drawing while one may be waiting. (Smithay's `CommitTimerBarrierState` may be able to
    /// say when the next one is due, which would be more precise, but I did not verify it.)
    pub(crate) fn commit_timers_in_use(&self) -> bool {
        let mut pending = false;
        for output in &self.outputs {
            if pending {
                break;
            }
            self.for_each_shown_surface(output, |_, states| {
                if pending {
                    return;
                }
                // Only a timed commit that is still waiting needs the monitor to keep drawing:
                // a client that merely *can* use commit timing (a video at 24 fps on a 144 Hz
                // monitor) no longer pins the monitor at its full refresh rate.
                if let Some(timer) = states.data_map.get::<CommitTimerBarrierStateUserData>() {
                    pending = timer.lock().unwrap().next_deadline().is_some();
                }
            });
        }
        pending
    }

    /// Clear the wp_fifo_v1 barriers of everything shown on `output`, so the commits waiting on
    /// them (`wait_barrier`) can apply. Call it when a frame reaches the screen: at the vblank
    /// on the TTY backend, right after submitting with winit, and on TTY also when a redraw
    /// found nothing new to show (the committed content is already on screen).
    pub fn release_fifo_barriers(&mut self, output: &Output) {
        let mut clients: HashMap<ClientId, Client> = HashMap::new();
        // A barrier only exists in a tree that `note_fifo_commit` saw it in.
        self.for_each_shown_tree(output, uses_fifo, |surface, states| {
            if signal_fifo_barrier(states) {
                if let Some(client) = surface.client() {
                    clients.insert(client.id(), client);
                }
            }
        });
        self.blockers_cleared(clients);
    }

    /// wp_commit_timing_v1: let the commits whose target time has come apply. A client can ask
    /// for a commit to show up no earlier than some time, `frame_target` is when the frame about
    /// to be drawn on `output` will reach the screen, so every commit due by then applies now
    /// and is part of that frame. Call before drawing.
    pub fn release_commit_timers(&mut self, output: &Output, frame_target: Duration) {
        let mut clients: HashMap<ClientId, Client> = HashMap::new();
        self.for_each_shown_surface(output, |surface, states| {
            let Some(timer) = states.data_map.get::<CommitTimerBarrierStateUserData>() else {
                return; // this client never asked for a timed commit
            };
            timer
                .lock()
                .unwrap()
                .signal_until(Time::<Monotonic>::from(frame_target));
            if let Some(client) = surface.client() {
                clients.insert(client.id(), client);
            }
        });
        self.blockers_cleared(clients);
    }
}

/// Set on a surface the first time a fifo barrier of it is released: it uses wp_fifo_v1.
/// (The barrier itself is gone once released, so this is what remembers it.)
struct FifoSeen;

/// Set on the root of a surface tree once a barrier has been seen on one of its surfaces, see
/// [`note_fifo_commit`]. Most trees never get one, and the per-frame release skips those.
struct FifoTree;

/// Whether a barrier has ever been seen in the tree of `root`.
fn uses_fifo(root: &WlSurface) -> bool {
    with_states(root, |states| states.data_map.get::<FifoTree>().is_some())
}

/// A commit of `surface`, in the tree of `root`, was applied. A barrier reaches the current
/// state of a surface only through such a commit, so noting it here means every tree that can
/// hold a barrier is marked before [`JffState::release_fifo_barriers`] has to look for it.
pub fn note_fifo_commit(surface: &WlSurface, root: &WlSurface) {
    let has_barrier = with_states(surface, |states| {
        states
            .cached_state
            .get::<FifoBarrierCachedState>()
            .current()
            .barrier
            .is_some()
    });
    if has_barrier {
        with_states(root, |states| {
            states.data_map.insert_if_missing_threadsafe(|| FifoTree);
        });
    }
}

/// Which of wp_fifo_v1, wp_commit_timing_v1 and wp_linux_drm_syncobj_v1 `surface` uses, for the
/// stats overlay. Explicit sync is judged by the last commit having an acquire point, the other
/// two by what the surface has shown of them so far: a fifo barrier set or released, a commit
/// timer made. Only the surface itself is looked at, not its subsurfaces.
pub fn surface_sync_use(surface: &WlSurface) -> ClientSync {
    with_states(surface, |states| ClientSync {
        fifo: states.data_map.get::<FifoSeen>().is_some()
            || states
                .cached_state
                .get::<FifoBarrierCachedState>()
                .current()
                .barrier
                .is_some(),
        commit_timing: states
            .data_map
            .get::<CommitTimerBarrierStateUserData>()
            .is_some(),
        explicit_sync: states
            .cached_state
            .get::<DrmSyncobjCachedState>()
            .current()
            .acquire_point
            .is_some(),
    })
}

/// Signal the barrier a surface set with its last commit. True when there was one.
fn signal_fifo_barrier(states: &SurfaceData) -> bool {
    let mut cached = states.cached_state.get::<FifoBarrierCachedState>();
    match cached.current().barrier.take() {
        Some(barrier) => {
            states.data_map.insert_if_missing_threadsafe(|| FifoSeen);
            tracing::trace!("fifo barrier released");
            barrier.signal();
            true
        }
        None => false,
    }
}
