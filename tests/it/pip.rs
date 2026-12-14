//! Tests for `jff_wm::primitives::pip`.

use jff_wm::primitives::geom::Edges;
use jff_wm::primitives::pip::{
    bounds, fit_to_bounds, keep_inside, resized, start_pos, MARGIN, MIN_SIDE,
};

const AREA: (i32, i32, i32, i32) = (1920, 0, 1920, 1080);
const BR: Edges = Edges {
    left: false,
    right: true,
    top: false,
    bottom: true,
};
const TL: Edges = Edges {
    left: true,
    right: false,
    top: true,
    bottom: false,
};
const RIGHT: Edges = Edges {
    left: false,
    right: true,
    top: false,
    bottom: false,
};

#[test]
fn bounds_are_half_of_the_output() {
    assert_eq!(bounds((1920, 1080)), (960, 540));
    assert_eq!(bounds((1, 1)), (1, 1));
}

#[test]
fn starts_at_the_bottom_right() {
    assert_eq!(
        start_pos(AREA, (400, 225), MARGIN),
        (1920 + 1920 - 400 - 16, 1080 - 225 - 16)
    );
}

#[test]
fn keep_inside_pulls_back_and_pins_a_big_pip() {
    assert_eq!(keep_inside((0, -50), (400, 225), AREA, 0), (1920, 0));
    assert_eq!(
        keep_inside((5000, 5000), (400, 225), AREA, 0),
        (3840 - 400, 1080 - 225)
    );
    assert_eq!(keep_inside((10, 10), (5000, 5000), AREA, 0), (1920, 0));
}

#[test]
fn resize_keeps_the_aspect_ratio() {
    let (pos, size) = resized((100, 100), (400, 200), (100, 0), RIGHT, (960, 540));
    assert_eq!(size, (500, 250));
    assert_eq!(pos, (100, 100));
    let (_, size) = resized((100, 100), (400, 200), (80, 10), BR, (960, 540));
    assert_eq!(size, (480, 240));
}

#[test]
fn resize_stays_within_the_bounds_and_the_minimum() {
    let (_, size) = resized((0, 0), (400, 200), (5000, 0), RIGHT, (960, 540));
    assert_eq!(size, (960, 480));
    let (_, size) = resized((0, 0), (400, 200), (-5000, 0), RIGHT, (960, 540));
    assert!(size.0 >= MIN_SIDE && size.1 >= MIN_SIDE);
    assert_eq!(size.0 * 200, size.1 * 400);
}

#[test]
fn resize_from_the_top_left_moves_the_pip() {
    let (pos, size) = resized((500, 500), (400, 200), (-100, 0), TL, (960, 540));
    assert_eq!(size, (500, 250));
    assert_eq!(pos, (400, 450));
}

#[test]
fn resize_without_an_edge_changes_nothing() {
    let none = Edges::default();
    assert_eq!(
        resized((7, 8), (400, 200), (50, 50), none, (960, 540)),
        ((7, 8), (400, 200))
    );
}

#[test]
fn fit_to_bounds_keeps_the_aspect_ratio_and_never_grows() {
    assert_eq!(fit_to_bounds((1792, 1008), (1280, 540)), (960, 540));
    assert_eq!(fit_to_bounds((400, 300), (1280, 540)), (400, 300));
    assert_eq!(fit_to_bounds((0, 0), (1280, 540)), (1280, 540));
}
