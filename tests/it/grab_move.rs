//! Tests for `jff_wm::input::grabs::r#move`.

use jff_wm::input::grabs::r#move::{dragged_pos, pulled_loose, shrunk_geometry};

#[test]
fn window_follows_pointer_delta() {
    let p = dragged_pos((40, 40), (100.0, 100.0).into(), (130.4, 85.0).into());
    assert_eq!(p, (70, 25));
}

#[test]
fn no_movement_keeps_position() {
    assert_eq!(
        dragged_pos((7, 9), (5.5, 5.5).into(), (5.5, 5.5).into()),
        (7, 9)
    );
}

#[test]
fn shrunk_window_is_half_the_output() {
    let (_, size) = shrunk_geometry((0, 0, 1920, 1080), (960.0, 540.0).into());
    assert_eq!(size, (960, 540));
}

#[test]
fn shrunk_window_keeps_pointer_at_same_relative_spot() {
    let (pos, _) = shrunk_geometry((0, 0, 1920, 1080), (960.0, 540.0).into());
    assert_eq!(pos, (480, 270));
    let (pos, _) = shrunk_geometry((0, 0, 1920, 1080), (0.0, 0.0).into());
    assert_eq!(pos, (0, 0));
    let (pos, size) = shrunk_geometry((0, 0, 1920, 1080), (1920.0, 1080.0).into());
    assert_eq!(pos, (1920 - size.0, 1080 - size.1));
}

#[test]
fn shrunk_window_on_second_monitor() {
    let (pos, size) = shrunk_geometry((1920, 0, 1280, 720), (1920.0 + 640.0, 360.0).into());
    assert_eq!(size, (640, 360));
    assert_eq!(pos, (1920 + 320, 180));
}

#[test]
fn a_maximized_window_comes_loose_when_pulled_down() {
    let start = (500.0, 15.0).into();
    assert!(!pulled_loose(start, (500.0, 40.0).into()));
    // sideways is not enough
    assert!(!pulled_loose(start, (900.0, 20.0).into()));
    assert!(pulled_loose(start, (520.0, 60.0).into()));
}
