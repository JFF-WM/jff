//! `window-rule`: where a window opens (`open-position`, `open-centered`).

use jff_wm::config::{Config, RuleContentType, WindowFacts};

fn first_rule(text: &str) -> jff_wm::config::WindowRule {
    let config = Config::parse(text).unwrap();
    config.window_rules()[0].clone()
}

#[test]
fn open_position_is_read_as_x_and_y() {
    let rule = first_rule("window-rule { match app-id=\"a\"; open-position 40 80; }");
    assert_eq!(rule.position, Some((40, 80)));
    assert!(!rule.centered);
}

#[test]
fn open_centered_is_a_flag() {
    let rule = first_rule("window-rule { match app-id=\"a\"; open-centered; }");
    assert!(rule.centered);
    assert_eq!(rule.position, None);
    let off = first_rule("window-rule { match app-id=\"a\"; open-centered #false; }");
    assert!(!off.centered);
}

#[test]
fn a_rule_that_places_a_window_is_not_empty_and_keeps_it_floating() {
    for body in ["open-position 1 2", "open-centered"] {
        let rule = first_rule(&format!("window-rule {{ match app-id=\"a\"; {body}; }}"));
        assert!(rule.has_actions(), "{body}");
        assert!(rule.places_window(), "{body}");
        assert!(!rule.only_tags(), "{body}");
    }
}

#[test]
fn a_bad_position_is_refused() {
    for body in [
        "open-position",
        "open-position 5",
        "open-position 1 2 3",
        "open-position -1 4",
        "open-position 99999 4",
        "open-position \"a\" \"b\"",
    ] {
        let text = format!("window-rule {{ match app-id=\"a\"; {body}; }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn contradicting_placements_are_refused() {
    for body in [
        "open-position 1 2; open-centered",
        "open-centered; open-maximized #true",
        "open-position 1 2; open-maximized #true",
        "open-centered; open-in-container \"T\"",
        "open-position 1 2; open-in-container \"T\"",
    ] {
        let text = format!("window-rule {{ match app-id=\"a\"; {body}; }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn centered_may_come_with_a_size_a_monitor_and_an_opacity() {
    let rule = first_rule(
        "window-rule { match app-id=\"a\"; open-on-output \"DP-1\"; open-size 300 200; open-centered; opacity 0.9; }",
    );
    assert!(rule.centered);
    assert_eq!(rule.size, Some((300, 200)));
    assert_eq!(rule.opacity, Some(900));
}

// ---- always-on-top --------------------------------------------------------------------------

#[test]
fn always_on_top_is_a_flag() {
    let rule = first_rule("window-rule { match app-id=\"a\"; always-on-top; }");
    assert!(rule.always_on_top);
    let off = first_rule("window-rule { match app-id=\"a\"; always-on-top #false; }");
    assert!(!off.always_on_top);
    let unset = first_rule("window-rule { match app-id=\"a\"; opacity 0.9; }");
    assert!(!unset.always_on_top);
    assert!(Config::parse("window-rule { match app-id=\"a\"; always-on-top 3; }").is_err());
}

#[test]
fn a_rule_with_only_always_on_top_does_not_use_up_the_rule_a_window_gets() {
    let rule = first_rule("window-rule { match app-id=\"a\"; always-on-top; }");
    assert!(rule.has_actions());
    assert!(rule.only_tags());
    assert!(!rule.places_window());
    let config = Config::parse(
        "window-rule { match app-id=\"a\"; always-on-top; }\n\
         window-rule { match app-id=\"a\"; open-centered; }",
    )
    .unwrap();
    let a = WindowFacts {
        app_id: "a",
        ..WindowFacts::default()
    };
    assert!(config.always_on_top_for(&a));
    assert!(config.window_rule_for(&a).is_some_and(|rule| rule.centered));
    let b = WindowFacts {
        app_id: "b",
        ..WindowFacts::default()
    };
    assert!(!config.always_on_top_for(&b));
}

#[test]
fn always_on_top_may_come_with_a_placement() {
    let rule =
        first_rule("window-rule { match app-id=\"a\"; open-position 10 20; always-on-top; }");
    assert!(rule.always_on_top);
    assert_eq!(rule.position, Some((10, 20)));
    assert!(rule.places_window());
}

// ---- sticky ---------------------------------------------------------------------------------

#[test]
fn sticky_is_a_flag_that_does_not_use_up_the_rule_a_window_gets() {
    let rule = first_rule("window-rule { match app-id=\"a\"; sticky; }");
    assert!(rule.sticky);
    assert!(rule.has_actions());
    assert!(rule.only_tags());
    let off = first_rule("window-rule { match app-id=\"a\"; sticky #false; }");
    assert!(!off.sticky);
    assert!(Config::parse("window-rule { match app-id=\"a\"; sticky 3; }").is_err());
    let config = Config::parse(
        "window-rule { match app-id=\"a\"; sticky; }\n\
         window-rule { match app-id=\"a\"; open-centered; }",
    )
    .unwrap();
    let a = WindowFacts {
        app_id: "a",
        ..WindowFacts::default()
    };
    assert!(config.sticky_for(&a));
    assert!(config.window_rule_for(&a).is_some_and(|rule| rule.centered));
    let b = WindowFacts {
        app_id: "b",
        ..WindowFacts::default()
    };
    assert!(!config.sticky_for(&b));
}

// ---- hide-from-capture ----------------------------------------------------------------------

#[test]
fn hide_from_capture_is_a_flag_that_does_not_use_up_the_rule_a_window_gets() {
    let rule = first_rule("window-rule { match app-id=\"a\"; hide-from-capture; }");
    assert!(rule.hide_from_capture);
    assert!(rule.has_actions());
    assert!(rule.only_tags());
    let off = first_rule("window-rule { match app-id=\"a\"; hide-from-capture #false; }");
    assert!(!off.hide_from_capture);
    assert!(Config::parse("window-rule { match app-id=\"a\"; hide-from-capture 3; }").is_err());
}

#[test]
fn a_window_is_hidden_by_any_rule_that_fits_it() {
    let config = Config::parse(
        "window-rule { match app-id=\"a\"; open-centered; }\n\
         window-rule { match app-id=\"a\" title=\"Bank\"; hide-from-capture; }",
    )
    .unwrap();
    let titled = |title| WindowFacts {
        app_id: "a",
        title,
        ..WindowFacts::default()
    };
    assert!(config.hides_windows());
    assert!(config.hides_window(&titled("My Bank")));
    assert!(!config.hides_window(&titled("My Shop")));
    assert!(!config.hides_layers());
    assert!(!Config::parse("").unwrap().hides_windows());
}

#[test]
fn a_layer_rule_hides_layers_by_their_exact_name() {
    let config = Config::parse(
        "layer-rule { match namespace=\"notifications\"; hide-from-capture; }\n\
         layer-rule { match namespace=\"bar\"; hide-from-capture #false; }",
    )
    .unwrap();
    assert!(config.hides_layers());
    assert!(config.hides_layer("notifications"));
    assert!(!config.hides_layer("notifications-2"));
    assert!(!config.hides_layer("bar"));
    assert!(!config.hides_windows());
}

#[test]
fn a_bad_layer_rule_is_refused() {
    for body in [
        "hide-from-capture",
        "match; hide-from-capture",
        "match namespace=\"\"; hide-from-capture",
        "match namespace=3; hide-from-capture",
        "match app-id=\"a\"; hide-from-capture",
        "match namespace=\"a\"; match namespace=\"b\"; hide-from-capture",
        "match namespace=\"a\"; opacity 0.5",
        "match namespace=\"a\"; hide-from-capture 3",
    ] {
        let text = format!("layer-rule {{ {body}; }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
    assert!(Config::parse("layer-rule \"a\" { match namespace=\"a\"; }").is_err());
}

// ---- content-type ---------------------------------------------------------------------------

#[test]
fn content_type_is_game_video_photo_or_none() {
    let game = first_rule("window-rule { match app-id=\"a\"; content-type \"game\"; }");
    assert_eq!(game.content_type, Some(RuleContentType::Game));
    let video = first_rule("window-rule { match app-id=\"a\"; content-type \"video\"; }");
    assert_eq!(video.content_type, Some(RuleContentType::Video));
    let photo = first_rule("window-rule { match app-id=\"a\"; content-type \"photo\"; }");
    assert_eq!(photo.content_type, Some(RuleContentType::Photo));
    let none = first_rule("window-rule { match app-id=\"a\"; content-type \"none\"; }");
    assert_eq!(none.content_type, Some(RuleContentType::NoType));
    let unset = first_rule("window-rule { match app-id=\"a\"; opacity 0.9; }");
    assert_eq!(unset.content_type, None);
}

#[test]
fn a_bad_content_type_is_refused() {
    for body in [
        "content-type",
        "content-type \"Video\"",
        "content-type \"Game\"",
        "content-type \"cinema\"",
        "content-type 3",
        "content-type #true",
    ] {
        let text = format!("window-rule {{ match app-id=\"a\"; {body}; }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn a_rule_with_only_a_content_type_is_not_empty_and_does_not_place_the_window() {
    let rule = first_rule("window-rule { match app-id=\"a\"; content-type \"game\"; }");
    assert!(rule.has_actions());
    assert!(rule.only_tags());
    assert!(!rule.places_window());
}

#[test]
fn a_content_type_does_not_use_up_the_rule_a_window_gets() {
    // the window still gets the placement rule below it
    let config = Config::parse(
        "window-rule { match app-id=\"game\"; content-type \"game\"; }\n\
         window-rule { match app-id=\"game\"; open-centered; }",
    )
    .unwrap();
    let facts = WindowFacts {
        app_id: "game",
        ..WindowFacts::default()
    };
    assert_eq!(config.content_type_for(&facts), Some(RuleContentType::Game));
    assert!(config
        .window_rule_for(&facts)
        .is_some_and(|rule| rule.centered));
}

#[test]
fn the_first_matching_content_type_wins_and_others_get_none() {
    let config = Config::parse(
        "window-rule { match app-id=\"a\"; content-type \"none\"; }\n\
         window-rule { match app-id=\"a\"; content-type \"game\"; }\n\
         window-rule { match app-id=\"b\"; content-type \"game\"; }",
    )
    .unwrap();
    let of = |app_id| {
        config.content_type_for(&WindowFacts {
            app_id,
            ..WindowFacts::default()
        })
    };
    assert_eq!(of("a"), Some(RuleContentType::NoType));
    assert_eq!(of("b"), Some(RuleContentType::Game));
    assert_eq!(of("c"), None);
}

fn facts<'a>(app_id: &'a str, title: &'a str) -> WindowFacts<'a> {
    WindowFacts {
        app_id,
        title,
        ..WindowFacts::default()
    }
}

#[test]
fn any_matches_when_one_alternative_holds() {
    let rule = first_rule(
        "window-rule { any { match app-id=\"a\"; match app-id=\"b\" title=\"x\" }; open-centered; }",
    );
    assert!(rule.matches(&facts("a", "whatever")));
    assert!(rule.matches(&facts("b", "an x here")));
    // A line inside `any` is an AND: right app id, wrong title.
    assert!(!rule.matches(&facts("b", "nope")));
    assert!(!rule.matches(&facts("c", "x")));
}

#[test]
fn any_is_anded_with_the_other_match_lines() {
    let rule = first_rule(
        "window-rule { match title=\"doc\"; any { match app-id=\"a\"; match app-id=\"b\" }; open-centered; }",
    );
    assert!(rule.matches(&facts("a", "my doc")));
    assert!(!rule.matches(&facts("a", "other")));
    assert!(!rule.matches(&facts("c", "my doc")));
}

#[test]
fn not_prefix_negates_one_condition() {
    let rule =
        first_rule("window-rule { match app-id=\"a\" not-title=\"Settings\"; open-centered; }");
    assert!(rule.matches(&facts("a", "Main")));
    assert!(!rule.matches(&facts("a", "Settings")));
    assert!(!rule.matches(&facts("b", "Main")));
}

#[test]
fn a_bad_any_or_not_is_refused() {
    for body in [
        "any { }",
        "any \"x\" { match app-id=\"a\" }",
        "any { open-centered }",
        "match not-dialog=\"maybe\"",
        "match not-nothing=\"x\"",
    ] {
        let text = format!("window-rule {{ {body}; open-centered; }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn container_rule_refuses_dialog_inside_any_or_not() {
    for body in ["any { match dialog=#true }", "match not-dialog=#true"] {
        let text = format!("container-rule {{ {body}; name \"c\" }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn rules_read_names_only_when_a_rule_matches_app_id_or_title() {
    let none = Config::parse("window-rule { match tag=\"t\"; open-centered; }").unwrap();
    assert!(!none.rules_read_names());
    for body in [
        "match app-id=\"a\"",
        "match title=\"t\"",
        "match not-title=\"t\"",
        "any { match tag=\"t\"; match title=\"x\" }",
    ] {
        let config = Config::parse(&format!("window-rule {{ {body}; open-centered; }}")).unwrap();
        assert!(config.rules_read_names(), "{body}");
    }
}

#[test]
fn matching_rule_indices_lists_every_rule_that_fits() {
    let config = Config::parse(
        "window-rule { match app-id=\"a\"; tag \"x\"; }\n\
         window-rule { match title=\"t\"; opacity 0.5; }\n\
         window-rule { match app-id=\"b\"; open-centered; }",
    )
    .unwrap();
    assert_eq!(config.matching_rule_indices(&facts("a", "t")), vec![0, 1]);
    assert_eq!(config.matching_rule_indices(&facts("a", "u")), vec![0]);
    assert_eq!(config.matching_rule_indices(&facts("b", "t")), vec![1, 2]);
    assert!(config.matching_rule_indices(&facts("c", "u")).is_empty());
}

#[test]
fn keep_alive_goes_by_the_process_alone() {
    let config = Config::parse(
        "window-rule { match process=\"kitty\"; keep-alive; }\n\
         window-rule { any { match process=\"foot\"; match process=\"ghostty\" }; keep-alive; }\n\
         window-rule { match app-id=\"kitty\"; open-centered; }",
    )
    .unwrap();
    assert!(config.keep_alive_for("kitty") && config.keep_alive_for("ghostty"));
    assert!(!config.keep_alive_for("firefox"));
    // It leaves the one rule a window gets for its placement alone.
    let kitty = WindowFacts {
        process: Some("kitty"),
        ..facts("kitty", "")
    };
    assert!(config.window_rule_for(&kitty).unwrap().centered);

    for body in [
        "",
        "match app-id=\"kitty\"",
        "match process=\"kitty\" title=\"t\"",
        "any { match process=\"a\"; match app-id=\"b\" }",
    ] {
        let text = format!("window-rule {{ {body}; keep-alive }}");
        assert!(Config::parse(&text).is_err(), "{body}");
    }
}

#[test]
fn any_rule_can_match_the_process() {
    let config = Config::parse("window-rule { match process=\"mpv\"; always-on-top; }").unwrap();
    let mpv = WindowFacts {
        process: Some("mpv"),
        ..facts("anything", "")
    };
    assert!(config.always_on_top_for(&mpv));
    assert!(!config.always_on_top_for(&facts("mpv", "")));
}
