//! The `theme { … }` block: what it changes, and what `jff msg theme` says.

use jff_wm::config::{parse_color, Config};
use jff_wm::primitives::theme::{Theme, DARK, LIGHT};

const CHANGED: &str = r##"theme { mode "light"; light { accent "#ff0000"; text "#123" }; }"##;

#[test]
fn without_the_block_the_built_in_colours_are_used() {
    let config = Config::parse("").unwrap();
    assert_eq!(*config.theme(), Theme::default());
    assert_eq!(*config.theme().palette(), DARK);
}

#[test]
fn colours_that_are_not_named_stay() {
    let config = Config::parse(CHANGED).unwrap();
    let theme = config.theme();
    assert_eq!(theme.dark, DARK);
    let palette = theme.palette();
    assert_eq!(palette.accent, [1.0, 0.0, 0.0]);
    assert_eq!((palette.base, palette.border), (LIGHT.base, LIGHT.border));
}

#[test]
fn a_colour_of_another_block_wins() {
    let config = Config::parse(CHANGED).unwrap();
    assert_eq!(config.border().focus_color, [1.0, 0.0, 0.0, 1.0]);
    let text = format!("{CHANGED}\nborder {{ focus-color \"#00ff00\"; }}\ntabs {{ height 30; }}");
    let config = Config::parse(&text).unwrap();
    assert_eq!(config.border().focus_color, [0.0, 1.0, 0.0, 1.0]);
    assert_eq!(config.tabs().text, parse_color("#112233").unwrap());
}

#[test]
fn a_typo_is_an_error() {
    for text in [
        r##"theme { mode "blue"; }"##,
        r##"theme { dark { acent "#fff"; }; }"##,
        r##"theme { dark { accent "red"; }; }"##,
    ] {
        assert!(Config::parse(text).is_err(), "{text}");
    }
}

#[test]
fn programs_get_every_colour_of_both_modes() {
    let json = Config::parse(CHANGED).unwrap().theme().json();
    assert!(json.starts_with(r##"{"mode":"light","dark":{"base":"#14171f","##));
    assert!(json.contains(r##""text":"#112233""##));
    assert_eq!(json.matches("on-accent").count(), 2);
    assert_eq!(json.matches('#').count(), 22);
}
