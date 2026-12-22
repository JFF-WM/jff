//! How late a frame can be drawn and still make its vblank (`late-render`). The later it is
//! drawn, the newer the input and the client frames in it.
//!
//! Drawing starts the time the slowest recent frame took before the vblank, plus some room. A
//! frame that comes too late adds to that room and turns the waiting off for a while.

use std::collections::VecDeque;
use std::time::Duration;

/// Frames whose cost is remembered.
const WINDOW: usize = 120;
/// Frames measured before the first one is held back.
const WARM_UP: usize = 20;
/// Room for a timer that fires late and a kernel that wants the frame early.
const ROOM: Duration = Duration::from_micros(1500);
/// What a late frame adds to the room.
const PENALTY: Duration = Duration::from_millis(1);
/// Frames drawn right away after a late one.
const REST: u32 = 120;
/// Frames in time that take back half of the added room.
const FORGIVE: u32 = 1000;
/// The clocks of the monitor and the machine drift apart: a vblank longer ago says nothing exact
/// about the next one.
const FRESH: Duration = Duration::from_millis(500);
/// Waiting less than this is not worth a timer.
const WORTH: Duration = Duration::from_millis(1);

/// The clock of a monitor.
#[derive(Clone, Copy, Debug)]
pub struct Cycle {
    pub last_vblank: Duration,
    pub refresh: Duration,
    /// The part of the refresh with no picture. The kernel takes a frame before it starts, and
    /// the time stamp of a vblank is its end.
    pub blank: Duration,
}

#[derive(Debug, Default)]
pub struct LateRender {
    costs: VecDeque<Duration>,
    extra: Duration,
    rest: u32,
    in_time: u32,
}

impl LateRender {
    /// A frame took `cost` from the moment it should have been started to the GPU being done.
    pub fn note_cost(&mut self, cost: Duration) {
        if self.costs.len() == WINDOW {
            self.costs.pop_front();
        }
        self.costs.push_back(cost);
    }

    /// A frame that was held back reached the screen, `late` when it missed its vblank.
    pub fn note_held(&mut self, late: bool) {
        if late {
            self.extra += PENALTY;
            self.rest = REST;
            self.in_time = 0;
            return;
        }
        self.in_time += 1;
        if self.in_time >= FORGIVE {
            self.in_time = 0;
            self.extra /= 2;
        }
    }

    /// A frame that was not held back went out.
    pub fn note_plain(&mut self) {
        self.rest = self.rest.saturating_sub(1);
    }

    /// When to start the next frame, `None` for right away.
    pub fn start_at(&self, cycle: Cycle, now: Duration) -> Option<Duration> {
        if self.rest > 0 || self.costs.len() < WARM_UP {
            return None;
        }
        if now.saturating_sub(cycle.last_vblank) > FRESH {
            return None;
        }
        let lead = *self.costs.iter().max()? + cycle.blank + ROOM + self.extra;
        let target =
            super::frame_clock::next_presentation_time(Some(cycle.last_vblank), cycle.refresh, now);
        let start = target.checked_sub(lead)?;
        (start > now + WORTH).then_some(start)
    }
}
