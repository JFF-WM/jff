//! Tests for the rules of an output view (`jff_wm::primitives::output_view`).

use jff_wm::primitives::output_view::{
    check_size, even, fills_host, fit, follow_size, is_shown, plan, slot_origin, Pending, ViewMap,
    DEBOUNCE_MS, MAX_SIDE, ORIGIN_X, SLOT_STRIDE,
};

#[test]
fn without_a_size_the_view_is_most_of_the_room_and_the_output_follows_it() {
    let p = plan((0, 0, 1920, 1080), None).expect("plans");
    assert!(!p.fixed);
    assert_eq!((p.rect.2, p.rect.3), (1152, 648));
    // In the middle of the room.
    assert_eq!((p.rect.0, p.rect.1), (384, 216));
    assert_eq!(p.output_size, (1152, 648));
}

#[test]
fn the_output_of_a_followed_view_has_even_sides() {
    let p = plan((0, 0, 1001, 701), None).expect("plans");
    assert_eq!(p.output_size.0 % 2, 0);
    assert_eq!(p.output_size.1 % 2, 0);
    assert!(p.output_size.0 <= p.rect.2 && p.output_size.1 <= p.rect.3);
}

#[test]
fn a_size_that_fits_keeps_its_size_and_stays_fixed() {
    let p = plan((100, 50, 2560, 1440), Some((1280, 720))).expect("plans");
    assert!(p.fixed);
    assert_eq!(p.output_size, (1280, 720));
    assert_eq!((p.rect.2, p.rect.3), (1280, 720));
    assert_eq!((p.rect.0, p.rect.1), (100 + 640, 50 + 360));
}

#[test]
fn a_size_too_big_for_the_room_shrinks_the_view_but_not_the_output() {
    let p = plan((0, 0, 1920, 1080), Some((3840, 2160))).expect("plans");
    assert!(p.fixed);
    assert_eq!(p.output_size, (3840, 2160));
    assert!(p.rect.2 <= 1728 && p.rect.3 <= 972);
    // The same proportions.
    assert_eq!(p.rect.2 * 9, p.rect.3 * 16);
}

#[test]
fn sizes_an_output_can_not_have_are_refused() {
    assert!(check_size((100, 100)).is_err());
    assert!(check_size((1920, 100)).is_err());
    assert!(check_size((MAX_SIDE + 1, 1080)).is_err());
    assert_eq!(check_size((320, 200)), Ok((320, 200)));
    assert!(plan((0, 0, 1920, 1080), Some((10, 10))).is_err());
}

#[test]
fn a_monitor_with_no_room_has_no_view() {
    assert!(plan((0, 0, 0, 0), None).is_err());
}

#[test]
fn every_slot_is_far_from_the_monitors_and_from_the_others() {
    assert_eq!(slot_origin(0), (ORIGIN_X, 0));
    assert_eq!(slot_origin(2).0 - slot_origin(1).0, SLOT_STRIDE);
    // Even the largest output leaves room before the next slot.
    assert!(SLOT_STRIDE > MAX_SIDE);
    assert_eq!(even(1001), 1000);
}

#[test]
fn an_output_a_pixel_off_is_cut_not_scaled() {
    let f = fit((10, 10, 1151, 647), (1150, 646));
    assert_eq!(f.factor, (1.0, 1.0));
    assert_eq!(f.crop, (1150, 646));
    let f = fit((0, 0, 1000, 600), (1000, 600));
    assert_eq!((f.crop, f.factor), ((1000, 600), (1.0, 1.0)));
}

#[test]
fn a_fixed_output_is_scaled_to_the_view() {
    let f = fit((0, 0, 1728, 972), (3840, 2160));
    assert_eq!(f.crop, (3840, 2160));
    assert!((f.factor.0 - 0.45).abs() < 1e-9 && (f.factor.1 - 0.45).abs() < 1e-9);
}

#[test]
fn a_view_is_drawn_only_when_it_can_be_seen() {
    let host = (0, 0, 1920, 1080);
    assert!(is_shown((100, 100, 800, 600), host, false, false));
    assert!(!is_shown((100, 100, 800, 600), host, true, false));
    assert!(!is_shown((100, 100, 800, 600), host, false, true));
    assert!(!is_shown((2000, 100, 800, 600), host, false, false));
}

#[test]
fn a_followed_output_takes_the_view_size_with_even_sides() {
    assert_eq!(follow_size((0, 0, 1001, 701)), (1000, 700));
    assert_eq!(follow_size((0, 0, 10, 10)), (320, 200));
    assert_eq!(follow_size((0, 0, 99999, 400)), (MAX_SIDE, 400));
}

#[test]
fn a_size_is_applied_once_it_has_stood_still() {
    let mut pending = Pending::default();
    pending.note((800, 600), (1000, 700), 0);
    assert_eq!(pending.due(DEBOUNCE_MS - 1), None);
    // The edge moves again: the wait starts over.
    pending.note((820, 600), (1000, 700), 50);
    assert_eq!(pending.due(DEBOUNCE_MS), None);
    assert_eq!(pending.wait(60), Some(DEBOUNCE_MS - 10));
    assert_eq!(pending.due(50 + DEBOUNCE_MS), Some((820, 600)));
    assert_eq!(pending.due(1000), None);
    assert_eq!(pending.wait(1000), None);
}

#[test]
fn asking_again_for_the_same_size_does_not_restart_the_wait() {
    let mut pending = Pending::default();
    pending.note((800, 600), (1000, 700), 0);
    pending.note((800, 600), (1000, 700), 70);
    assert_eq!(pending.due(DEBOUNCE_MS), Some((800, 600)));
}

#[test]
fn going_back_to_the_current_size_cancels_the_change() {
    let mut pending = Pending::default();
    pending.note((800, 600), (1000, 700), 0);
    pending.note((1000, 700), (1000, 700), 10);
    assert_eq!(pending.due(500), None);
}

#[test]
fn a_view_that_is_the_monitor_with_an_output_of_its_size_fills_it() {
    let host = (0, 0, 1920, 1080);
    assert!(fills_host(host, host, (1920, 1080), 1.0, 1.0));
}

#[test]
fn a_view_smaller_or_moved_does_not_fill_the_monitor() {
    let host = (0, 0, 1920, 1080);
    assert!(!fills_host(
        (10, 0, 1910, 1080),
        host,
        (1910, 1080),
        1.0,
        1.0
    ));
    assert!(!fills_host(
        (0, 0, 1920, 1078),
        host,
        (1920, 1078),
        1.0,
        1.0
    ));
    // A monitor that is not at the origin of the space: the view must be at its place too.
    let second = (1920, 0, 1920, 1080);
    assert!(!fills_host(
        (0, 0, 1920, 1080),
        second,
        (1920, 1080),
        1.0,
        1.0
    ));
    assert!(fills_host(second, second, (1920, 1080), 1.0, 1.0));
}

#[test]
fn an_output_a_pixel_off_the_view_is_cut_or_scaled_so_it_does_not_fill() {
    // `fit` keeps such a picture 1:1 by cutting, but a cut picture is not the buffer as it is.
    let host = (0, 0, 1921, 1081);
    assert!(!fills_host(host, host, (1920, 1080), 1.0, 1.0));
    assert!(!fills_host(host, host, (1922, 1082), 1.0, 1.0));
}

#[test]
fn a_scaled_monitor_or_output_never_fills_the_monitor() {
    let host = (0, 0, 1920, 1080);
    assert!(!fills_host(host, host, (1920, 1080), 2.0, 1.0));
    assert!(!fills_host(host, host, (1920, 1080), 1.0, 1.5));
    assert!(!fills_host(host, host, (1920, 1080), 1.25, 1.25));
}

#[test]
fn a_one_to_one_view_maps_points_by_the_offset_alone() {
    let area = (ORIGIN_X, 0, 800, 600);
    let map = ViewMap::new((100, 50, 800, 600), area);
    assert_eq!(map.to_view((100.0, 50.0)), (f64::from(ORIGIN_X), 0.0));
    assert_eq!(
        map.to_host((f64::from(ORIGIN_X) + 10.0, 20.0)),
        (110.0, 70.0)
    );
}

#[test]
fn the_map_goes_both_ways() {
    let area = (ORIGIN_X, 0, 1600, 900);
    let map = ViewMap::new((200, 100, 800, 450), area);
    let host = (433.5, 217.25);
    let back = map.to_host(map.to_view(host));
    assert!((back.0 - host.0).abs() < 1e-9 && (back.1 - host.1).abs() < 1e-9);
}

#[test]
fn a_view_shows_only_its_own_rectangle() {
    let area = (ORIGIN_X, 0, 800, 600);
    let map = ViewMap::new((100, 50, 800, 600), area);
    assert!(map.shows((100.0, 50.0)));
    assert!(map.shows((899.0, 649.0)));
    assert!(!map.shows((99.0, 50.0)));
    assert!(!map.shows((900.0, 300.0)));
}

#[test]
fn the_map_has_no_edges_so_a_drag_that_leaves_the_view_goes_on() {
    let area = (ORIGIN_X, 0, 800, 600);
    let map = ViewMap::new((100, 50, 800, 600), area);
    let out = map.to_view((-500.0, -500.0));
    assert_eq!(out, (f64::from(ORIGIN_X) - 600.0, -550.0));
    assert!(!map.shows((-500.0, -500.0)));
}

#[test]
fn a_surface_origin_makes_the_local_position_right_on_a_scaled_view() {
    let area = (ORIGIN_X, 0, 1600, 900);
    let map = ViewMap::new((0, 0, 800, 450), area);
    let host = (400.0, 225.0);
    let loc = (f64::from(ORIGIN_X) + 100.0, 50.0);
    let origin = map.surface_origin(host, loc);
    let at = map.to_view(host);
    // the client sees pointer minus origin, which is its position in its own surface
    assert!(((host.0 - origin.0) - (at.0 - loc.0)).abs() < 1e-9);
    assert!(((host.1 - origin.1) - (at.1 - loc.1)).abs() < 1e-9);
}
