//! Held modifiers for the app under the pointer.

use jff_wm::primitives::pointer_mods::{Mods, PointerMods};

const NONE: Mods = Mods {
    depressed: 0,
    latched: 0,
    locked: 2,
    layout: 1,
};
const CTRL: Mods = Mods {
    depressed: 4,
    ..NONE
};

#[test]
fn the_app_under_the_pointer_hears_of_ctrl() {
    let mut mods = PointerMods::default();
    assert_eq!(mods.update(Some("a"), Some(&"b"), NONE), []);
    assert_eq!(mods.update(Some("a"), Some(&"b"), CTRL), [("a", CTRL)]);
    // once is enough
    assert_eq!(mods.update(Some("a"), Some(&"b"), CTRL), []);
    assert_eq!(mods.update(Some("a"), Some(&"b"), NONE), [("a", NONE)]);
    assert!(mods.is_idle());
}

#[test]
fn the_one_with_the_keyboard_is_left_alone() {
    let mut mods = PointerMods::default();
    assert_eq!(mods.update(Some("a"), Some(&"a"), CTRL), []);
    assert_eq!(mods.update(None, Some(&"a"), CTRL), []);
    assert!(mods.is_idle());
}

#[test]
fn the_pointer_leaves_with_ctrl_held() {
    let mut mods = PointerMods::default();
    mods.update(Some("a"), Some(&"c"), CTRL);
    assert_eq!(
        mods.update(Some("b"), Some(&"c"), CTRL),
        [("a", NONE), ("b", CTRL)]
    );
    assert_eq!(mods.update(None, None, CTRL), [("b", NONE)]);
    assert!(mods.is_idle());
}

#[test]
fn a_click_that_gives_it_the_keyboard_ends_it() {
    let mut mods = PointerMods::default();
    mods.update(Some("a"), Some(&"b"), CTRL);
    // it gets them with the keyboard
    assert_eq!(mods.update(Some("a"), Some(&"a"), CTRL), []);
    assert!(mods.is_idle());
}
