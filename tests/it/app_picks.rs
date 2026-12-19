//! What the overview's search learns from the apps picked.

use std::collections::HashMap;

use jff_wm::primitives::app_picks::Picks;
use jff_wm::primitives::app_search::{search_apps, search_apps_learned, DesktopEntry};

fn app(id: &str, name: &str) -> DesktopEntry {
    DesktopEntry {
        id: id.into(),
        name: name.into(),
        exec: id.into(),
        ..Default::default()
    }
}

fn apps() -> Vec<DesktopEntry> {
    vec![
        app("ffmpeg-tool", "ffmpeg tool"),
        app("firefox", "Firefox"),
        app("file-roller", "File Roller"),
    ]
}

fn ids(entries: &[DesktopEntry], hits: Vec<usize>) -> Vec<&str> {
    hits.into_iter().map(|i| entries[i].id.as_str()).collect()
}

#[test]
fn nothing_learned_ranks_as_before() {
    let entries = apps();
    let plain = search_apps(&entries, "ff", &HashMap::new(), 8);
    let learned = search_apps_learned(&entries, "ff", &HashMap::new(), &Picks::default(), 8);
    assert_eq!(plain, learned);
    // the start of a name beats letters in order
    assert_eq!(ids(&entries, plain)[0], "ffmpeg-tool");
}

#[test]
fn a_habit_puts_the_app_first_for_that_text() {
    let entries = apps();
    let mut picks = Picks::default();
    for _ in 0..3 {
        picks.record("ff", "firefox");
    }
    let hits = search_apps_learned(&entries, "ff", &HashMap::new(), &picks, 8);
    assert_eq!(ids(&entries, hits)[0], "firefox");
}

#[test]
fn one_pick_beats_only_a_worse_match() {
    let entries = apps();
    let mut picks = Picks::default();
    picks.record("fi", "firefox");
    // "fi" starts both Firefox and File Roller: the pick breaks the tie
    let hits = search_apps_learned(&entries, "fi", &HashMap::new(), &picks, 8);
    assert_eq!(ids(&entries, hits)[0], "firefox");
    // but a single pick does not beat a name that starts with the text, for "ff"
    let mut picks = Picks::default();
    picks.record("ff", "firefox");
    let hits = search_apps_learned(&entries, "ff", &HashMap::new(), &picks, 8);
    assert_eq!(ids(&entries, hits)[0], "ffmpeg-tool");
}

#[test]
fn the_start_and_the_continuation_of_the_text_count_at_half() {
    let mut picks = Picks::default();
    for _ in 0..4 {
        picks.record("ff", "firefox");
    }
    let exact = picks.bonuses("ff")["firefox"];
    assert_eq!(picks.bonuses("f")["firefox"], exact / 2);
    assert_eq!(picks.bonuses("ffo")["firefox"], exact / 2);
    assert!(picks.bonuses("xyz").is_empty());
    assert!(picks.bonuses("").is_empty());
}

#[test]
fn words_and_case_are_not_told_apart() {
    let mut picks = Picks::default();
    picks.record("  Fire   Fox ", "firefox");
    assert!(picks.bonuses("fire fox").contains_key("firefox"));
}

#[test]
fn a_changed_habit_takes_over() {
    let mut picks = Picks::default();
    for _ in 0..3 {
        picks.record("ff", "firefox");
    }
    for _ in 0..3 {
        picks.record("ff", "ffmpeg-tool");
    }
    let bonuses = picks.bonuses("ff");
    assert!(
        bonuses.get("ffmpeg-tool").copied().unwrap_or(0)
            > bonuses.get("firefox").copied().unwrap_or(0)
    );
}

#[test]
fn a_learned_app_that_does_not_match_stays_out() {
    let entries = apps();
    let mut picks = Picks::default();
    for _ in 0..5 {
        picks.record("ff", "not-installed");
    }
    let hits = search_apps_learned(&entries, "ff", &HashMap::new(), &picks, 8);
    assert!(ids(&entries, hits).iter().all(|id| *id != "not-installed"));
}

#[test]
fn the_text_file_round_trips() {
    let mut picks = Picks::default();
    picks.record("ff", "firefox");
    picks.record("ff", "firefox");
    picks.record("term", "kitty");
    let text = picks.format();
    assert_eq!(Picks::parse(&text), picks);
}

#[test]
fn bad_lines_are_skipped() {
    let picks =
        Picks::parse("2\tfirefox\tff\nnonsense\n0\tx\ty\nabc\tfirefox\tff\n3\t\tff\n1\tkitty\n");
    assert_eq!(picks.len(), 1);
    assert!(picks.bonuses("ff").contains_key("firefox"));
}

#[test]
fn nothing_is_recorded_without_text() {
    let mut picks = Picks::default();
    picks.record("   ", "firefox");
    picks.record("ff", "");
    assert!(picks.is_empty());
}
