//! The workspace slide that follows the fingers.

use std::time::{Duration, Instant};

use jff_wm::primitives::ws_slide::{offsets, Axis, AxisLock, Lock, Motion, Release, Side, TRAVEL};

fn at(t0: Instant, ms: u64) -> Instant {
    t0 + Duration::from_millis(ms)
}

/// Fingers moving `total` pixels in `steps` equal moves, `gap` ms apart, from `t0`. Returns the
/// time of the last move.
fn swipe(m: &mut Motion, t0: Instant, total: f64, steps: u64, gap: u64) -> Instant {
    for i in 1..=steps {
        m.drag(total / steps as f64, at(t0, i * gap));
    }
    at(t0, steps * gap)
}

#[test]
fn the_slide_follows_the_fingers() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    m.drag(-TRAVEL / 4.0, at(t0, 10));
    assert!((m.pos(at(t0, 10)) + 0.25).abs() < 1e-9);
    m.drag(TRAVEL / 2.0, at(t0, 20));
    assert!((m.pos(at(t0, 20)) - 0.25).abs() < 1e-9);
}

#[test]
fn the_slide_stays_within_one_width() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    m.drag(-10.0 * TRAVEL, at(t0, 10));
    assert_eq!(m.pos(at(t0, 10)), -1.0);
}

#[test]
fn a_slow_short_drag_snaps_back() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, -TRAVEL * 0.3, 30, 30);
    // the fingers rest before lifting
    let lift = end + Duration::from_millis(200);
    assert_eq!(m.release(lift), Release::Cancel);
    // it goes back to 0 on its own
    assert!(m.pos(lift).abs() > 0.25);
    assert!(m.pos(lift + Duration::from_millis(60)).abs() < m.pos(lift).abs());
    assert!(m.arrived(lift + Duration::from_secs(1)));
    assert_eq!(m.pos(lift + Duration::from_secs(1)).abs() < 0.002, true);
}

#[test]
fn a_drag_past_half_the_width_commits() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, -TRAVEL * 0.6, 30, 30);
    let lift = end + Duration::from_millis(200);
    assert_eq!(m.release(lift), Release::Commit(Side::Next));
    // seen from the new workspace the picture did not jump: it is still 0.6 along, and the
    // new workspace sits at 0.4 to the right of where it ends up
    let p = m.pos(lift);
    assert!((p - 0.4).abs() < 1e-9, "{p}");
}

#[test]
fn a_commit_to_the_left_neighbour() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, TRAVEL * 0.7, 30, 30);
    let lift = end + Duration::from_millis(200);
    assert_eq!(m.release(lift), Release::Commit(Side::Prev));
    let p = m.pos(lift);
    assert!((p + 0.3).abs() < 1e-9, "{p}");
}

#[test]
fn a_flick_commits_even_when_short() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    // 0.3 of the width in 60 ms: 5 widths per second
    let end = swipe(&mut m, t0, -TRAVEL * 0.3, 6, 10);
    assert_eq!(m.release(at(t0, 62).max(end)), Release::Commit(Side::Next));
}

#[test]
fn a_flick_the_other_way_does_not_commit() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    m.drag(-TRAVEL * 0.3, at(t0, 100));
    // back toward where it started, fast
    m.drag(TRAVEL * 0.15, at(t0, 130));
    m.drag(TRAVEL * 0.1, at(t0, 160));
    assert_eq!(m.release(at(t0, 165)), Release::Cancel);
}

#[test]
fn fingers_that_rested_have_no_speed() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, -TRAVEL * 0.3, 6, 10);
    // as fast as the flick above, but they stayed put for a while before lifting
    assert_eq!(m.release(end + Duration::from_millis(300)), Release::Cancel);
}

#[test]
fn a_commit_arrives_without_going_past() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, -TRAVEL * 0.9, 6, 10);
    let lift = end + Duration::from_millis(5);
    assert_eq!(m.release(lift), Release::Commit(Side::Next));
    let mut last = m.pos(lift);
    assert!(last > 0.0);
    for ms in (10..1500).step_by(10) {
        let p = m.pos(lift + Duration::from_millis(ms));
        assert!(p >= 0.0, "went past the target: {p}");
        assert!(p <= last + 1e-9, "moved away from the target");
        last = p;
    }
    assert!(m.arrived(lift + Duration::from_millis(1500)));
}

#[test]
fn a_fast_flick_arrives_sooner_than_a_slow_commit() {
    let t0 = Instant::now();
    let mut fast = Motion::new(t0);
    let end = swipe(&mut fast, t0, -TRAVEL * 0.55, 5, 10);
    fast.release(end);
    let mut slow = Motion::new(t0);
    let end = swipe(&mut slow, t0, -TRAVEL * 0.55, 55, 30);
    slow.release(end + Duration::from_millis(200));
    // after the same time from the lift, the one that was thrown is closer
    let wait = Duration::from_millis(120);
    assert!(
        fast.pos(end.min(at(t0, 50)) + wait).abs()
            < slow.pos(end + Duration::from_millis(200) + wait).abs()
    );
}

#[test]
fn fingers_down_again_take_hold_of_a_settling_slide() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    let end = swipe(&mut m, t0, -TRAVEL * 0.3, 30, 30);
    let lift = end + Duration::from_millis(200);
    assert_eq!(m.release(lift), Release::Cancel);
    let later = lift + Duration::from_millis(50);
    let held = m.pos(later);
    m.grab(later);
    assert!(m.is_dragging());
    assert!((m.pos(later) - held).abs() < 1e-9);
    m.drag(-TRAVEL * 0.1, later + Duration::from_millis(10));
    assert!((m.pos(later) - held + 0.1).abs() < 1e-9);
}

#[test]
fn a_lift_with_nothing_moved_does_nothing() {
    let t0 = Instant::now();
    let mut m = Motion::new(t0);
    assert_eq!(m.release(at(t0, 100)), Release::Cancel);
    assert!(m.arrived(at(t0, 100)));
}

#[test]
fn offsets_put_the_neighbour_one_width_out() {
    // pushed right by 400 of 1000: the previous workspace sits at -600
    assert_eq!(offsets(0.4, 1000), (400, -600));
    // pushed left by 250: the next workspace sits at 750
    assert_eq!(offsets(-0.25, 1000), (-250, 750));
    assert_eq!(offsets(0.0, 1000).0, 0);
}

#[test]
fn a_sideways_swipe_locks_once_it_is_clear() {
    let mut lock = AxisLock::default();
    assert_eq!(lock.feed(-4.0, 1.0), Lock::Undecided);
    assert_eq!(lock.feed(-5.0, 2.0), Lock::Undecided);
    // what piled up while undecided comes with the first sideways report
    assert_eq!(lock.feed(-6.0, 1.0), Lock::Horizontal(-15.0));
    assert_eq!(lock.axis(), Some(Axis::Horizontal));
    assert_eq!(lock.feed(-3.0, 20.0), Lock::Horizontal(-3.0));
}

#[test]
fn a_vertical_swipe_stays_vertical() {
    let mut lock = AxisLock::default();
    assert_eq!(lock.feed(2.0, -14.0), Lock::Vertical);
    assert_eq!(lock.feed(-30.0, -1.0), Lock::Vertical);
    lock.reset();
    assert_eq!(lock.axis(), None);
}

#[test]
fn a_touchscreen_does_not_need_half_the_monitor() {
    let t0 = Instant::now();
    let mut touch = Motion::on_touchscreen(t0);
    let end = swipe(&mut touch, t0, -TRAVEL * 0.25, 30, 30);
    assert_eq!(touch.release(end), Release::Commit(Side::Next));
    let mut touch = Motion::on_touchscreen(t0);
    let end = swipe(&mut touch, t0, -TRAVEL * 0.08, 30, 30);
    assert_eq!(touch.release(end), Release::Cancel);
}

#[test]
fn a_key_slides_the_new_workspace_in() {
    let t0 = Instant::now();
    // The next workspace comes from the right, the previous one from the left.
    let next = Motion::glide(Side::Next, None, t0);
    assert_eq!(next.pos(t0), 1.0);
    assert_eq!(Motion::glide(Side::Prev, None, t0).pos(t0), -1.0);
    let mid = next.pos(at(t0, 80));
    assert!(mid > 0.0 && mid < 1.0);
    assert!(!next.nearly_there(at(t0, 80)));
    assert!(next.nearly_there(at(t0, 350)));
    assert!(next.arrived(at(t0, 1000)));
}

#[test]
fn a_second_key_goes_on_from_the_picture() {
    let t0 = Instant::now();
    let first = Motion::glide(Side::Next, None, t0);
    let now = at(t0, 80);
    let pos = first.pos(now);
    // Back: the workspace that was leaving is the shown one again, where it was.
    let back = Motion::glide(Side::Prev, Some(&first), now);
    assert!((back.pos(now) - (pos - 1.0)).abs() < 1e-9);
    // On: the one just coming in stays where it is, the new one follows it.
    let on = Motion::glide(Side::Next, Some(&first), now);
    assert!((on.pos(now) - (pos + 1.0)).abs() < 1e-9);
    assert!(on.arrived(at(now, 1000)));
}

#[test]
fn it_says_where_a_lift_would_lead() {
    let t0 = Instant::now();
    let mut m = Motion::on_touchscreen(t0);
    assert_eq!(m.would_commit(t0), None);
    let end = swipe(&mut m, t0, -TRAVEL * 0.3, 30, 30);
    assert_eq!(m.would_commit(end), Some(Side::Next));
    // back towards where it began
    let end = swipe(&mut m, end, TRAVEL * 0.28, 30, 30);
    assert_eq!(m.would_commit(end), None);
    assert_eq!(m.release(end), Release::Cancel);
    assert_eq!(m.would_commit(end), None);
}
