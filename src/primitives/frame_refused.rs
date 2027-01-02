//! When to draw again after the display refused a frame.
//!
//! A monitor that is not ready yet refuses frames, mostly just after the machine wakes up.
//! Nothing may change on it for a long time, and it would stay black until then.

use std::time::Duration;

const FIRST: Duration = Duration::from_millis(100);

/// Tries in a row, about 6 seconds in all.
const TRIES: u32 = 6;

/// The refused frames of one monitor.
#[derive(Debug, Default)]
pub struct Refused {
    /// The last frame was refused.
    last: bool,
    waiting: bool,
    tries: u32,
}

impl Refused {
    /// The display refused a frame.
    pub fn refused(&mut self) {
        self.last = true;
    }

    /// The display took a frame.
    pub fn taken(&mut self) {
        self.last = false;
        self.tries = 0;
    }

    /// How long to wait before the next try. `None`: nothing was refused, a try is already on
    /// its way, or there were enough.
    pub fn next_try(&mut self) -> Option<Duration> {
        if !self.last || self.waiting || self.tries == TRIES {
            return None;
        }
        let wait = FIRST * 2u32.pow(self.tries);
        self.tries += 1;
        self.waiting = true;
        Some(wait)
    }

    /// The wait is over. `false`: a frame was taken in the meantime.
    pub fn waited(&mut self) -> bool {
        self.waiting = false;
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_do_without_a_refusal() {
        assert_eq!(Refused::default().next_try(), None);
    }

    #[test]
    fn waits_longer_each_time_and_gives_up() {
        let mut r = Refused::default();
        let mut waits = Vec::new();
        for _ in 0..10 {
            r.refused();
            if let Some(wait) = r.next_try() {
                waits.push(wait.as_millis());
                assert!(r.waited());
            }
        }
        assert_eq!(waits, [100, 200, 400, 800, 1600, 3200]);
    }

    #[test]
    fn one_try_at_a_time() {
        let mut r = Refused::default();
        r.refused();
        assert!(r.next_try().is_some());
        r.refused();
        assert_eq!(r.next_try(), None);
    }

    #[test]
    fn refused_again_while_a_try_is_on_its_way() {
        let mut r = Refused::default();
        r.refused();
        r.next_try();
        r.taken();
        r.refused();
        assert_eq!(r.next_try(), None);
        assert!(r.waited());
    }

    #[test]
    fn a_frame_that_is_taken_starts_over() {
        let mut r = Refused::default();
        r.refused();
        r.next_try();
        r.taken();
        assert!(!r.waited());
        r.refused();
        assert_eq!(r.next_try(), Some(FIRST));
    }
}
