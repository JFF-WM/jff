//! The workspace slide that follows the fingers: three fingers sideways on the touchpad or a
//! touchscreen move the workspaces along with them, and on release the slide either finishes
//! with inertia or snaps back.
//!
//! The position is a fraction of the monitor width: `0.0` shows the workspace as it is, `0.4`
//! has pushed it 40% of the width to the right so the previous workspace shows on the left,
//! `-0.4` pushed it to the left so the next one shows on the right. Whichever workspace is not
//! the current one sits one width further out, at `pos - pos.signum()`.
//!
//! A swipe that is released and counts *commits*: the shown workspace changes right then and the
//! position is rewritten for the new one (`pos - side`), so the picture does not jump, and the
//! settle brings it to `0.0`. A swipe that does not count settles from where it is. Either way
//! the settle is a critically damped spring from the speed of the fingers, which is what gives
//! the inertia and never overshoots.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Touchpad distance, in pixels, that moves the workspaces by one monitor width.
pub const TRAVEL: f64 = 420.0;
/// Distance along either axis before a swipe is known to be sideways or vertical.
const LOCK_SLOP: f64 = 12.0;
/// How far ahead, in seconds, the release looks along the speed of the fingers.
const PROJECTION: f64 = 0.18;
/// How much of the width the projected position needs to have moved to commit.
const COMMIT: f64 = 0.5;
/// The same on a touchscreen, where the picture goes only as far as the fingers.
const TOUCH_COMMIT: f64 = 0.12;
/// The fastest the fingers count as moving, in widths per second.
const MAX_SPEED: f64 = 6.0;
/// Fingers that rested this long before lifting have no speed.
const REST: Duration = Duration::from_millis(70);
/// The speed is taken from the moves of this long before the release.
const WINDOW: Duration = Duration::from_millis(120);
/// Stiffness of the settle spring, 1/s: the slide is within 1% after about 0.4 s.
const OMEGA: f64 = 16.0;
/// The slide counts as arrived under this distance (in widths) and speed (widths per second).
const ARRIVED: f64 = 0.0015;
const ARRIVED_SPEED: f64 = 0.03;
/// Under this distance the shown workspace counts as nearly there.
const NEARLY: f64 = 0.05;
/// How far out, in widths, a key pressed again and again can put the new workspace.
const FAR: f64 = 2.0;

/// Which way a swipe turned out to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// What an [`AxisLock`] makes of the moves so far.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lock {
    /// Not far enough to tell.
    Undecided,
    /// A sideways swipe: move the slide by this much (what piled up while undecided included).
    Horizontal(f64),
    /// A vertical swipe, the discrete gestures (overview) take it from here.
    Vertical,
}

/// Decides, from the first moves of a swipe, whether it follows the fingers (sideways) or is
/// left to the discrete gestures (vertical).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AxisLock {
    dx: f64,
    dy: f64,
    axis: Option<Axis>,
}

impl AxisLock {
    /// A new swipe begins.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The axis, once known.
    pub fn axis(&self) -> Option<Axis> {
        self.axis
    }

    /// The fingers moved by `dx`, `dy`.
    pub fn feed(&mut self, dx: f64, dy: f64) -> Lock {
        match self.axis {
            Some(Axis::Horizontal) => Lock::Horizontal(dx),
            Some(Axis::Vertical) => Lock::Vertical,
            None => {
                self.dx += dx;
                self.dy += dy;
                let (across, along) = (self.dx.abs(), self.dy.abs());
                if across.max(along) < LOCK_SLOP {
                    return Lock::Undecided;
                }
                if across >= along {
                    self.axis = Some(Axis::Horizontal);
                    Lock::Horizontal(self.dx)
                } else {
                    self.axis = Some(Axis::Vertical);
                    Lock::Vertical
                }
            }
        }
    }
}

/// Which neighbour a position shows: pushed right, the previous workspace, pushed left, the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Prev,
    Next,
}

impl Side {
    /// The side a position shows. At exactly `0.0` nothing of it shows, `Next` stands in.
    pub fn of(pos: f64) -> Self {
        if pos > 0.0 {
            Side::Prev
        } else {
            Side::Next
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Side::Prev => Side::Next,
            Side::Next => Side::Prev,
        }
    }

    fn sign(self) -> f64 {
        match self {
            Side::Prev => 1.0,
            Side::Next => -1.0,
        }
    }
}

/// What a release came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// The neighbour on this side becomes the shown workspace.
    Commit(Side),
    /// The slide goes back to where it was.
    Cancel,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Drag {
        pos: f64,
    },
    Settle {
        since: Instant,
        from: f64,
        speed: f64,
    },
}

/// The position of the slide, from the first finger down until it has come to rest.
#[derive(Clone, Debug)]
pub struct Motion {
    phase: Phase,
    commit: f64,
    /// Recent positions of the fingers, for their speed.
    samples: VecDeque<(Instant, f64)>,
}

impl Motion {
    /// Fingers went down at `now`, nothing moved yet.
    pub fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Drag { pos: 0.0 },
            commit: COMMIT,
            samples: VecDeque::from([(now, 0.0)]),
        }
    }

    /// [`Motion::new`] for fingers on a touchscreen.
    pub fn on_touchscreen(now: Instant) -> Self {
        Self {
            commit: TOUCH_COMMIT,
            ..Self::new(now)
        }
    }

    /// The workspace on `side` was just made the shown one by a key: the picture slides over to
    /// it. `last` is the slide still going on, whose picture and speed this one takes over.
    pub fn glide(side: Side, last: Option<&Motion>, now: Instant) -> Self {
        let (pos, speed) = last.map_or((0.0, 0.0), |last| (last.pos(now), last.speed(now)));
        Self {
            phase: Phase::Settle {
                since: now,
                from: (pos - side.sign()).clamp(-FAR, FAR),
                speed,
            },
            ..Self::new(now)
        }
    }

    /// Fingers went down again while the slide was still settling: they take hold of it where
    /// it is, going on from there.
    pub fn grab(&mut self, now: Instant) {
        if let Phase::Settle { .. } = self.phase {
            let pos = self.pos(now).clamp(-1.0, 1.0);
            self.phase = Phase::Drag { pos };
            self.samples.clear();
            self.samples.push_back((now, pos));
        }
    }

    /// Whether the fingers are still on it.
    pub fn is_dragging(&self) -> bool {
        matches!(self.phase, Phase::Drag { .. })
    }

    /// The fingers moved by `dx` touchpad pixels (left is negative). Ignored once released.
    pub fn drag(&mut self, dx: f64, now: Instant) {
        let Phase::Drag { pos } = &mut self.phase else {
            return;
        };
        *pos = (*pos + dx / TRAVEL).clamp(-1.0, 1.0);
        let pos = *pos;
        self.samples.push_back((now, pos));
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > WINDOW * 2)
        {
            self.samples.pop_front();
        }
    }

    /// The position at `now`, in monitor widths. Within `-1.0..=1.0`, but for keys pressed faster
    /// than the slide goes.
    pub fn pos(&self, now: Instant) -> f64 {
        match self.phase {
            Phase::Drag { pos } => pos,
            Phase::Settle { since, from, speed } => {
                let t = now.saturating_duration_since(since).as_secs_f64();
                let d = (from + (speed + OMEGA * from) * t) * (-OMEGA * t).exp();
                // It does not go past where it is heading: no gap on the other side.
                if d * from <= 0.0 {
                    0.0
                } else {
                    d.clamp(-FAR, FAR)
                }
            }
        }
    }

    /// How fast the slide goes at `now`, in widths per second.
    pub fn speed(&self, now: Instant) -> f64 {
        match self.phase {
            Phase::Drag { .. } => self.finger_speed(now),
            Phase::Settle { since, from, speed } => {
                let t = now.saturating_duration_since(since).as_secs_f64();
                (speed - OMEGA * (speed + OMEGA * from) * t) * (-OMEGA * t).exp()
            }
        }
    }

    /// The speed of the fingers: over the last moves, nothing after they rested.
    fn finger_speed(&self, now: Instant) -> f64 {
        let Some(&(last_at, last)) = self.samples.back() else {
            return 0.0;
        };
        if now.saturating_duration_since(last_at) > REST {
            return 0.0;
        }
        let first = self
            .samples
            .iter()
            .find(|(at, _)| last_at.saturating_duration_since(*at) <= WINDOW);
        let Some(&(first_at, first)) = first else {
            return 0.0;
        };
        let span = last_at.saturating_duration_since(first_at).as_secs_f64();
        if span < 0.004 {
            return 0.0;
        }
        ((last - first) / span).clamp(-MAX_SPEED, MAX_SPEED)
    }

    /// Where the slide would go if the fingers lifted at `now`, `None` when back.
    pub fn would_commit(&self, now: Instant) -> Option<Side> {
        let Phase::Drag { pos } = self.phase else {
            return None;
        };
        let speed = self.finger_speed(now);
        let side = if pos != 0.0 {
            pos.signum()
        } else {
            speed.signum()
        };
        let ahead = pos + speed * PROJECTION;
        let commit = side != 0.0 && ahead.signum() == side && ahead.abs() >= self.commit;
        commit.then_some(if side > 0.0 { Side::Prev } else { Side::Next })
    }

    /// The fingers lifted at `now`. Decides whether the slide counts and starts the settle.
    /// After a commit the position is for the new shown workspace.
    pub fn release(&mut self, now: Instant) -> Release {
        let Phase::Drag { pos } = self.phase else {
            return Release::Cancel;
        };
        let speed = self.finger_speed(now);
        let Some(side) = self.would_commit(now) else {
            self.phase = Phase::Settle {
                since: now,
                from: pos,
                speed,
            };
            return Release::Cancel;
        };
        self.phase = Phase::Settle {
            since: now,
            from: pos - side.sign(),
            speed,
        };
        Release::Commit(side)
    }

    /// Whether the shown workspace is about where it rests, the last bit of the slide barely
    /// shows.
    pub fn nearly_there(&self, now: Instant) -> bool {
        self.pos(now).abs() < NEARLY
    }

    /// Whether the slide has come to rest, nothing left to draw but the shown workspace.
    pub fn arrived(&self, now: Instant) -> bool {
        match self.phase {
            Phase::Drag { .. } => false,
            Phase::Settle { since, .. } => {
                let t = now.saturating_duration_since(since);
                let pos = self.pos(now);
                // Exactly 0.0 is where the spring was cut off at its target.
                t > Duration::from_secs(2)
                    || pos == 0.0
                    || (pos.abs() < ARRIVED && self.speed(now).abs() < ARRIVED_SPEED)
            }
        }
    }
}

/// Where a workspace sits on screen, in logical pixels, for a slide at `pos` on a monitor
/// `width` wide: the shown one, and the neighbour next to it.
pub fn offsets(pos: f64, width: i32) -> (i32, i32) {
    let width = f64::from(width.max(0));
    let shown = (pos * width).round() as i32;
    let other = ((pos - pos.signum()) * width).round() as i32;
    (shown, other)
}
