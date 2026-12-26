//! When a fullscreen game with vsync gets its next turn to draw (`vrr-low-latency`).
//!
//! A game that draws at the full refresh rate is always one frame ahead: its new frame waits for
//! the one before to be shown, which costs a whole refresh of input lag. With VRR the monitor
//! waits for the game instead, as long as the game is a little slower than the monitor. So its
//! turns come a little further apart than the refreshes, and the frame that waits is gone after
//! a moment.

use std::time::Duration;

/// How much longer than a refresh a turn is, in percent: 165 Hz gives 161.8 fps.
const SLOWER: u32 = 2;

#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    Now,
    At(Duration),
}

/// The turns of the game on one monitor.
#[derive(Debug, Default)]
pub struct FramePace {
    due: Option<Duration>,
}

impl FramePace {
    /// The game waits for its turn at `now`. `Now` counts as taken.
    pub fn ask(&mut self, now: Duration, refresh: Duration) -> Turn {
        let turn = refresh * (100 + SLOWER) / 100;
        match self.due {
            // further away than a turn can be: the refresh rate changed
            Some(due) if now < due && due - now <= turn => Turn::At(due),
            Some(due) => {
                let next = due + turn;
                // A whole turn late or more: the game is slower than the monitor.
                self.due = Some(if next <= now || next > now + turn {
                    now + turn
                } else {
                    next
                });
                Turn::Now
            }
            None => {
                self.due = Some(now + turn);
                Turn::Now
            }
        }
    }

    pub fn reset(&mut self) {
        self.due = None;
    }
}
