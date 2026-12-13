//! Content frame rate measured from commit timing, for windows that opt in (`content-frame-rate
//! "auto"`). Pure: the caller pushes the time of each commit that carried a new buffer and polls
//! with the clock and whether the window is fullscreen and covering its monitor.
//!
//! Commits are timed per surface: a page redrawing at the monitor's rate must not hide the video
//! subsurface committing at 24. The lowest steady standard rate among them wins.
//!
//! A rate is accepted only when the intervals are steady and the mean is within [`TOLERANCE`] of a
//! standard one. It must hold for [`ACQUIRE`] before it is published, a different one for
//! [`SWITCH`] before it replaces the published one, and once detection fails or the window leaves
//! fullscreen the published rate is kept for [`RELEASE`] and then dropped.
//!
//! A source whose rate wanders (a stream that goes from 24 to 75 as its encoder and the network
//! allow) would switch the monitor again and again. After [`FLAP_CHANGES`] changes of the
//! published rate within [`FLAP_SPAN`] the detector gives up: the monitor goes back to its own
//! rate and stays there until the window has been out of detection for [`GIVE_UP_RESET`].

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use super::frame_rate::FrameRate;

/// Rates considered, as rationals so the 1000/1001 family stays apart.
pub const STANDARD: [(u32, u32); 7] = [
    (24000, 1001),
    (24, 1),
    (25, 1),
    (30000, 1001),
    (30, 1),
    (48, 1),
    (50, 1),
];
/// Commits are looked at over this span.
pub const WINDOW: Duration = Duration::from_secs(5);
/// Fewest commits an estimate is made from.
pub const MIN_COMMITS: usize = 12;
/// Commits needed to tell 24 from 23.976 (and 30 from 29.97): they differ by 0.1%.
pub const MIN_COMMITS_CLOSE_PAIR: usize = 100;
/// The newest commit must be this recent, else the content has stopped.
pub const STALE: Duration = Duration::from_secs(1);
/// How far the mean rate may be from a standard one (fraction).
pub const TOLERANCE: f64 = 0.01;
/// Two standard rates this close (fraction) need [`MIN_COMMITS_CLOSE_PAIR`] to be told apart.
const CLOSE_PAIR: f64 = 0.0025;
/// The two halves of the span may differ by this fraction of the rate.
const HALVES_APART: f64 = 0.03;
/// The median interval times the rate must be within this of 1.
const TYPICAL_BAND: f64 = 0.5;
/// The same rate must be seen this long before it is published.
pub const ACQUIRE: Duration = Duration::from_secs(2);
/// A different rate must be seen this long before it replaces the published one.
pub const SWITCH: Duration = Duration::from_secs(3);
/// A published rate is kept while some surface still commits within this fraction of it, even
/// when the intervals are no longer steady enough to detect it (a video dipping to 21 from 24).
const HOLD_BAND: f64 = 0.25;
/// How long the published rate outlives the detection.
pub const RELEASE: Duration = Duration::from_secs(4);
/// Changes of the published rate (a rate coming, going or switching) that are let through within
/// [`FLAP_SPAN`]. The next one makes the detector give up.
pub const FLAP_CHANGES: usize = 2;
/// The span the changes are counted over.
pub const FLAP_SPAN: Duration = Duration::from_secs(180);
/// How long detection must be off (the window not fullscreen, or stating a rate) before a
/// detector that gave up, and its count of changes, start over.
pub const GIVE_UP_RESET: Duration = Duration::from_secs(10);
/// Commits closer than this are one (a window and its subsurface committing together).
const SAME_EVENT: Duration = Duration::from_micros(500);
/// Most commits kept.
const KEEP: usize = 256;

fn standard(num: u32, den: u32) -> FrameRate {
    FrameRate { num, den }
}

fn hz(rate: (u32, u32)) -> f64 {
    rate.0 as f64 / rate.1 as f64
}

/// Detector for one window.
#[derive(Clone, Debug, Default)]
pub struct RateDetector {
    times: HashMap<u32, VecDeque<Duration>>,
    published: Option<FrameRate>,
    candidate: Option<(FrameRate, Duration)>,
    lost_since: Option<Duration>,
    /// When the published rate last changed, newest last.
    changes: VecDeque<Duration>,
    /// Too many changes: nothing is published until the reset.
    gave_up: bool,
    /// Since when detection has been off.
    off_since: Option<Duration>,
}

impl RateDetector {
    /// Record a commit with a new buffer of surface `surface` at `at` (CLOCK_MONOTONIC).
    pub fn push(&mut self, surface: u32, at: Duration) {
        let times = self.times.entry(surface).or_default();
        match times.back().copied() {
            Some(last) if at < last => times.clear(),
            Some(last) if at - last < SAME_EVENT => return,
            _ => {}
        }
        times.push_back(at);
        while times.len() > KEEP {
            times.pop_front();
        }
    }

    /// The rate being published now.
    pub fn published(&self) -> Option<FrameRate> {
        self.published
    }

    /// Whether the detector holds anything: nothing to do for it when false and not `live`.
    pub fn is_idle(&self) -> bool {
        self.times.is_empty()
            && self.published.is_none()
            && self.candidate.is_none()
            && self.lost_since.is_none()
            && self.changes.is_empty()
            && !self.gave_up
    }

    /// Whether the rate kept changing and detection stopped for this window.
    pub fn gave_up(&self) -> bool {
        self.gave_up
    }

    /// Change the published rate to `to`, unless it changed too often lately: then it goes back
    /// to none and detection stops (see [`FLAP_CHANGES`]).
    fn set_published(&mut self, now: Duration, to: Option<FrameRate>) {
        self.changes
            .retain(|at| now.saturating_sub(*at) < FLAP_SPAN);
        self.candidate = None;
        self.lost_since = None;
        if self.changes.len() >= FLAP_CHANGES {
            self.gave_up = true;
            self.published = None;
            return;
        }
        self.changes.push_back(now);
        self.published = to;
    }

    /// The lowest steady standard rate among the surfaces over the last [`WINDOW`], `None` when
    /// no surface has one.
    pub fn detect(&self, now: Duration) -> Option<FrameRate> {
        self.times
            .values()
            .filter_map(|times| detect_one(times, now))
            .min_by(|a, b| (a.num as f64 / a.den as f64).total_cmp(&(b.num as f64 / b.den as f64)))
    }

    /// Whether some surface still commits recently at about `rate` (within [`HOLD_BAND`]).
    fn holds(&self, now: Duration, rate: FrameRate) -> bool {
        let target = rate.num as f64 / rate.den as f64;
        let from = now.saturating_sub(WINDOW);
        self.times.values().any(|times| {
            let inside: Vec<&Duration> = times.iter().filter(|t| **t > from).collect();
            let n = inside.len();
            if n < MIN_COMMITS || now.saturating_sub(*inside[n - 1]) > STALE {
                return false;
            }
            let span = (*inside[n - 1] - *inside[0]).as_secs_f64();
            span > 0.0 && ((n - 1) as f64 / span - target).abs() <= target * HOLD_BAND
        })
    }

    /// For debugging: per surface, `(id, commits in WINDOW, raw mean rate in Hz)`.
    pub fn survey(&self, now: Duration) -> Vec<(u32, usize, f64)> {
        let from = now.saturating_sub(WINDOW);
        let mut out: Vec<(u32, usize, f64)> = self
            .times
            .iter()
            .map(|(id, times)| {
                let inside: Vec<&Duration> = times.iter().filter(|t| **t > from).collect();
                let span = match (inside.first(), inside.last()) {
                    (Some(a), Some(b)) => (**b - **a).as_secs_f64(),
                    _ => 0.0,
                };
                let hz = if span > 0.0 {
                    (inside.len() - 1) as f64 / span
                } else {
                    0.0
                };
                (*id, inside.len(), hz)
            })
            .collect();
        out.sort_by_key(|entry| entry.0);
        out
    }

    /// Advance the hold timers. `live` is true while the window is fullscreen, covers its
    /// monitor and sent no rate of its own. Returns the rate to publish.
    pub fn poll(&mut self, now: Duration, live: bool) -> Option<FrameRate> {
        let from = now.saturating_sub(WINDOW);
        self.times
            .retain(|_, times| times.back().is_some_and(|last| *last > from));
        let detected = if live {
            self.off_since = None;
            self.detect(now)
        } else {
            self.times.clear();
            let since = *self.off_since.get_or_insert(now);
            if now.saturating_sub(since) >= GIVE_UP_RESET {
                self.gave_up = false;
                self.changes.clear();
            }
            None
        };
        if self.gave_up {
            return None;
        }
        // 23.976 and 24 (29.97 and 30) cannot be told apart by timing alone: once one is held,
        // the other reading counts as the same.
        let close = |a: FrameRate, b: FrameRate| {
            (a.num as f64 / a.den as f64 - b.num as f64 / b.den as f64).abs()
                < CLOSE_PAIR * b.num as f64 / b.den as f64
        };
        let detected = detected.map(|rate| {
            [self.published, self.candidate.map(|c| c.0)]
                .into_iter()
                .flatten()
                .find(|held| close(*held, rate))
                .unwrap_or(rate)
        });
        match detected {
            Some(rate) if Some(rate) == self.published => {
                self.candidate = None;
                self.lost_since = None;
            }
            Some(rate) => {
                self.lost_since = None;
                let since = match self.candidate {
                    Some((seen, since)) if seen == rate => since,
                    _ => {
                        self.candidate = Some((rate, now));
                        now
                    }
                };
                let hold = if self.published.is_some() {
                    SWITCH
                } else {
                    ACQUIRE
                };
                if now.saturating_sub(since) >= hold {
                    self.set_published(now, Some(rate));
                }
            }
            None => {
                self.candidate = None;
                if let Some(held) = self.published {
                    if live && self.holds(now, held) {
                        self.lost_since = None;
                        return self.published;
                    }
                    let since = *self.lost_since.get_or_insert(now);
                    if now.saturating_sub(since) >= RELEASE {
                        self.set_published(now, None);
                    }
                }
            }
        }
        self.published
    }
}

/// The steady standard rate of one surface's commit times, if any. Steady means the two halves of
/// the span agree on the rate and the typical interval matches it, so a video quantized to the
/// monitor's refresh, with intervals of 36 and 42 ms, still counts.
fn detect_one(times: &VecDeque<Duration>, now: Duration) -> Option<FrameRate> {
    let from = now.saturating_sub(WINDOW);
    let times: Vec<f64> = times
        .iter()
        .filter(|t| **t > from)
        .map(|t| t.as_secs_f64())
        .collect();
    let n = times.len();
    if n < MIN_COMMITS || now.as_secs_f64() - times[n - 1] > STALE.as_secs_f64() {
        return None;
    }
    let rate_of = |part: &[f64]| (part.len() - 1) as f64 / (part[part.len() - 1] - part[0]);
    let rate = rate_of(&times);
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let (first, second) = (rate_of(&times[..n / 2 + 1]), rate_of(&times[n / 2..]));
    if (first - second).abs() > rate * HALVES_APART {
        return None;
    }
    let mut gaps: Vec<f64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    gaps.sort_by(f64::total_cmp);
    if (gaps[gaps.len() / 2] * rate - 1.0).abs() > TYPICAL_BAND {
        return None;
    }
    let (nearest, error) = STANDARD
        .iter()
        .map(|s| (*s, (rate - hz(*s)).abs() / hz(*s)))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    if error > TOLERANCE {
        return None;
    }
    let has_twin = STANDARD
        .iter()
        .any(|s| *s != nearest && (hz(*s) - hz(nearest)).abs() / hz(nearest) < CLOSE_PAIR);
    if has_twin && n < MIN_COMMITS_CLOSE_PAIR {
        return None;
    }
    Some(standard(nearest.0, nearest.1))
}
