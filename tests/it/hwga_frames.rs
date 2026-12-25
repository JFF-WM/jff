//! Tests for `jff_wm::primitives::hwga_frames`. What it counts is kept per thread, so each test
//! has its own.

use std::time::Duration;

use jff_wm::primitives::hwga_frames::{
    app, frame_queued, frame_shown, input, json_fields, last_json, last_table, pass, picture,
    reason, table,
};
use jff_wm::primitives::json_read::{parse, Json};

const REFRESH: Duration = Duration::from_millis(10);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn fields() -> Json {
    let text = format!("{{{}}}", json_fields());
    parse(&text).unwrap_or_else(|| panic!("{text}"))
}

fn first(reply: &Json, list: &str, key: &str) -> f64 {
    match reply.get(list).unwrap().as_array().unwrap()[0].get(key) {
        Some(Json::Num(n)) => *n,
        other => panic!("{list} {key}: {other:?}"),
    }
}

#[test]
fn a_frame_after_its_refresh_is_late_and_says_why() {
    let frame = |due, shown| {
        frame_queued("DP-1", ms(due - 5), ms(due), REFRESH, false);
        frame_shown("DP-1", ms(shown));
    };
    frame(100, 100);
    // within half a refresh: the clocks are not that exact
    frame(110, 114);
    pass(ms(8), vec![("blur", ms(6)), ("border", ms(2))]);
    frame(120, 141);
    // a vblank no frame was waiting for
    frame_shown("DP-1", ms(500));

    let reply = fields();
    assert_eq!(first(&reply, "monitors", "frames"), 3.0);
    assert_eq!(first(&reply, "monitors", "late"), 1.0);
    assert_eq!(first(&reply, "monitors", "missed"), 2.0);
    assert_eq!(first(&reply, "monitors", "worst_us"), 21_000.0);
    let table = table(&reply);
    assert!(
        table.contains("DP-1 21.0 ms late, a pass of 8.0 ms: blur 6.0, border 2.0"),
        "{table}"
    );
}

#[test]
fn a_late_frame_without_a_long_pass_is_not_blamed_on_jff() {
    pass(ms(1), vec![("blur", ms(1))]);
    frame_queued("DP-1", ms(5), ms(10), REFRESH, false);
    frame_shown("DP-1", ms(30));
    let table = table(&fields());
    assert!(table.contains("jff was quick"), "{table}");
}

#[test]
fn each_app_has_its_commits() {
    app("kitty", ms(1), 0);
    app("firefox", ms(3), 2 << 20);
    app("kitty", ms(1), 1 << 20);
    let reply = fields();
    let apps = reply.get("apps").unwrap().as_array().unwrap();
    let names: Vec<_> = apps
        .iter()
        .map(|app| app.get("name").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(names, ["firefox", "kitty"]);
    assert_eq!(apps[1].get("commits"), Some(&Json::Num(2.0)));
    assert!(table(&reply).contains("2 MB  firefox"), "{}", table(&reply));
}

#[test]
fn the_last_seconds_are_told_in_order() {
    pass(ms(2), vec![("first", ms(2))]);
    input(ms(1), ms(2));
    frame_queued("DP-1", ms(5), ms(10), REFRESH, true);
    frame_shown("DP-1", ms(25));
    pass(ms(3), vec![("second", ms(3))]);
    let text = last_table(&last_json()).unwrap();
    let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    assert!(at("first 2.0") < at("LATE FRAME on DP-1") && at("LATE FRAME") < at("second 3.0"));
    assert_eq!(text.lines().count(), 3, "{text}");
}

#[test]
fn a_frame_without_a_new_picture_says_who_asked_for_it() {
    let frame = |at| frame_queued("DP-1", ms(at), ms(at + 6), REFRESH, true);
    // nothing draws yet
    reason("why: to be safe");
    frame(0);
    picture();
    reason("why: commit");
    frame(10);
    reason("why: animation");
    frame(20);
    picture();
    picture();
    picture();
    frame(30);

    let reply = fields();
    assert_eq!(first(&reply, "monitors", "repeated"), 1.0);
    assert_eq!(first(&reply, "monitors", "replaced"), 2.0);
    let table = table(&reply);
    assert!(
        table.contains("DP-1 frame without a new one of the window: why: animation\n"),
        "{table}"
    );
}

#[test]
fn a_late_frame_names_the_other_monitor_that_drew() {
    let late = |due| {
        frame_queued("DP-1", ms(due - 5), ms(due), REFRESH, false);
        frame_shown("DP-1", ms(due + 20));
    };
    late(10);
    assert!(!table(&fields()).contains("got a frame"));
    frame_queued("HDMI-A-1", ms(40), ms(50), REFRESH, false);
    late(60);
    let table = table(&fields());
    assert!(
        table.contains("HDMI-A-1 got a frame at that time"),
        "{table}"
    );
}
