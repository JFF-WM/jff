//! Tests for `jff_wm::primitives::frame_pace`.

use jff_wm::primitives::frame_pace::{FramePace, Turn};
use std::time::Duration;

const REFRESH: Duration = Duration::from_micros(6060);

fn us(us: u64) -> Duration {
    Duration::from_micros(us)
}

/// The average time from commit to screen, and the frame rate, of a game on a VRR monitor.
/// `draws` is how long the game takes from its turn to its commit in each frame.
fn play(paced: bool, draws: impl Fn(u64) -> Duration) -> (Duration, f64) {
    let mut pace = FramePace::default();
    // a frame is on its way when the game starts
    let (mut turn, mut flipped) = (us(1_000_000), us(1_000_000) + REFRESH);
    let (mut waited, mut counted, mut from) = (Duration::ZERO, 0, Duration::ZERO);
    for frame in 0..4000 {
        let commit = turn + draws(frame);
        // drawn when the frame before it is on screen, shown a refresh after that one at least
        let queued = commit.max(flipped);
        let shown = queued.max(flipped + REFRESH);
        turn = match pace.ask(queued, REFRESH) {
            Turn::At(due) if paced => {
                assert_eq!(pace.ask(due, REFRESH), Turn::Now);
                due
            }
            _ => queued,
        };
        flipped = shown;
        if frame == 1000 {
            from = shown;
        }
        if frame > 1000 {
            waited += shown - commit;
            counted += 1;
        }
    }
    let fps = f64::from(counted) / (flipped - from).as_secs_f64();
    (waited / counted, fps)
}

#[test]
fn the_frame_that_waits_is_gone() {
    // up to half a millisecond of jitter
    let quick = |frame: u64| us(300 + frame * 7919 % 500);
    let (before, fps) = play(false, quick);
    assert!(before > us(11_000), "{before:?}");
    assert!(fps > 164.0, "{fps}");
    let (after, fps) = play(true, quick);
    assert!(after < us(1000), "{after:?}");
    assert!((161.0..163.0).contains(&fps), "{fps}");
}

#[test]
fn a_game_slower_than_the_monitor_is_left_alone() {
    let slow = |_| us(9000);
    let (before, plain) = play(false, slow);
    let (after, paced) = play(true, slow);
    assert_eq!(before, after);
    assert_eq!(plain, paced);
}

#[test]
fn a_long_pause_or_another_refresh_rate_does_not_hold_the_game() {
    let mut pace = FramePace::default();
    assert_eq!(pace.ask(us(0), us(16_000)), Turn::Now);
    // 60 Hz before, 165 Hz now
    assert_eq!(pace.ask(us(100), REFRESH), Turn::Now);
    assert!(matches!(pace.ask(us(200), REFRESH), Turn::At(_)));
    assert_eq!(pace.ask(us(900_000), REFRESH), Turn::Now);
    assert!(matches!(pace.ask(us(900_100), REFRESH), Turn::At(_)));
    pace.reset();
    assert_eq!(pace.ask(us(900_200), REFRESH), Turn::Now);
}
