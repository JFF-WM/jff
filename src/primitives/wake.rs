//! Whether the machine has just come back from suspend, so that the press of the power button
//! that woke it does not suspend it again.
//!
//! `CLOCK_BOOTTIME` counts the time asleep and `CLOCK_MONOTONIC` does not, so the distance
//! between them grows with every suspend.

use std::time::{Duration, Instant};

/// How long after waking up the power button still counts as what woke the machine.
const GRACE: Duration = Duration::from_secs(3);
/// The two clocks are not read at the same moment.
const JITTER: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, Default)]
pub struct Wake {
    asleep: Option<Duration>,
    woke: Option<Instant>,
}

impl Wake {
    /// The machine has been asleep for `asleep` in all.
    pub fn look(&mut self, asleep: Duration, now: Instant) {
        if self.asleep.is_some_and(|last| asleep > last + JITTER) {
            self.woke = Some(now);
        }
        self.asleep = Some(self.asleep.map_or(asleep, |last| last.max(asleep)));
    }

    pub fn just_woke(&self, now: Instant) -> bool {
        self.woke
            .is_some_and(|woke| now.saturating_duration_since(woke) < GRACE)
    }
}
