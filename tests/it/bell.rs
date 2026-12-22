//! Tests for the `bell` config block.

use jff_wm::config::Config;

#[test]
fn sounds_and_shows_nothing_by_default() {
    let config = Config::parse("").unwrap();
    assert!(!config.bell().silent);
    assert!(!config.bell().visual);
    assert_eq!(config.bell().sound, None);
}

#[test]
fn reads_the_block() {
    let config = Config::parse("bell { silent; visual; sound \"~/ding.wav\"; }").unwrap();
    assert!(config.bell().silent);
    assert!(config.bell().visual);
    assert_eq!(config.bell().sound.as_deref(), Some("~/ding.wav"));
}

#[test]
fn rejects_what_it_does_not_know() {
    assert!(Config::parse("bell { sound \"\"; }").is_err());
    assert!(Config::parse("bell { volume 3; }").is_err());
}
