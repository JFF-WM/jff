//! The grouped names of the commands (`window sticky toggle`) and the help of `jff msg`.

use jff_wm::ipc::groups::{help, help_on, old_spelling, Old, ALONE, FOR_PROGRAMS, GROUPS};
use jff_wm::ipc::{parse_request, COMMANDS};

/// The names a grouped command stands for.
fn plain(old: &Old) -> Vec<&'static str> {
    match old {
        Old::Is(name) => vec![name],
        Old::Switch(on, off, toggle) => [Some(*on), Some(*off), *toggle]
            .into_iter()
            .flatten()
            .collect(),
    }
}

#[test]
fn every_command_has_one_place() {
    let mut shown: Vec<&str> = GROUPS
        .iter()
        .flat_map(|group| group.commands)
        .flat_map(|command| plain(&command.old))
        .map(|name| name.split(' ').next().unwrap())
        .chain(ALONE.iter().map(|(name, ..)| *name))
        .chain(FOR_PROGRAMS.iter().copied())
        .collect();
    shown.sort_unstable();
    let twice = |name: &str| shown.iter().filter(|known| **known == name).count() > 1;
    for name in COMMANDS.split(", ") {
        assert!(shown.contains(&name), "{name} is not in the help");
        assert!(name == "output" || !twice(name), "{name} is there twice");
    }
}

#[test]
fn no_grouped_command_is_unknown() {
    let unknown =
        |line: &str| parse_request(line).is_err_and(|err| err.contains("unknown command"));
    for group in GROUPS {
        for command in group.commands {
            assert!(!unknown(&format!("{} {}", group.name, command.name)));
        }
    }
    assert!(unknown("nonsense"));
}

#[test]
fn grouped_names_are_the_plain_ones() {
    for (grouped, plain) in [
        ("window list", "windows"),
        ("window focus 3", "focus 3"),
        ("window sticky", "sticky"),
        ("window sticky 3", "sticky 3"),
        ("window sticky off 3", "unsticky 3"),
        ("window on-top toggle", "toggle-always-on-top"),
        ("window maximize toggle 3", "toggle-maximize 3"),
        ("window minimize off 3", "unminimize 3"),
        ("window to-monitor left 3", "move-to-monitor left 3"),
        ("workspace go next", "workspace next"),
        ("monitor off DP-1", "output off DP-1"),
        (
            "monitor create 1280x720 fps=90",
            "output create 1280x720 fps=90",
        ),
        ("pointer  move  1 2", "move-cursor 1 2"),
        ("key type ctrl+a", "type-key ctrl+a"),
        ("debug timings last", "hwga last"),
    ] {
        let wanted = parse_request(plain);
        assert!(wanted.is_ok(), "{plain}: {wanted:?}");
        assert_eq!(parse_request(grouped), wanted, "{grouped}");
    }
    // The name of a group that was a command before.
    assert!(parse_request("workspace 3").is_ok());
    assert!(parse_request("workspace next").is_ok());
}

#[test]
fn a_wrong_one_says_what_there_is() {
    let err = parse_request("window stick").unwrap_err();
    assert!(err.contains("sticky") && err.contains("jff msg help window"));
    assert!(parse_request("window").is_err());
    assert!(parse_request("window minimize toggle").is_err());
    assert_eq!(old_spelling(&["toggle-sticky"]), Ok(None));
}

#[test]
fn the_help_is_short_and_has_the_rest_behind_it() {
    let text = help();
    assert!(text.lines().count() < 40, "{text}");
    assert!(text.lines().all(|line| line.len() <= 100), "{text}");
    for group in GROUPS {
        assert!(text.contains(&format!("\n  {}", group.name)));
        let own = help_on(group.name).unwrap();
        assert!(own.lines().all(|line| line.len() <= 130), "{own}");
    }
    assert!(help_on("window")
        .unwrap()
        .contains("window sticky [on|off|toggle] [ID]"));
    assert!(help_on("spawn").is_some() && help_on("all").is_some());
    assert!(help_on("nonsense").is_none());
}
