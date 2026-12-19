//! Tiling reflow animation: when a window's place changes because the layout did (a window
//! enters or leaves a container, one closes, a divider moves), it glides from where it was drawn
//! to its new place instead of jumping.
//!
//! The tracker only watches where windows are drawn, frame after frame, so it does not matter
//! what moved them. It tells apart a reflow from a drag by how often the place changes: a place
//! that changes again within [`MERGE`] of the last change is being dragged (a divider, a
//! window carried), and a drag has to follow the pointer, so it is never animated.
//!
//! Only the place glides. The size of a window is the client's, it changes when the client
//! commits the new one.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::{Duration, Instant};

pub type Pos = (i32, i32);

/// Changes of place closer than this follow each other like a drag, and are not animated.
pub const MERGE: Duration = Duration::from_millis(45);

#[derive(Clone, Copy, Debug)]
struct Track {
    target: Pos,
    from: Pos,
    since: Instant,
    last_change: Instant,
    total: Duration,
    /// Whether the window was a member of a container at the last look.
    eligible: bool,
    /// Whether the window was kept from animating at the last look (fullscreen).
    blocked: bool,
}

impl Track {
    fn shown(&self, now: Instant) -> Pos {
        if self.from == self.target || self.total.is_zero() {
            return self.target;
        }
        let t = (now.saturating_duration_since(self.since).as_secs_f64()
            / self.total.as_secs_f64())
        .clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let lerp = |a: i32, b: i32| (f64::from(a) + f64::from(b - a) * eased).round() as i32;
        (
            lerp(self.from.0, self.target.0),
            lerp(self.from.1, self.target.1),
        )
    }

    fn running(&self, now: Instant) -> bool {
        self.from != self.target && now.saturating_duration_since(self.since) < self.total
    }
}

/// Where each window is drawn, for the windows being watched.
#[derive(Clone, Debug)]
pub struct Tracker<K> {
    tracks: HashMap<K, Track>,
}

impl<K> Default for Tracker<K> {
    fn default() -> Self {
        Self {
            tracks: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Copy> Tracker<K> {
    /// `key` is laid out at `target` as of `now`.
    ///
    /// * `eligible`: the window is a member of a container (a window that just left one still
    ///   glides to its new place, the tracker remembers it was).
    /// * `blocked`: it must not animate, now or in the frame it comes out of (a fullscreen
    ///   window: its buffer may go straight to the screen).
    /// * `total`: how long a glide takes.
    pub fn update(
        &mut self,
        key: K,
        target: Pos,
        eligible: bool,
        blocked: bool,
        now: Instant,
        total: Duration,
    ) {
        let Some(track) = self.tracks.get_mut(&key) else {
            // First time seen: it appears where it is.
            self.tracks.insert(
                key,
                Track {
                    target,
                    from: target,
                    since: now,
                    last_change: now - MERGE,
                    total,
                    eligible,
                    blocked,
                },
            );
            return;
        };
        if track.target != target {
            let glides = !blocked
                && !track.blocked
                && (eligible || track.eligible)
                && !total.is_zero()
                && now.saturating_duration_since(track.last_change) >= MERGE;
            track.from = if glides { track.shown(now) } else { target };
            track.target = target;
            track.since = now;
            track.last_change = now;
            track.total = total;
        }
        track.eligible = eligible;
        track.blocked = blocked;
    }

    /// Forget the windows not in `seen`: one that comes back later appears where it is.
    pub fn retain_seen(&mut self, seen: &HashSet<K>) {
        self.tracks.retain(|key, _| seen.contains(key));
    }

    /// How far from its place `key` is drawn at `now`: add it to where the layout put it.
    pub fn offset(&self, key: K, now: Instant) -> Pos {
        self.tracks.get(&key).map_or((0, 0), |track| {
            let at = track.shown(now);
            (at.0 - track.target.0, at.1 - track.target.1)
        })
    }

    /// Whether some window is still on its way: the monitor has to keep drawing.
    pub fn active(&self, now: Instant) -> bool {
        self.tracks.values().any(|track| track.running(now))
    }
}
