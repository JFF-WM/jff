//! A finger as a mouse, for apps without touch: a tap clicks, a drag scrolls, a long press is a
//! right click, and a tap followed by a drag holds the left button (to select text).

use std::time::{Duration, Instant};

/// A finger that travels further, in px, is a drag.
const SLOP: f64 = 10.0;
/// How long a finger rests for a right click.
pub const LONG_PRESS: Duration = Duration::from_millis(500);
/// A finger that lands again this soon after a tap, and this near (px), holds the button.
const AGAIN: Duration = Duration::from_millis(300);
const AGAIN_REACH: f64 = 24.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Off,
    /// Down, not known yet for what.
    Waiting,
    Scroll {
        across: bool,
    },
    /// The button is held.
    Pressed,
    /// The right click was sent, the rest of the touch does nothing.
    Done,
}

/// What a move of the finger is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Moved {
    Nothing,
    /// The mouse goes along.
    Pointer,
    /// The content goes along, by this much.
    Scroll(f64, f64),
}

/// What the lift is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifted {
    Nothing,
    Click,
    ScrollEnd { across: bool },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TouchMouse {
    mode: Mode,
    from: (f64, f64),
    last: (f64, f64),
    since: Option<Instant>,
    strayed: bool,
    tapped: Option<(Instant, (f64, f64))>,
}

fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl TouchMouse {
    /// The finger landed. `direct`: the button goes down at once. Returns whether it does.
    pub fn down(&mut self, at: (f64, f64), direct: bool, now: Instant) -> bool {
        let again = self.tapped.take().is_some_and(|(when, tap)| {
            now.saturating_duration_since(when) <= AGAIN && apart(tap, at) <= AGAIN_REACH
        });
        let press = direct || again;
        *self = Self {
            mode: if press { Mode::Pressed } else { Mode::Waiting },
            from: at,
            last: at,
            since: Some(now),
            strayed: false,
            tapped: None,
        };
        press
    }

    pub fn moved(&mut self, to: (f64, f64)) -> Moved {
        let by = (to.0 - self.last.0, to.1 - self.last.1);
        self.strayed |= apart(self.from, to) > SLOP;
        match self.mode {
            Mode::Off | Mode::Done => Moved::Nothing,
            Mode::Pressed => Moved::Pointer,
            Mode::Waiting => {
                if self.strayed {
                    let (dx, dy) = (to.0 - self.from.0, to.1 - self.from.1);
                    self.mode = Mode::Scroll {
                        across: dx.abs() > dy.abs(),
                    };
                    // From here on, or the content would jump by the slop.
                    self.last = to;
                }
                Moved::Nothing
            }
            Mode::Scroll { across } => {
                self.last = to;
                if across {
                    Moved::Scroll(by.0, 0.0)
                } else {
                    Moved::Scroll(0.0, by.1)
                }
            }
        }
    }

    /// The finger rested for [`LONG_PRESS`]? Then it is a right click, once.
    pub fn long_press(&mut self, now: Instant) -> bool {
        let is = self.mode == Mode::Waiting && self.rested(now);
        if is {
            self.mode = Mode::Done;
        }
        is
    }

    /// Whether the finger has not moved for that long, whatever it does.
    pub fn rested(&self, now: Instant) -> bool {
        !self.strayed
            && self
                .since
                .is_some_and(|since| now.saturating_duration_since(since) >= LONG_PRESS)
    }

    pub fn up(&mut self, now: Instant) -> Lifted {
        let at = self.from;
        self.since = None;
        match std::mem::take(&mut self.mode) {
            Mode::Waiting => {
                self.tapped = Some((now, at));
                Lifted::Click
            }
            Mode::Scroll { across } => Lifted::ScrollEnd { across },
            Mode::Off | Mode::Pressed | Mode::Done => Lifted::Nothing,
        }
    }

    /// The finger is gone without a lift, or something else took it. A click is not owed.
    pub fn cancel(&mut self) -> Lifted {
        let lifted = match self.mode {
            Mode::Scroll { across } => Lifted::ScrollEnd { across },
            _ => Lifted::Nothing,
        };
        *self = Self {
            tapped: self.tapped,
            ..Self::default()
        };
        lifted
    }
}
