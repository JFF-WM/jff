//! A finger as a mouse, for apps without touch.

use std::time::{Duration, Instant};

use jff_wm::primitives::touch_mouse::{Lifted, Moved, TouchMouse, LONG_PRESS};

const AT: (f64, f64) = (100.0, 100.0);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_tap_clicks_when_it_lifts() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    assert!(!mouse.down(AT, false, t0));
    assert_eq!(mouse.moved((103.0, 104.0)), Moved::Nothing);
    assert_eq!(mouse.up(t0 + ms(80)), Lifted::Click);
    assert_eq!(mouse.up(t0 + ms(90)), Lifted::Nothing);
}

#[test]
fn a_drag_scrolls_one_way() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    mouse.down(AT, false, t0);
    // what it took to tell is not scrolled
    assert_eq!(mouse.moved((101.0, 85.0)), Moved::Nothing);
    assert_eq!(mouse.moved((109.0, 65.0)), Moved::Scroll(0.0, -20.0));
    assert!(!mouse.long_press(t0 + ms(900)));
    assert_eq!(mouse.up(t0 + ms(950)), Lifted::ScrollEnd { across: false });
    // a drag is no first tap
    assert!(!mouse.down(AT, false, t0 + ms(1000)));
}

#[test]
fn a_rest_is_a_right_click_once() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    mouse.down(AT, false, t0);
    assert!(!mouse.long_press(t0 + ms(300)));
    assert!(mouse.long_press(t0 + LONG_PRESS));
    assert!(!mouse.long_press(t0 + LONG_PRESS * 2));
    assert_eq!(mouse.moved((200.0, 100.0)), Moved::Nothing);
    assert_eq!(mouse.up(t0 + ms(900)), Lifted::Nothing);
}

#[test]
fn a_tap_and_a_drag_hold_the_button() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    mouse.down(AT, false, t0);
    mouse.up(t0 + ms(60));
    // what jff does after every lift
    mouse.cancel();
    assert!(mouse.down((104.0, 98.0), false, t0 + ms(200)));
    assert_eq!(mouse.moved((160.0, 98.0)), Moved::Pointer);
    assert_eq!(mouse.up(t0 + ms(500)), Lifted::Nothing);

    // not when it lands elsewhere, or late
    mouse.down(AT, false, t0 + ms(1000));
    mouse.up(t0 + ms(1050));
    assert!(!mouse.down((160.0, 100.0), false, t0 + ms(1100)));
    mouse.up(t0 + ms(1150));
    assert!(!mouse.down((160.0, 100.0), false, t0 + ms(1600)));
}

#[test]
fn a_direct_one_presses_at_once() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    assert!(mouse.down(AT, true, t0));
    assert_eq!(mouse.moved((101.0, 100.0)), Moved::Pointer);
    assert!(!mouse.long_press(t0 + ms(900)));
    // the overview asks this one
    assert!(mouse.rested(t0 + ms(900)));
    mouse.moved((150.0, 100.0));
    assert!(!mouse.rested(t0 + ms(900)));
}

#[test]
fn a_cancel_owes_no_click() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    mouse.down(AT, false, t0);
    assert_eq!(mouse.cancel(), Lifted::Nothing);
    mouse.down(AT, false, t0);
    mouse.moved((100.0, 150.0));
    assert_eq!(mouse.cancel(), Lifted::ScrollEnd { across: false });
}
