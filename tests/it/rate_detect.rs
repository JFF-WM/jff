//! Content frame rate detection from commit timing.

use std::time::Duration;

use jff_wm::primitives::frame_rate::FrameRate;
use jff_wm::primitives::rate_detect::RateDetector;

fn rate(num: u32, den: u32) -> FrameRate {
    FrameRate::new(num, den).unwrap()
}

/// Feed `fps` commits from `from` for `secs`, polling twice a second, returns the last poll.
fn run(d: &mut RateDetector, fps: f64, from: f64, secs: f64) -> Option<FrameRate> {
    let mut next_poll = from;
    let mut last = None;
    let mut t = from;
    while t < from + secs {
        d.push(1, Duration::from_secs_f64(t));
        while next_poll <= t {
            last = d.poll(Duration::from_secs_f64(next_poll), true);
            next_poll += 0.5;
        }
        t += 1.0 / fps;
    }
    last
}

#[test]
fn steady_30_is_published_after_the_hold() {
    let mut d = RateDetector::default();
    assert_eq!(run(&mut d, 30.0, 1.0, 1.0), None);
    assert_eq!(run(&mut d, 30.0, 2.0, 5.0), Some(rate(30, 1)));
}

#[test]
fn odd_rate_is_ignored() {
    let mut d = RateDetector::default();
    assert_eq!(run(&mut d, 29.4, 1.0, 10.0), None);
}

#[test]
fn film_rates_are_told_apart() {
    let mut d = RateDetector::default();
    assert_eq!(
        run(&mut d, 24000.0 / 1001.0, 1.0, 10.0),
        Some(rate(24000, 1001))
    );
    let mut d = RateDetector::default();
    assert_eq!(run(&mut d, 24.0, 1.0, 10.0), Some(rate(24, 1)));
}

#[test]
fn rate_is_released_after_the_hold_once_not_live() {
    let mut d = RateDetector::default();
    run(&mut d, 25.0, 1.0, 10.0);
    assert_eq!(d.poll(Duration::from_secs(11), false), Some(rate(25, 1)));
    assert_eq!(d.poll(Duration::from_secs(16), false), None);
}

#[test]
fn a_new_rate_needs_the_switch_hold() {
    let mut d = RateDetector::default();
    run(&mut d, 24.0, 1.0, 8.0);
    assert_eq!(run(&mut d, 25.0, 9.0, 3.0), Some(rate(24, 1)));
    assert_eq!(run(&mut d, 25.0, 12.0, 10.0), Some(rate(25, 1)));
}

#[test]
fn a_fast_main_surface_does_not_hide_the_video_subsurface() {
    let mut d = RateDetector::default();
    let mut last = None;
    let mut next_poll = 1.0;
    let mut t = 1.0;
    while t < 8.0 {
        d.push(1, Duration::from_secs_f64(t));
        d.push(2, Duration::from_secs_f64(t + 0.001));
        for step in 0..6 {
            d.push(1, Duration::from_secs_f64(t + 0.0069 * step as f64 + 0.003));
        }
        while next_poll <= t {
            last = d.poll(Duration::from_secs_f64(next_poll), true);
            next_poll += 0.5;
        }
        t += 1.0 / 24.0;
    }
    assert_eq!(last, Some(rate(24, 1)));
}

#[test]
fn a_dip_to_21_keeps_the_published_rate() {
    let mut d = RateDetector::default();
    run(&mut d, 24.0, 1.0, 8.0);
    assert_eq!(run(&mut d, 21.0, 9.0, 12.0), Some(rate(24, 1)));
}
