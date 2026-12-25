//! Hands `primitives/hwga_frames.rs` what it counts: input events and the commits of each app.

use std::time::{Duration, Instant};

use smithay::backend::input::{Event, InputBackend, InputEvent};
use smithay::backend::renderer::utils::{with_renderer_surface_state, CommitCounter};
use smithay::backend::renderer::{buffer_type, BufferType};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;

use crate::primitives::{hwga, hwga_frames};
use crate::protocol::presentation::monotonic_now;
use crate::state::ClientState;

/// A key, a button, the pointer or a finger did something. Its time is on the monotonic clock,
/// as libinput gives it.
pub fn note_event<B: InputBackend>(event: &InputEvent<B>) {
    if !hwga::is_on() {
        return;
    }
    let at = match event {
        InputEvent::Keyboard { event } => event.time(),
        InputEvent::PointerMotion { event } => event.time(),
        InputEvent::PointerMotionAbsolute { event } => event.time(),
        InputEvent::PointerButton { event } => event.time(),
        InputEvent::PointerAxis { event } => event.time(),
        InputEvent::TouchDown { event } => event.time(),
        InputEvent::TouchMotion { event } => event.time(),
        InputEvent::TouchUp { event } => event.time(),
        _ => return,
    };
    hwga_frames::input(Duration::from_micros(at.micros()), monotonic_now());
}

/// A commit that is being taken in.
pub struct Commit {
    started: Instant,
    /// What the surface showed before.
    before: Option<CommitCounter>,
}

impl Commit {
    /// `None` while hwga is off.
    pub fn begin(surface: &WlSurface) -> Option<Self> {
        hwga::is_on().then(|| Self {
            started: Instant::now(),
            before: with_renderer_surface_state(surface, |state| state.current_commit()),
        })
    }

    pub fn done(self, surface: &WlSurface) {
        let time = self.started.elapsed();
        let Some(client) = surface.client() else {
            return;
        };
        let name = client
            .get_data::<ClientState>()
            .and_then(|state| state.process.as_deref())
            .unwrap_or("?");
        hwga_frames::app(name, time, self.copied(surface));
    }

    /// The bytes of a picture in shared memory that changed: they go to the GPU by a copy.
    fn copied(&self, surface: &WlSurface) -> u64 {
        with_renderer_surface_state(surface, |state| {
            let in_memory = state
                .buffer()
                .is_some_and(|buffer| matches!(buffer_type(buffer), Some(BufferType::Shm)));
            if !in_memory || self.before == Some(state.current_commit()) {
                return 0;
            }
            state
                .damage_since(self.before)
                .iter()
                .map(|area| area.size.w.max(0) as u64 * area.size.h.max(0) as u64 * 4)
                .sum()
        })
        .unwrap_or(0)
    }
}
