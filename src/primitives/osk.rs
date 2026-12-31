//! When the on-screen keyboard comes and goes: a tap on a text field brings it, leaving the
//! field or typing on a real keyboard sends it away.

use std::time::{Duration, Instant};

/// A finger that travels further, in px, scrolls or drags.
const TAP_SLOP: f64 = 16.0;
/// How long after the finger lifted the app may take to say that a text field has it now.
const ANSWER: Duration = Duration::from_millis(700);
/// How long there has to be no text field before the keyboard goes: from one field to the next
/// there is a moment without.
pub const LINGER: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug)]
struct Tap {
    at: (f64, f64),
    lifted: Option<Instant>,
    /// The app turned a text field on since the finger landed.
    field: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// By a tap: goes by itself.
    Tap,
    /// By a key or a command: stays until the next one.
    Hand,
}

/// What [`Osk::step`] asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Show,
    Hide,
    /// Look again after [`LINGER`].
    Wait,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Osk {
    tap: Option<Tap>,
    shown: Option<Shown>,
    no_field_since: Option<Instant>,
}

impl Osk {
    pub fn is_shown(&self) -> bool {
        self.shown.is_some()
    }

    /// A finger landed. Only a lone one taps.
    pub fn down(&mut self, at: (f64, f64), alone: bool) {
        self.tap = alone.then_some(Tap {
            at,
            lifted: None,
            field: false,
        });
    }

    pub fn moved(&mut self, to: (f64, f64)) {
        if self.tap.is_some_and(|tap| {
            tap.lifted.is_none() && (to.0 - tap.at.0).hypot(to.1 - tap.at.1) > TAP_SLOP
        }) {
            self.tap = None;
        }
    }

    /// The finger does something else.
    pub fn cancel_tap(&mut self) {
        self.tap = None;
    }

    pub fn up(&mut self, now: Instant) {
        if let Some(tap) = self.tap.as_mut() {
            tap.lifted.get_or_insert(now);
        }
    }

    /// The app turned a text field on.
    pub fn field_on(&mut self) {
        if let Some(tap) = self.tap.as_mut() {
            tap.field = true;
        }
    }

    /// Where the finger that was lifted tapped, while that still counts.
    pub fn tapped(&self, now: Instant) -> Option<(f64, f64)> {
        self.tap
            .filter(|tap| {
                tap.lifted
                    .is_some_and(|at| now.duration_since(at) <= ANSWER)
            })
            .map(|tap| tap.at)
    }

    /// Whether the last tap turned a text field on.
    pub fn tap_got_field(&self) -> bool {
        self.tap.is_some_and(|tap| tap.field)
    }

    /// `field`: a text field is on. `on_caret`: the tap was next to its text cursor, the field
    /// had been on before. `touching`: a finger is down, maybe on a key of the keyboard.
    pub fn step(&mut self, field: bool, on_caret: bool, touching: bool, now: Instant) -> Step {
        let tapped = self.tapped(now).is_some();
        if field && tapped && (on_caret || self.tap_got_field()) {
            self.tap = None;
            self.no_field_since = None;
            if self.shown.is_none() {
                self.shown = Some(Shown::Tap);
                return Step::Show;
            }
            return Step::Nothing;
        }
        if field || touching || self.shown != Some(Shown::Tap) {
            self.no_field_since = None;
            return Step::Nothing;
        }
        match self.no_field_since {
            None => {
                self.no_field_since = Some(now);
                Step::Wait
            }
            Some(since) if now.duration_since(since) >= LINGER => {
                self.gone();
                Step::Hide
            }
            Some(_) => Step::Nothing,
        }
    }

    /// A key of a real keyboard went to an app. Whether the keyboard goes.
    pub fn real_key(&mut self) -> bool {
        self.tap = None;
        let goes = self.shown == Some(Shown::Tap);
        if goes {
            self.gone();
        }
        goes
    }

    /// Show it by hand, or hide it however it came. Whether it is shown now.
    pub fn toggle(&mut self) -> bool {
        if self.is_shown() {
            self.gone();
        } else {
            self.shown = Some(Shown::Hand);
        }
        self.is_shown()
    }

    /// It is not there anymore.
    pub fn gone(&mut self) {
        *self = Self::default();
    }
}
