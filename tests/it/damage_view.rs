//! Tests for `jff_wm::feature::damage_view`.

use jff_wm::feature::damage_view::{Marks, HOLD};
use smithay::utils::{Physical, Rectangle};
use std::time::{Duration, Instant};

fn part(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
    Rectangle::new((x, y).into(), (w, h).into())
}

#[test]
fn a_part_stays_marked_for_a_moment() {
    let start = Instant::now();
    let later = |ms| start + Duration::from_millis(ms);
    let mut marks = Marks::default();
    marks.note(&[part(0, 0, 10, 10)], start);
    marks.note(&[], later(100));
    assert_eq!(marks.parts(), [part(0, 0, 10, 10)]);
    // drawn again: it stays, and there is still one mark
    marks.note(&[part(0, 0, 10, 10)], later(100));
    marks.note(&[], start + HOLD);
    assert_eq!(marks.parts().len(), 1);
    assert_eq!(marks.due(), Some(later(100) + HOLD));
    marks.note(&[], later(100) + HOLD);
    assert!(marks.parts().is_empty());
    assert_eq!(marks.due(), None);
}

#[test]
fn a_bigger_part_takes_the_place_of_the_ones_inside() {
    let now = Instant::now();
    let mut marks = Marks::default();
    marks.note(&[part(5, 5, 10, 10), part(200, 0, 10, 10)], now);
    marks.note(&[part(0, 0, 100, 100), part(0, 0, 0, 0)], now);
    assert_eq!(marks.parts(), [part(200, 0, 10, 10), part(0, 0, 100, 100)]);
}

#[test]
fn there_are_not_too_many_marks() {
    let now = Instant::now();
    let mut marks = Marks::default();
    for x in 0..500 {
        marks.note(&[part(x * 20, 0, 10, 10)], now);
    }
    assert!(marks.parts().len() <= 48);
}
