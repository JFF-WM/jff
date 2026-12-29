//! Tests for `jff_wm::feature::overview_mode`.

use smithay::input::keyboard::Keysym;

use jff_wm::feature::overview_mode::{overview_key, typed_char, OverviewKey};
use jff_wm::primitives::overview_grid::Dir;

#[test]
fn overview_keys() {
    assert_eq!(overview_key(Keysym::Escape), Some(OverviewKey::Cancel));
    assert_eq!(overview_key(Keysym::Return), Some(OverviewKey::Select));
    assert_eq!(
        overview_key(Keysym::ISO_Left_Tab),
        Some(OverviewKey::Cycle { backwards: true })
    );
    assert_eq!(
        overview_key(Keysym::Left),
        Some(OverviewKey::Move(Dir::Left))
    );
    assert_eq!(overview_key(Keysym::a), None);
    assert_eq!(OverviewKey::Select.with_ctrl(true), OverviewKey::SelectNew);
    assert_eq!(OverviewKey::Select.with_ctrl(false), OverviewKey::Select);
    assert_eq!(OverviewKey::Cancel.with_ctrl(true), OverviewKey::Cancel);
}

#[test]
fn backspace_is_a_key_and_letters_are_not() {
    assert_eq!(
        overview_key(Keysym::BackSpace),
        Some(OverviewKey::Backspace)
    );
    // letters are not keys of their own, they are typed
    assert_eq!(overview_key(Keysym::f), None);
}

#[test]
fn typing_gives_the_character_the_layout_makes() {
    assert_eq!(typed_char(Keysym::f, false, false, false), Some('f'));
    assert_eq!(typed_char(Keysym::F, false, false, false), Some('F'));
    assert_eq!(typed_char(Keysym::space, false, false, false), Some(' '));
    assert_eq!(typed_char(Keysym::ccedilla, false, false, false), Some('ç'));
}

#[test]
fn shortcuts_and_non_text_keys_type_nothing() {
    assert_eq!(typed_char(Keysym::f, true, false, false), None);
    assert_eq!(typed_char(Keysym::f, false, true, false), None);
    assert_eq!(typed_char(Keysym::f, false, false, true), None);
    assert_eq!(typed_char(Keysym::Escape, false, false, false), None);
    assert_eq!(typed_char(Keysym::F5, false, false, false), None);
    assert_eq!(typed_char(Keysym::Shift_L, false, false, false), None);
}

#[test]
fn the_pictures_of_the_overview_are_kept_while_their_font_and_icons_are() {
    use jff_wm::feature::osd::FontsSlot;
    use jff_wm::feature::overview_mode::pictures::Pictures;

    let (fonts, other_fonts) = (FontsSlot::default(), FontsSlot::default());
    let key = ("app".to_string(), 0);
    let mut pictures = Pictures::default();
    pictures.refresh(&fonts, 1);
    pictures.close_button(24, false);
    pictures.close_button(24, true);
    pictures.urgent_badge(24);
    pictures.paint_badge(key.clone(), None, None, "App");
    let mut painted = 0;
    for _ in 0..3 {
        // opened again, nothing changed
        pictures.refresh(&fonts, 1);
        pictures.bar(7, || {
            painted += 1;
            jff_wm::feature::overview_search::paint_close_button(24, false)
        });
    }
    assert_eq!((painted, pictures.len()), (1, 4));
    assert_eq!(pictures.badge(&key).unwrap().name, "App");

    // the apps were installed again: other icons
    pictures.refresh(&fonts, 2);
    assert!(pictures.is_empty());
    pictures.close_button(24, false);
    pictures.refresh(&other_fonts, 2);
    assert!(pictures.is_empty());
    // the font got there
    pictures.close_button(24, false);
    let _ = other_fonts.set(None);
    pictures.refresh(&other_fonts, 2);
    assert_eq!(pictures.len(), 1);
}
