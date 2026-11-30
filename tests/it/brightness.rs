//! Tests for `jff_wm::primitives::brightness`, and the brightness bits of the config and IPC.

use jff_wm::config::{Action, Config};
use jff_wm::feature::brightness::Change;
use jff_wm::ipc::{parse_request, Request};
use jff_wm::primitives::brightness::{
    class_rank, level_for, percent, pick_device, stepped, Direction, DEFAULT_STEP,
};
use jff_wm::protocol::xx_hotkey::mods_state;
use smithay::input::keyboard::xkb;
use smithay::input::keyboard::Keysym;

#[test]
fn percent_rounds_to_the_nearest_whole_percent() {
    assert_eq!(percent(0, 255), 0);
    assert_eq!(percent(255, 255), 100);
    assert_eq!(percent(128, 255), 50);
    assert_eq!(percent(1, 255), 0);
    assert_eq!(percent(3, 255), 1);
}

#[test]
fn percent_of_a_device_without_range_is_zero() {
    assert_eq!(percent(5, 0), 0);
}

#[test]
fn a_level_past_the_range_counts_as_the_top() {
    assert_eq!(percent(999, 255), 100);
}

#[test]
fn level_for_never_reaches_zero_or_passes_the_top() {
    assert_eq!(level_for(0, 255), 1);
    assert_eq!(level_for(100, 255), 255);
    assert_eq!(level_for(250, 255), 255);
    assert_eq!(level_for(50, 255), 128);
    assert_eq!(level_for(50, 0), 0);
}

#[test]
fn a_step_moves_by_a_percent_of_the_range() {
    assert_eq!(stepped(100, 1000, Direction::Up, 5), 150);
    assert_eq!(stepped(100, 1000, Direction::Down, 5), 50);
}

#[test]
fn a_step_stops_at_the_top() {
    assert_eq!(stepped(990, 1000, Direction::Up, 5), 1000);
    assert_eq!(stepped(1000, 1000, Direction::Up, 5), 1000);
}

#[test]
fn a_step_down_stops_above_zero() {
    assert_eq!(stepped(30, 1000, Direction::Down, 5), 10);
    assert_eq!(stepped(10, 1000, Direction::Down, 5), 10);
    assert_eq!(stepped(1, 1000, Direction::Down, 5), 1);
}

#[test]
fn a_device_with_few_levels_still_changes_on_every_step() {
    assert_eq!(stepped(3, 10, Direction::Up, 1), 4);
    assert_eq!(stepped(3, 10, Direction::Down, 1), 2);
    assert_eq!(stepped(1, 10, Direction::Down, 1), 1);
}

#[test]
fn a_level_past_the_range_is_pulled_back_before_a_step() {
    assert_eq!(stepped(5000, 1000, Direction::Down, 10), 900);
    assert_eq!(stepped(0, 0, Direction::Up, 5), 0);
}

#[test]
fn firmware_beats_platform_beats_raw() {
    assert!(class_rank("firmware") < class_rank("platform"));
    assert!(class_rank("platform") < class_rank("raw"));
    assert!(class_rank("raw") < class_rank("something-new"));
}

#[test]
fn the_best_class_is_picked_then_the_finer_range() {
    assert_eq!(pick_device([("raw", 960), ("firmware", 10)]), Some(1));
    assert_eq!(pick_device([("raw", 100), ("raw", 960)]), Some(1));
    assert_eq!(pick_device([("raw", 100), ("raw", 100)]), Some(0));
}

#[test]
fn a_device_without_range_is_not_picked() {
    assert_eq!(pick_device([("firmware", 0), ("raw", 255)]), Some(1));
    assert_eq!(pick_device([("firmware", 0)]), None);
    assert_eq!(pick_device(std::iter::empty()), None);
}

#[test]
fn brightness_actions_are_bound_with_and_without_a_step() {
    let config = Config::parse(
        "binds {\n    XF86MonBrightnessUp { brightness-up; }\n    XF86MonBrightnessDown { brightness-down 10; }\n}\n",
    )
    .unwrap();
    let mods = mods_state(0);
    let sym = |name: &str| xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE);
    assert_eq!(
        config
            .action_for(&mods, sym("XF86MonBrightnessUp"))
            .cloned(),
        Some(Action::BrightnessUp(DEFAULT_STEP))
    );
    assert_eq!(
        config
            .action_for(&mods, sym("XF86MonBrightnessDown"))
            .cloned(),
        Some(Action::BrightnessDown(10))
    );
}

#[test]
fn brightness_keys_are_there_by_default() {
    let config = Config::default();
    let mods = mods_state(0);
    let sym = xkb::keysym_from_name("XF86MonBrightnessUp", xkb::KEYSYM_CASE_INSENSITIVE);
    assert_eq!(
        config.action_for(&mods, sym).cloned(),
        Some(Action::BrightnessUp(DEFAULT_STEP))
    );
}

#[test]
fn a_bad_brightness_step_drops_the_bind() {
    for step in ["0", "101", "-3", "\"x\""] {
        let text = format!("binds {{\n    Alt+b {{ brightness-up {step}; }}\n}}\n");
        let config = Config::parse(&text).unwrap();
        let mut mods = mods_state(0);
        mods.alt = true;
        assert!(config.action_for(&mods, Keysym::b).is_none());
    }
}

#[test]
fn brightness_requests_are_parsed() {
    assert_eq!(
        parse_request("brightness"),
        Ok(Request::Brightness(None, None))
    );
    assert_eq!(
        parse_request("brightness get"),
        Ok(Request::Brightness(None, None))
    );
    assert_eq!(
        parse_request("brightness up"),
        Ok(Request::Brightness(
            Some(Change::Step(Direction::Up, DEFAULT_STEP)),
            None
        ))
    );
    assert_eq!(
        parse_request("brightness down 15"),
        Ok(Request::Brightness(
            Some(Change::Step(Direction::Down, 15)),
            None
        ))
    );
    assert_eq!(
        parse_request("brightness set 60"),
        Ok(Request::Brightness(Some(Change::Set(60)), None))
    );
}

#[test]
fn bad_brightness_requests_are_refused() {
    for line in [
        "brightness up 0",
        "brightness up 101",
        "brightness set",
        "brightness set x",
        "brightness sideways",
        "brightness up 5 5",
    ] {
        assert!(parse_request(line).is_err(), "{line}");
    }
}

const DETECT: &str = "Display 1\n   I2C bus:  /dev/i2c-4\n   DRM_connector:           card1-HDMI-A-2\n   EDID synopsis:\n      Mfg id:               GSM - LG Electronics\n\nDisplay 2\n   I2C bus:  /dev/i2c-6\n   DRM_connector:           card1-DP-1\n   EDID synopsis:\n      Mfg id:               AOC - UNK\n";

#[test]
fn ddcutil_detect_is_read_into_connectors_and_buses() {
    use jff_wm::primitives::brightness::parse_detect;
    assert_eq!(
        parse_detect(DETECT),
        vec![
            ("card1-HDMI-A-2".to_string(), 4),
            ("card1-DP-1".to_string(), 6)
        ]
    );
    assert!(parse_detect("No displays found.\n").is_empty());
    assert_eq!(
        parse_detect("Display 1\n   I2C bus:  /dev/i2c-3\n"),
        vec![(String::new(), 3)]
    );
}

#[test]
fn a_brief_vcp_reply_gives_the_level_and_the_range() {
    use jff_wm::primitives::brightness::parse_vcp_brief;
    assert_eq!(parse_vcp_brief("VCP 10 C 40 100\n"), Some((40, 100)));
    assert_eq!(parse_vcp_brief("VCP 10 C 40 0\n"), None);
    assert_eq!(parse_vcp_brief("VCP 10 ERR\n"), None);
    assert_eq!(parse_vcp_brief(""), None);
}

#[test]
fn an_output_matches_its_connector_with_or_without_the_card() {
    use jff_wm::primitives::brightness::connector_matches;
    assert!(connector_matches("card1-DP-1", "card1-DP-1"));
    assert!(connector_matches("DP-1", "card1-DP-1"));
    assert!(connector_matches("card0-DP-1", "card1-DP-1"));
    assert!(!connector_matches("card1-DP-2", "card1-DP-1"));
    assert!(!connector_matches("DP-1", ""));
}

#[test]
fn the_display_of_an_output_is_found_or_the_only_one_is_used() {
    use jff_wm::primitives::brightness::pick_display;
    let two = vec![
        ("card1-HDMI-A-2".to_string(), 4),
        ("card1-DP-1".to_string(), 6),
    ];
    assert_eq!(pick_display(&two, "card1-DP-1"), Some(6));
    assert_eq!(pick_display(&two, "eDP-1"), None);
    let one = vec![(String::new(), 3)];
    assert_eq!(pick_display(&one, "anything"), Some(3));
    assert_eq!(pick_display(&[], "DP-1"), None);
}

#[test]
fn a_brightness_request_can_name_the_monitor() {
    let monitor = |name: &str| Some(name.to_string());
    assert_eq!(
        parse_request("brightness get card1-DP-1"),
        Ok(Request::Brightness(None, monitor("card1-DP-1")))
    );
    assert_eq!(
        parse_request("brightness up card1-DP-1"),
        Ok(Request::Brightness(
            Some(Change::Step(Direction::Up, DEFAULT_STEP)),
            monitor("card1-DP-1")
        ))
    );
    assert_eq!(
        parse_request("brightness down 10 DP-1"),
        Ok(Request::Brightness(
            Some(Change::Step(Direction::Down, 10)),
            monitor("DP-1")
        ))
    );
    assert_eq!(
        parse_request("brightness set 40 DP-1"),
        Ok(Request::Brightness(Some(Change::Set(40)), monitor("DP-1")))
    );
    assert!(parse_request("brightness set DP-1").is_err());
    assert!(parse_request("brightness up DP-1 10").is_err());
}
