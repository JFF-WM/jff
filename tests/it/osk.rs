//! When the on-screen keyboard comes and goes.

use std::time::{Duration, Instant};

use jff_wm::config::{Action, Config};
use jff_wm::ipc::{parse_request, Request};
use jff_wm::primitives::osk::{Osk, Step, LINGER};

const AT: (f64, f64) = (100.0, 100.0);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A tap on a field that was not on yet, the keyboard is up.
fn shown(now: Instant) -> Osk {
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.field_on();
    osk.up(now);
    assert_eq!(osk.step(true, false, false, now), Step::Show);
    osk
}

#[test]
fn a_tap_that_turns_a_field_on_shows_it() {
    let now = Instant::now();
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.field_on();
    // not while the finger is down, it may still scroll
    assert_eq!(osk.step(true, false, true, now), Step::Nothing);
    osk.up(now);
    assert_eq!(osk.step(true, false, false, now), Step::Show);
    assert_eq!(osk.step(true, false, false, now), Step::Nothing);

    // the app may answer after the finger lifted, but not much later
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.up(now);
    osk.field_on();
    assert_eq!(osk.step(true, false, false, now + ms(300)), Step::Show);
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.up(now);
    osk.field_on();
    assert_eq!(osk.step(true, false, false, now + ms(900)), Step::Nothing);
}

#[test]
fn a_field_without_a_tap_does_not() {
    let mut osk = Osk::default();
    osk.field_on();
    assert_eq!(osk.step(true, true, false, Instant::now()), Step::Nothing);
}

#[test]
fn a_field_that_was_on_needs_the_tap_on_it() {
    let now = Instant::now();
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.up(now);
    assert_eq!(osk.step(true, false, false, now), Step::Nothing);
    assert_eq!(osk.step(true, true, false, now), Step::Show);
}

#[test]
fn a_scroll_or_more_fingers_are_not_a_tap() {
    let now = Instant::now();
    let mut osk = Osk::default();
    osk.down(AT, true);
    osk.moved((100.0, 140.0));
    osk.field_on();
    osk.up(now);
    assert_eq!(osk.step(true, true, false, now), Step::Nothing);
    osk.down(AT, true);
    osk.down((200.0, 100.0), false);
    osk.field_on();
    osk.up(now);
    assert_eq!(osk.step(true, true, false, now), Step::Nothing);
}

#[test]
fn it_goes_when_there_is_no_field_for_a_while() {
    let now = Instant::now();
    let mut osk = shown(now);
    // from one field to the next
    assert_eq!(osk.step(false, false, false, now), Step::Wait);
    assert_eq!(osk.step(true, false, false, now + ms(50)), Step::Nothing);
    // a finger on a key of the keyboard
    assert_eq!(osk.step(false, false, true, now + ms(500)), Step::Nothing);
    let left = now + ms(600);
    assert_eq!(osk.step(false, false, false, left), Step::Wait);
    assert_eq!(osk.step(false, false, false, left + ms(100)), Step::Nothing);
    assert_eq!(osk.step(false, false, false, left + LINGER), Step::Hide);
    assert!(!osk.is_shown());
}

#[test]
fn a_real_key_sends_it_away() {
    let now = Instant::now();
    let mut osk = shown(now);
    assert!(osk.real_key());
    assert!(!osk.is_shown());
    assert_eq!(osk.step(true, true, false, now), Step::Nothing);
}

#[test]
fn shown_by_hand_it_stays() {
    let now = Instant::now();
    let mut osk = Osk::default();
    assert!(osk.toggle());
    assert!(!osk.real_key());
    assert_eq!(osk.step(false, false, false, now), Step::Nothing);
    assert_eq!(osk.step(false, false, false, now + ms(900)), Step::Nothing);
    assert!(!osk.toggle());
    // by hand it goes too when a tap brought it
    let mut osk = shown(now);
    assert!(!osk.toggle());
}

#[test]
fn the_config_names_the_program() {
    assert_eq!(Config::parse("").unwrap().on_screen_keyboard(), None);
    let config = Config::parse(r#"on-screen-keyboard "wvkbd-mobintl" "-L" "300""#).unwrap();
    let argv: Vec<&str> = config
        .on_screen_keyboard()
        .unwrap()
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(argv, ["wvkbd-mobintl", "-L", "300"]);
    assert!(Config::parse("on-screen-keyboard").is_err());
    let config = Config::parse(r#"binds { bind "Super+K" { toggle-on-screen-keyboard } }"#);
    let _ = (config, Action::ToggleOnScreenKeyboard);
    assert_eq!(
        parse_request("toggle-on-screen-keyboard"),
        Ok(Request::ToggleOnScreenKeyboard)
    );
    assert!(parse_request("toggle-on-screen-keyboard on").is_err());
}
