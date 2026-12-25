//! Tests for `jff_wm::desk`.

use jff_wm::desk::{resolve, Desk, Goto, Side, WindowMode};

fn order(d: &Desk<&'static str>) -> Vec<&'static str> {
    d.top_down().map(|e| e.window).collect()
}

#[test]
fn new_windows_go_on_top_and_cascade() {
    let mut d = Desk::default();
    let a = d.add("a");
    let b = d.add("b");
    assert_eq!(order(&d), ["b", "a"]);
    assert_ne!(a, b);
}

#[test]
fn raise_reorders() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.add("c");
    d.raise_where(|w| *w == "a");
    assert_eq!(order(&d), ["a", "c", "b"]);
}

#[test]
fn set_pos_moves_only_the_match() {
    let mut d = Desk::default();
    let a = d.add("a");
    d.add("b");
    d.set_pos_where(|w| *w == "b", (500, 300));
    assert_eq!(d.pos_of(|w| *w == "b"), Some((500, 300)));
    assert_eq!(d.pos_of(|w| *w == "a"), Some(a));
    assert_eq!(d.pos_of(|w| *w == "zzz"), None);
}

#[test]
fn maximize_then_float_round_trips() {
    let mut d = Desk::default();
    let a = d.add("a");
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (300, 200)));
    assert!(d.is_maximized(|w| *w == "a"));
    assert_eq!(d.pos_of(|w| *w == "a"), Some((0, 0)));
    assert!(d.set_mode_where(
        |w| *w == "a",
        WindowMode::Snapped(Side::Left),
        (0, 0),
        (999, 999)
    ));
    assert!(!d.is_maximized(|w| *w == "a"));
    assert_eq!(d.float_where(|w| *w == "a"), Some((300, 200)));
    assert_eq!(d.pos_of(|w| *w == "a"), Some(a));
    assert!(d.is_floating(|w| *w == "a"));
    assert_eq!(d.float_where(|w| *w == "a"), None);
}

#[test]
fn floating_is_not_a_mode_to_set() {
    let mut d = Desk::default();
    d.add("a");
    assert!(!d.set_mode_where(|w| *w == "a", WindowMode::Floating, (0, 0), (1, 1)));
    assert!(!d.set_mode_where(|w| *w == "zzz", WindowMode::Maximized, (0, 0), (1, 1)));
}

#[test]
fn fullscreen_goes_back_to_the_mode_before_it() {
    let mut d = Desk::default();
    d.add("a");
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (300, 200)));
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Fullscreen, (0, 0), (900, 900)));
    assert!(!d.is_maximized(|w| *w == "a"));
    assert_eq!(
        d.mode_after_fullscreen(|w| *w == "a"),
        WindowMode::Maximized
    );
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (900, 900)));
    assert_eq!(d.float_where(|w| *w == "a"), Some((300, 200)));
    assert_eq!(d.mode_after_fullscreen(|w| *w == "a"), WindowMode::Floating);
}

#[test]
fn floating_in_place_keeps_position_and_hands_back_the_old_geometry() {
    let mut d = Desk::default();
    let a = d.add("a");
    assert_eq!(d.float_in_place_where(|w| *w == "a"), None);
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (300, 200)));
    d.set_pos_where(|w| *w == "a", (700, 400));
    assert_eq!(d.float_in_place_where(|w| *w == "a"), Some((a, (300, 200))));
    assert!(d.is_floating(|w| *w == "a"));
    assert_eq!(d.pos_of(|w| *w == "a"), Some((700, 400)));
}

#[test]
fn restore_changes_only_while_not_floating() {
    let mut d = Desk::default();
    d.add("a");
    d.set_restore_pos_where(|w| *w == "a", (5, 5));
    d.set_restore_where(|w| *w == "a", ((1, 1), (2, 2)));
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (300, 200)));
    d.set_restore_pos_where(|w| *w == "a", (2000, 70));
    assert_eq!(d.float_where(|w| *w == "a"), Some((300, 200)));
    assert_eq!(d.pos_of(|w| *w == "a"), Some((2000, 70)));
    assert!(d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (300, 200)));
    d.set_restore_where(|w| *w == "a", ((9, 9), (50, 60)));
    assert_eq!(d.float_where(|w| *w == "a"), Some((50, 60)));
    assert_eq!(d.pos_of(|w| *w == "a"), Some((9, 9)));
}

#[test]
fn fitted_fires_once() {
    let mut d = Desk::default();
    d.add("a");
    assert!(d.mark_fitted_where(|w| *w == "a"));
    assert!(!d.mark_fitted_where(|w| *w == "a"));
    assert!(!d.mark_fitted_where(|w| *w == "nope"));
}

#[test]
fn only_the_current_workspace_is_visible() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.set_current(1);
    // New windows land on the workspace being shown, and cascade from its start.
    let c = d.add("c");
    assert_eq!(c, (40, 40));
    assert_eq!(order(&d), ["c"]);
    assert_eq!(d.all_top_down().count(), 3);
    d.set_current(0);
    assert_eq!(order(&d), ["b", "a"]);
    assert_eq!(d.workspace_of(|w| *w == "c"), Some(1));
    assert_eq!(d.workspace_of(|w| *w == "zzz"), None);
    assert_eq!(d.count_on(0), 2);
}

#[test]
fn moving_a_window_changes_what_is_visible() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    assert!(d.move_to_workspace(|w| *w == "b", 2));
    assert_eq!(order(&d), ["a"]);
    d.set_current(2);
    assert_eq!(order(&d), ["b"]);
    assert!(!d.move_to_workspace(|w| *w == "zzz", 0));
    // Raising keeps workspaces apart.
    d.raise_where(|w| *w == "a");
    assert_eq!(order(&d), ["b"]);
}

#[test]
fn fewer_workspaces_fold_into_the_last() {
    let mut d = Desk::default();
    d.add("a");
    d.set_current(5);
    d.add("b");
    d.clamp_workspaces(3);
    assert_eq!(d.current(), 2);
    assert_eq!(order(&d), ["b"]);
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(0));
    d.clamp_workspaces(0);
    assert_eq!(d.current(), 0);
}

#[test]
fn goto_wraps_and_clamps() {
    assert_eq!(resolve(Goto::To(2), 0, 9), 2);
    assert_eq!(resolve(Goto::To(20), 0, 9), 8);
    assert_eq!(resolve(Goto::Next, 8, 9), 0);
    assert_eq!(resolve(Goto::Prev, 0, 9), 8);
    assert_eq!(resolve(Goto::Next, 0, 1), 0);
    assert_eq!(resolve(Goto::Prev, 3, 0), 0);
}

#[test]
fn remove_drops_window() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.remove_where(|w| *w == "a");
    assert_eq!(order(&d), ["b"]);
    assert_eq!(d.len(), 1);
}

fn per_output_desk() -> Desk<&'static str> {
    let mut d = Desk::default();
    d.set_per_output(true, "");
    d
}

#[test]
fn shared_workspaces_ignore_the_monitor() {
    let mut d = Desk::default();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.set_current_on("left", 1);
    // One workspace for everyone: both monitors moved, nothing is visible any more.
    assert_eq!(d.current_on("right"), 1);
    assert_eq!(order(&d), Vec::<&str>::new());
    assert!(!d.per_output());
}

#[test]
fn each_monitor_shows_its_own_workspace() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.set_current_on("left", 1);
    assert_eq!(d.current_on("left"), 1);
    assert_eq!(d.current_on("right"), 0);
    // Switching the left monitor hides only its windows.
    assert_eq!(order(&d), ["b"]);
    // New windows land on the workspace their monitor shows.
    d.add_on("c", "left");
    assert_eq!(d.workspace_of(|w| *w == "c"), Some(1));
    assert_eq!(order(&d), ["c", "b"]);
    assert_eq!(d.home_of(|w| *w == "c"), Some(("left".to_owned(), 1)));
}

#[test]
fn cascade_counts_only_the_monitor() {
    let mut d = per_output_desk();
    let first = d.add_on("a", "left");
    let other = d.add_on("b", "right");
    assert_eq!(first, other);
    assert_ne!(first, d.add_on("c", "left"));
}

#[test]
fn a_shown_window_that_changes_monitor_follows_its_workspace() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.set_current_on("right", 3);
    d.assign_outputs(|_| Some("right".to_owned()));
    assert_eq!(d.home_of(|w| *w == "a"), Some(("right".to_owned(), 3)));
    assert_eq!(order(&d), ["a"]);
}

#[test]
fn a_hidden_window_that_changes_monitor_keeps_its_workspace() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.set_current_on("left", 2);
    // "a" is on workspace 0 of the left monitor, which shows 2: hidden.
    d.assign_outputs(|_| Some("right".to_owned()));
    assert_eq!(d.home_of(|w| *w == "a"), Some(("right".to_owned(), 0)));
    // The right monitor shows 0, so it turns up there.
    assert_eq!(order(&d), ["a"]);
    // A monitor that is gone is remembered: "b" was shown there, so it lands on the workspace
    // the left monitor shows.
    let mut d = per_output_desk();
    d.set_current_on("gone", 2);
    d.add_on("b", "gone");
    d.assign_outputs(|_| Some("left".to_owned()));
    assert_eq!(d.workspace_of(|w| *w == "b"), Some(0));
}

#[test]
fn assigning_outputs_does_nothing_for_shared_workspaces() {
    let mut d = Desk::default();
    d.add_on("a", "left");
    d.assign_outputs(|_| Some("right".to_owned()));
    assert_eq!(d.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
}

#[test]
fn assigning_skips_windows_without_an_answer() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.assign_outputs(|_| None);
    assert_eq!(d.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
}

#[test]
fn turning_per_output_on_keeps_the_window_and_off_follows_the_active_monitor() {
    let mut d = Desk::default();
    d.add_on("a", "left");
    d.set_current(1);
    d.add_on("b", "right");
    d.set_per_output(true, "left");
    assert_eq!(d.current_on("left"), 1);
    assert_eq!(d.current_on("right"), 1);
    assert_eq!(order(&d), ["b"]);
    d.set_current_on("left", 0);
    // "a" is on the left monitor's workspace 0 now, which it shows.
    assert_eq!(order(&d), ["b", "a"]);
    d.set_per_output(false, "left");
    assert_eq!(d.current(), 0);
    assert_eq!(d.current_on("right"), 0);
}

#[test]
fn fewer_workspaces_fold_every_monitors_workspace() {
    let mut d = per_output_desk();
    d.set_current_on("left", 7);
    d.set_current_on("right", 4);
    d.clamp_workspaces(3);
    assert_eq!(d.current_on("left"), 2);
    assert_eq!(d.current_on("right"), 2);
}

#[test]
fn set_output_where_moves_a_window_to_the_workspace_that_monitor_shows() {
    let mut d = per_output_desk();
    d.set_current_on("DP-1", 0);
    d.set_current_on("HDMI-A-2", 3);
    d.add_on("a", "DP-1");
    assert!(d.set_output_where(|w| *w == "a", "HDMI-A-2"));
    let (output, workspace) = d.home_of(|w| *w == "a").unwrap();
    assert_eq!((output.as_str(), workspace), ("HDMI-A-2", 3));
    assert!(!d.set_output_where(|w| *w == "zzz", "DP-1"));
}

#[test]
fn set_output_where_keeps_the_workspace_when_shared() {
    let mut d = Desk::default();
    d.set_current(2);
    d.add("a");
    d.set_output_where(|w| *w == "a", "DP-1");
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(2));
}

#[test]
fn stepping_skips_empty_workspaces() {
    let mut d = Desk::default();
    d.add("a");
    d.set_current(2);
    d.add("b");
    d.set_current(5);
    d.add("c");
    // 0 and 2 and 5 have windows, 1, 3, 4 and 6..9 don't.
    assert_eq!(d.step_occupied("", 0, 1, 10), 2);
    assert_eq!(d.step_occupied("", 0, 2, 10), 5);
    // Fewer occupied workspaces than steps: stop at the last one.
    assert_eq!(d.step_occupied("", 0, 5, 10), 5);
    assert_eq!(d.step_occupied("", 5, 1, 10), 5);
    assert_eq!(d.step_occupied("", 5, -1, 10), 2);
    assert_eq!(d.step_occupied("", 5, -9, 10), 0);
    assert_eq!(d.step_occupied("", 0, -1, 10), 0);
    // Starting on an empty workspace works too.
    assert_eq!(d.step_occupied("", 3, 1, 10), 5);
    assert_eq!(d.step_occupied("", 3, -1, 10), 2);
    assert_eq!(d.step_occupied("", 7, 1, 10), 7);
}

#[test]
fn stepping_only_counts_windows_of_that_monitor() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.set_current_on("right", 3);
    d.add_on("b", "right");
    assert_eq!(d.step_occupied("left", 0, 1, 10), 0);
    assert_eq!(d.step_occupied("right", 0, 1, 10), 3);
}

#[test]
fn monitors_trade_what_they_show() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.set_current_on("left", 1);
    d.set_current_on("right", 2);
    // "c" is shown on the left monitor (workspace 1), "e" on the right one (workspace 2),
    // "a" and "b" are on workspace 0 of their monitors, hidden.
    d.add_on("c", "left");
    d.add_on("e", "right");
    assert!(d.swap_monitors("left", "right"));
    assert_eq!(d.home_of(|w| *w == "c"), Some(("right".to_owned(), 2)));
    assert_eq!(d.home_of(|w| *w == "e"), Some(("left".to_owned(), 1)));
    // Each monitor still shows the workspace it showed, now with the other one's windows.
    assert_eq!(d.current_on("left"), 1);
    assert_eq!(d.current_on("right"), 2);
    assert_eq!(order(&d), ["e", "c"]);
    // Hidden windows stay where they were.
    assert_eq!(d.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
    assert_eq!(d.home_of(|w| *w == "b"), Some(("right".to_owned(), 0)));
}

#[test]
fn trading_twice_puts_everything_back() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.set_current_on("right", 3);
    d.add_on("c", "right");
    assert!(d.swap_monitors("left", "right"));
    assert!(d.swap_monitors("right", "left"));
    assert_eq!(d.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
    assert_eq!(d.home_of(|w| *w == "b"), Some(("right".to_owned(), 0)));
    assert_eq!(d.home_of(|w| *w == "c"), Some(("right".to_owned(), 3)));
}

#[test]
fn a_third_monitor_is_left_alone_by_a_trade() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.add_on("c", "middle");
    assert!(d.swap_monitors("left", "right"));
    assert_eq!(d.home_of(|w| *w == "c"), Some(("middle".to_owned(), 0)));
}

#[test]
fn trading_with_yourself_or_without_per_output_changes_nothing() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    assert!(!d.swap_monitors("left", "left"));
    assert_eq!(d.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
    let mut shared = Desk::default();
    shared.add_on("a", "left");
    assert!(!shared.swap_monitors("left", "right"));
    assert_eq!(shared.home_of(|w| *w == "a"), Some(("left".to_owned(), 0)));
}

#[test]
fn a_trade_does_not_merge_into_a_hidden_workspace() {
    let mut d = per_output_desk();
    // The right monitor shows workspace 1 and has "h" hidden on workspace 0.
    d.add_on("h", "right");
    d.set_current_on("right", 1);
    d.add_on("s", "right");
    d.add_on("a", "left");
    assert!(d.swap_monitors("left", "right"));
    // "a" lands on workspace 1 of the right monitor and "s" on workspace 0 of the left one.
    // "h", hidden on workspace 0 of the right monitor, is not mixed in with either.
    assert_eq!(d.home_of(|w| *w == "a"), Some(("right".to_owned(), 1)));
    assert_eq!(d.home_of(|w| *w == "s"), Some(("left".to_owned(), 0)));
    assert_eq!(d.home_of(|w| *w == "h"), Some(("right".to_owned(), 0)));
    assert_eq!(d.current_on("right"), 1);
}

#[test]
fn a_hidden_window_is_not_shown_but_keeps_its_place() {
    let mut d = Desk::default();
    let at = d.add("a");
    d.add("b");
    assert!(d.hide_where(|w| *w == "a", false));
    assert_eq!(order(&d), ["b"]);
    assert_eq!(d.pos_of(|w| *w == "a"), Some(at));
    assert_eq!(d.home_of(|w| *w == "a"), Some((String::new(), 0)));
    // Hiding it twice does nothing, and a window that is not there cannot be hidden.
    assert!(!d.hide_where(|w| *w == "a", false));
    assert!(!d.hide_where(|w| *w == "z", false));
}

#[test]
fn unhiding_puts_the_window_back_on_top() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.hide_where(|w| *w == "a", false);
    assert!(d.unhide_where(|w| *w == "a"));
    assert_eq!(order(&d), ["a", "b"]);
    // One that is not hidden stays where it is.
    assert!(!d.unhide_where(|w| *w == "b"));
    assert_eq!(order(&d), ["a", "b"]);
}

#[test]
fn a_hidden_container_comes_back_whole() {
    let mut d = Desk::default();
    for w in ["a", "b", "c"] {
        d.add(w);
    }
    let id = d.create_container(|w| *w == "a", None).unwrap();
    d.join_container(id, None, |w| *w == "b", 0).unwrap();
    d.set_container_focus(|w| *w == "a");
    assert!(d.hide_container(id));
    assert!(!d.hide_container(id));
    assert_eq!(order(&d), ["c"]);
    assert_eq!(d.newest_hidden(false).map(|e| e.window), Some("a"));
    assert!(d.unhide_where(|w| *w == "b"));
    assert_eq!(d.members(id).len(), 2);
    assert_eq!(order(&d).len(), 3);
    assert_eq!(order(&d).last(), Some(&"c"));
}

#[test]
fn a_window_joining_a_hidden_container_brings_it_back() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    let id = d.create_container(|w| *w == "a", None).unwrap();
    d.hide_container(id);
    d.join_container(id, None, |w| *w == "b", 0).unwrap();
    assert_eq!(order(&d).len(), 2);
}

#[test]
fn hiding_keeps_a_window_maximized() {
    let mut d = Desk::default();
    d.add("a");
    d.set_mode_where(|w| *w == "a", WindowMode::Maximized, (0, 0), (800, 600));
    d.hide_where(|w| *w == "a", false);
    d.unhide_where(|w| *w == "a");
    assert_eq!(d.mode_of(|w| *w == "a"), WindowMode::Maximized);
}

#[test]
fn hidden_windows_come_back_newest_or_oldest_first() {
    let mut d = Desk::default();
    for w in ["a", "b", "c"] {
        d.add(w);
    }
    d.hide_where(|w| *w == "b", false);
    d.hide_where(|w| *w == "a", false);
    d.hide_where(|w| *w == "c", true);
    // Minimized and scratchpad windows are kept apart.
    assert_eq!(d.newest_hidden(false).map(|e| e.window), Some("a"));
    assert_eq!(d.oldest_hidden(false).map(|e| e.window), Some("b"));
    assert_eq!(d.oldest_hidden(true).map(|e| e.window), Some("c"));
    // Put away again, a window goes to the back of the line.
    d.unhide_where(|w| *w == "b");
    d.hide_where(|w| *w == "b", false);
    assert_eq!(d.oldest_hidden(false).map(|e| e.window), Some("a"));
}

#[test]
fn a_scratchpad_window_stays_in_it_until_taken_out() {
    let mut d = Desk::default();
    d.add("a");
    d.hide_where(|w| *w == "a", true);
    d.unhide_where(|w| *w == "a");
    assert!(d.find_by(|w| *w == "a").is_some_and(|e| e.scratch));
    d.set_scratch_where(|w| *w == "a", false);
    d.hide_where(|w| *w == "a", false);
    assert!(d.oldest_hidden(true).is_none());
    assert_eq!(d.oldest_hidden(false).map(|e| e.window), Some("a"));
}

#[test]
fn hidden_windows_do_not_make_a_workspace_occupied() {
    let mut d = Desk::default();
    d.add("a");
    assert_eq!(d.count_on(0), 1);
    d.hide_where(|w| *w == "a", true);
    assert_eq!(d.count_on(0), 0);
    assert_eq!(d.step_occupied("", 3, -1, 10), 3);
}

#[test]
fn windows_are_opaque_until_given_an_opacity() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    assert_eq!(d.find_by(|w| *w == "a").map(|e| e.opacity), Some(1.0));
    d.set_opacity_where(|w| *w == "a", 0.8);
    assert_eq!(d.find_by(|w| *w == "a").map(|e| e.opacity), Some(0.8));
    assert_eq!(d.find_by(|w| *w == "b").map(|e| e.opacity), Some(1.0));
    // Out of range is held to 0 and 1.
    d.set_opacity_where(|w| *w == "a", 3.0);
    assert_eq!(d.find_by(|w| *w == "a").map(|e| e.opacity), Some(1.0));
}

#[test]
fn an_always_on_top_window_stays_above_new_and_raised_windows() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.add("c");
    assert!(d.set_above_where(|w| *w == "a", true));
    assert_eq!(order(&d), ["a", "c", "b"]);
    d.add("d");
    assert_eq!(order(&d), ["a", "d", "c", "b"]);
    d.raise_where(|w| *w == "b");
    assert_eq!(order(&d), ["a", "b", "d", "c"]);
    assert!(d.is_above(|w| *w == "a"));
    assert!(!d.is_above(|w| *w == "b"));
}

#[test]
fn turning_always_on_top_off_keeps_the_window_where_it_is() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.add("c");
    d.set_above_where(|w| *w == "a", true);
    d.add("d");
    assert!(d.set_above_where(|w| *w == "a", false));
    assert_eq!(order(&d), ["a", "d", "c", "b"]);
    assert!(!d.is_above(|w| *w == "a"));
}

#[test]
fn raising_among_always_on_top_windows_only_reorders_them() {
    let mut d = Desk::default();
    for w in ["a", "b", "c", "d"] {
        d.add(w);
    }
    d.set_above_where(|w| *w == "b", true);
    d.set_above_where(|w| *w == "a", true);
    // The one made so last is the highest of them.
    assert_eq!(order(&d), ["a", "b", "d", "c"]);
    d.raise_where(|w| *w == "b");
    assert_eq!(order(&d), ["b", "a", "d", "c"]);
    d.raise_where(|w| *w == "c");
    assert_eq!(order(&d), ["b", "a", "c", "d"]);
}

#[test]
fn setting_always_on_top_says_whether_anything_changed() {
    let mut d = Desk::default();
    d.add("a");
    assert!(!d.set_above_where(|w| *w == "a", false));
    assert!(d.set_above_where(|w| *w == "a", true));
    assert!(!d.set_above_where(|w| *w == "a", true));
    assert!(!d.set_above_where(|w| *w == "zzz", true));
    assert!(!d.is_above(|w| *w == "zzz"));
}

#[test]
fn an_always_on_top_window_stays_on_top_when_another_moves_workspace() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.add("c");
    d.set_above_where(|w| *w == "a", true);
    assert!(d.move_to_workspace(|w| *w == "c", 1));
    let all: Vec<_> = d.all_top_down().map(|e| e.window).collect();
    assert_eq!(all, ["a", "c", "b"]);
    // It keeps its flag when it moves itself.
    assert!(d.move_to_workspace(|w| *w == "a", 2));
    assert!(d.is_above(|w| *w == "a"));
    let all: Vec<_> = d.all_top_down().map(|e| e.window).collect();
    assert_eq!(all, ["a", "c", "b"]);
}

#[test]
fn a_sticky_window_is_shown_on_every_workspace() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    assert!(d.set_sticky_where(|w| *w == "a", true));
    assert!(d.is_sticky(|w| *w == "a"));
    assert!(!d.is_sticky(|w| *w == "b"));
    d.set_current(2);
    assert_eq!(order(&d), ["a"]);
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(2));
    assert_eq!(d.workspace_of(|w| *w == "b"), Some(0));
    d.set_current(0);
    assert_eq!(order(&d), ["b", "a"]);
}

#[test]
fn a_window_that_stops_being_sticky_stays_on_the_workspace_it_is_on() {
    let mut d = Desk::default();
    d.add("a");
    d.set_sticky_where(|w| *w == "a", true);
    d.set_current(3);
    assert!(d.set_sticky_where(|w| *w == "a", false));
    d.set_current(0);
    assert_eq!(order(&d), Vec::<&str>::new());
    d.set_current(3);
    assert_eq!(order(&d), ["a"]);
}

#[test]
fn setting_sticky_says_whether_anything_changed() {
    let mut d = Desk::default();
    d.add("a");
    assert!(!d.set_sticky_where(|w| *w == "a", false));
    assert!(d.set_sticky_where(|w| *w == "a", true));
    assert!(!d.set_sticky_where(|w| *w == "a", true));
    assert!(!d.set_sticky_where(|w| *w == "zzz", true));
}

#[test]
fn sending_a_sticky_window_to_a_workspace_makes_it_an_ordinary_one() {
    let mut d = Desk::default();
    d.add("a");
    d.set_sticky_where(|w| *w == "a", true);
    assert!(d.move_to_workspace(|w| *w == "a", 2));
    assert!(!d.is_sticky(|w| *w == "a"));
    assert_eq!(order(&d), Vec::<&str>::new());
}

#[test]
fn a_sticky_window_follows_only_its_own_monitor_with_per_output_workspaces() {
    let mut d = per_output_desk();
    d.add_on("a", "left");
    d.add_on("b", "right");
    d.set_sticky_where(|w| *w == "a", true);
    d.set_current_on("left", 2);
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(2));
    d.set_current_on("right", 5);
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(2));
    assert_eq!(order(&d), ["a"]);
    // Moved to the other monitor, it shows what that one shows.
    d.set_output_where(|w| *w == "a", "right");
    assert_eq!(d.workspace_of(|w| *w == "a"), Some(5));
    assert!(d.is_sticky(|w| *w == "a"));
}

#[test]
fn place_below_puts_a_window_under_the_anchor() {
    let mut d = Desk::default();
    d.add("a");
    d.add("b");
    d.add("c");
    d.add("new");
    d.place_below_where(|w| *w == "new", |w| *w == "b");
    assert_eq!(order(&d), ["c", "b", "new", "a"]);
    // Anchor below the window, and a missing anchor.
    d.place_below_where(|w| *w == "c", |w| *w == "a");
    assert_eq!(order(&d), ["b", "new", "a", "c"]);
    d.place_below_where(|w| *w == "c", |w| *w == "zzz");
    assert_eq!(order(&d), ["b", "new", "a", "c"]);
}

#[test]
fn place_below_keeps_always_on_top_windows_above() {
    let mut d = Desk::default();
    d.add("a");
    d.add("top");
    d.set_above_where(|w| *w == "top", true);
    d.add("new");
    d.place_below_where(|w| *w == "new", |w| *w == "top");
    assert_eq!(order(&d), ["top", "new", "a"]);
}

#[test]
fn a_held_back_window_that_nothing_asks_for_does_not_keep_the_monitor_drawing() {
    use std::time::Duration;
    let gate = jff_wm::desk::FpsGate::default();
    let ms = Duration::from_millis;
    assert!(gate.admit(ms(1000), 10));
    assert!(!gate.wants_cycles(ms(1001)));
    // too early: the monitor cycles until its turn
    assert!(!gate.admit(ms(1010), 10));
    assert!(gate.wants_cycles(ms(1020)));
    // a game covered it
    assert!(!gate.wants_cycles(ms(1500)));
    // and is gone again
    assert!(gate.admit(ms(9000), 10));
    assert!(!gate.wants_cycles(ms(9000)));
}
