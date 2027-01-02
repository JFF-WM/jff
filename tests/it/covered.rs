//! Tests for `jff_wm::feature::covered`.

use jff_wm::feature::covered::is_covered;
use smithay::utils::{Logical, Rectangle};

const MONITOR: (i32, i32, i32, i32) = (0, 0, 1920, 1080);

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
    Rectangle::new((x, y).into(), (w, h).into())
}

#[test]
fn a_window_behind_a_maximized_one_is_covered() {
    let front = [rect(0, 0, 1920, 1036)];
    assert!(is_covered((0, 0, 1920, 1036), MONITOR, &front));
    assert!(is_covered((200, 200, 400, 300), MONITOR, &front));
}

#[test]
fn a_window_that_shows_a_little_is_not() {
    let front = [rect(0, 0, 1920, 1036)];
    assert!(!is_covered((0, 0, 1920, 1037), MONITOR, &front));
    assert!(!is_covered((0, 0, 400, 300), MONITOR, &[]));
}

#[test]
fn several_windows_cover_one_together() {
    let front = [rect(0, 0, 960, 1080), rect(960, 0, 960, 1080)];
    assert!(is_covered((100, 100, 1600, 800), MONITOR, &front));
    assert!(!is_covered((100, 100, 1600, 800), MONITOR, &front[..1]));
}

#[test]
fn only_the_part_on_the_monitor_counts() {
    let front = [rect(0, 0, 1920, 1080)];
    assert!(is_covered((1800, 0, 400, 300), MONITOR, &front));
    assert!(!is_covered((1920, 0, 400, 300), MONITOR, &front));
}
