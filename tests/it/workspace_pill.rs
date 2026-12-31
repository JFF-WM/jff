//! The number of the workspace a slide goes to.

use std::time::{Duration, Instant};

use jff_wm::config::Config;
use jff_wm::feature::workspace_pill::WorkspacePill;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn it_stays_while_held_and_goes_after() {
    let t0 = Instant::now();
    let mut pill = WorkspacePill::default();
    pill.show(Some("DP-1"), 1, 5, true, t0);
    pill.expire(t0 + ms(60_000));
    assert_eq!(pill.current(), Some(1));
    assert!(pill.is_on("DP-1"));
    assert!(!pill.is_on("DP-2"));

    let lifted = t0 + ms(60_000);
    pill.let_go(lifted);
    // only the first time counts
    pill.let_go(lifted + ms(500));
    pill.expire(lifted + ms(700));
    assert!(pill.is_shown());
    pill.expire(lifted + ms(900));
    assert!(!pill.is_shown());
}

#[test]
fn another_switch_keeps_it() {
    let t0 = Instant::now();
    let mut pill = WorkspacePill::default();
    pill.show(None, 1, 5, false, t0);
    pill.show(None, 2, 5, false, t0 + ms(500));
    pill.expire(t0 + ms(1000));
    assert_eq!(pill.current(), Some(2));
    assert!(pill.is_on("DP-1") && pill.is_on("DP-2"));
}

#[test]
fn the_config_can_turn_it_off() {
    assert!(Config::parse("").unwrap().workspace_indicator());
    let config = Config::parse("workspaces { count 5; per-output }").unwrap();
    assert!(config.workspace_indicator());
    let config = Config::parse("workspaces { count 5; indicator #false }").unwrap();
    assert!(!config.workspace_indicator());
}
