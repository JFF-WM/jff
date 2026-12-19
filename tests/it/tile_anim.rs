//! Tiling reflow: windows glide to their new place.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use jff_wm::primitives::tile_anim::Tracker;

const DUR: Duration = Duration::from_millis(200);

fn at(t0: Instant, ms: u64) -> Instant {
    t0 + Duration::from_millis(ms)
}

#[test]
fn a_window_first_seen_is_where_it_is() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (100, 100), true, false, t0, DUR);
    assert_eq!(t.offset(1, t0), (0, 0));
    assert!(!t.active(t0));
}

#[test]
fn a_member_that_is_moved_glides_to_its_place() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    t.update(1, (500, 0), true, false, at(t0, 1000), DUR);
    // starts where it was drawn
    assert_eq!(t.offset(1, at(t0, 1000)), (-500, 0));
    assert!(t.active(at(t0, 1050)));
    // part of the way
    let mid = t.offset(1, at(t0, 1100));
    assert!(mid.0 < 0 && mid.0 > -500, "{mid:?}");
    // there
    assert_eq!(t.offset(1, at(t0, 1200)), (0, 0));
    assert!(!t.active(at(t0, 1200)));
}

#[test]
fn a_window_outside_a_container_does_not_glide() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), false, false, t0, DUR);
    t.update(1, (500, 0), false, false, at(t0, 1000), DUR);
    assert_eq!(t.offset(1, at(t0, 1000)), (0, 0));
}

#[test]
fn a_window_that_leaves_a_container_still_glides() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    t.update(1, (300, 40), false, false, at(t0, 1000), DUR);
    assert_eq!(t.offset(1, at(t0, 1000)), (-300, -40));
}

#[test]
fn a_drag_is_never_animated() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    // a divider dragged: the place changes every 16 ms
    // the first change cannot be told from a reflow yet, the ones right after it are
    for i in 1..=10 {
        t.update(
            1,
            (i * 5, 0),
            true,
            false,
            at(t0, 1000 + i as u64 * 16),
            DUR,
        );
        if i >= 2 {
            assert_eq!(
                t.offset(1, at(t0, 1000 + i as u64 * 16)),
                (0, 0),
                "step {i}"
            );
        }
    }
    assert!(!t.active(at(t0, 1200)));
}

#[test]
fn a_fullscreen_window_does_not_glide_in_or_out() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    // goes fullscreen
    t.update(1, (0, 0), true, true, at(t0, 1000), DUR);
    t.update(1, (-10, -10), true, true, at(t0, 1100), DUR);
    assert_eq!(t.offset(1, at(t0, 1100)), (0, 0));
    // comes back: the frame it comes out of is still blocked
    t.update(1, (200, 200), true, false, at(t0, 2000), DUR);
    assert_eq!(t.offset(1, at(t0, 2000)), (0, 0));
}

#[test]
fn a_new_target_mid_glide_goes_on_from_where_it_is_drawn() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    t.update(1, (400, 0), true, false, at(t0, 1000), DUR);
    let drawn = 400 + t.offset(1, at(t0, 1100)).0;
    t.update(1, (0, 0), true, false, at(t0, 1100), DUR);
    assert_eq!(t.offset(1, at(t0, 1100)).0, drawn);
}

#[test]
fn zero_time_means_no_animation() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, Duration::ZERO);
    t.update(1, (500, 0), true, false, at(t0, 1000), Duration::ZERO);
    assert_eq!(t.offset(1, at(t0, 1000)), (0, 0));
}

#[test]
fn windows_not_seen_are_forgotten() {
    let t0 = Instant::now();
    let mut t = Tracker::default();
    t.update(1u32, (0, 0), true, false, t0, DUR);
    t.update(1, (500, 0), true, false, at(t0, 1000), DUR);
    t.retain_seen(&HashSet::new());
    assert!(!t.active(at(t0, 1010)));
    // back later: appears where it is
    t.update(1, (900, 0), true, false, at(t0, 3000), DUR);
    assert_eq!(t.offset(1, at(t0, 3000)), (0, 0));
}
