//! Tests for `jff_wm::feature::control`: who may use the computer, and who answers that.

use std::time::{Duration, Instant};

use jff_wm::feature::control::{
    buttons, parse, Control, ControlCmd, ASK_TIME, DEFAULT_MINUTES, REST, TOO_SOON,
};
use jff_wm::ipc::{parse_request, Request};

const MONITOR: (i32, i32, i32, i32) = (1920, 0, 1920, 1080);
const ENTER: u32 = 28;
const ESC: u32 = 1;
const RIGHT: u32 = 106;

fn asked(now: Instant) -> Control {
    let mut control = Control::default();
    control.ask("a test", 5, now).unwrap();
    control
}

fn yes_button() -> smithay::utils::Point<f64, smithay::utils::Logical> {
    let (x, y, w, h) = buttons(MONITOR).1;
    (f64::from(x + w / 2), f64::from(y + h / 2)).into()
}

#[test]
fn nothing_is_allowed_before_the_answer() {
    let now = Instant::now();
    assert!(!Control::default().is_on());
    let mut control = asked(now);
    assert!(control.is_asking() && !control.is_on());
    assert!(!control.answer(true, now + TOO_SOON / 2));
    assert!(control.answer(true, now + TOO_SOON));
    assert!(control.is_on());
}

#[test]
fn it_ends_by_itself() {
    let now = Instant::now();
    let mut control = asked(now);
    assert!(!control.expire(now + ASK_TIME / 2));
    assert!(control.expire(now + ASK_TIME));
    assert!(!control.shown());

    let mut control = asked(now);
    let start = now + TOO_SOON;
    control.answer(true, start);
    assert!(!control.expire(start + Duration::from_secs(299)));
    assert!(control.expire(start + Duration::from_secs(300)));
    assert!(!control.is_on());
}

#[test]
fn a_no_lasts_a_while() {
    let now = Instant::now() + TOO_SOON;
    let mut control = asked(now - TOO_SOON);
    control.answer(false, now);
    assert!(control.ask("a test", 5, now + REST / 2).is_err());
    assert!(control.ask("a test", 5, now + REST).is_ok());
}

#[test]
fn a_click_counts_where_the_mouse_put_the_pointer() {
    let mut control = asked(Instant::now());
    let at = yes_button();
    assert_eq!(control.press(at, MONITOR, true), None, "not moved there");
    control.aim((2000.0, 10.0).into(), MONITOR);
    assert_eq!(control.press(at, MONITOR, true), None, "moved elsewhere");
    control.aim(at, MONITOR);
    assert_eq!(control.press(at, MONITOR, false), None, "a made up mouse");
    assert_eq!(control.press(at, MONITOR, true), Some(true));
}

#[test]
fn enter_needs_a_button_marked_with_the_keyboard() {
    let mut control = asked(Instant::now());
    assert_eq!(control.key(ENTER, true), None);
    control.aim(yes_button(), MONITOR);
    assert_eq!(control.key(ENTER, true), None);
    assert_eq!(control.key(RIGHT, true), None);
    assert_eq!(control.key(ENTER, false), None, "a made up keyboard");
    assert_eq!(control.key(ENTER, true), Some(true));
    assert_eq!(control.key(ESC, false), Some(false));
}

#[test]
fn only_some_requests_are_covered() {
    for line in [
        "click left",
        "type-key ctrl+t",
        "window list",
        "focus 3",
        "workspace 2",
    ] {
        assert!(parse("do", line).is_ok(), "{line}");
    }
    for line in [
        "spawn-sh true",
        "spawn true",
        "quit",
        "restart",
        "dpms off",
        "output off DP-1",
        "clipboard-history",
        "control ask me",
        "watch",
    ] {
        assert!(parse("do", line).is_err(), "{line}");
    }
}

#[test]
fn the_words_of_ask() {
    let ask = |name: &str, minutes| Ok(Request::Control(ControlCmd::Ask(name.into(), minutes)));
    assert_eq!(parse_request("control ask My AI 5"), ask("My AI", 5));
    assert_eq!(
        parse_request("control ask My AI"),
        ask("My AI", DEFAULT_MINUTES)
    );
    assert!(parse_request("control ask").is_err());
    assert!(parse_request("control ask me 0").is_err());
    assert!(parse_request("control ask me 600").is_err());
    assert!(parse_request("control-nonsense").is_err());
}
