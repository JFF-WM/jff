use std::time::Duration;

use jff_wm::primitives::tab_strip::{
    content_rect, picture, slide, strip_rect, tab_at, tab_rects, thumb_area, TabPosition, TabStyle,
    Tabs, CARD_GAP, CARD_PAD, SLIDE,
};

const AREA: (i32, i32, i32, i32) = (100, 50, 1900, 1000);

fn glass(position: TabPosition) -> Tabs {
    Tabs {
        position,
        style: TabStyle::Glass,
        ..Tabs::default()
    }
}

#[test]
fn flat_tabs_touch_and_start_at_the_edge() {
    let tabs = Tabs::default();
    let rects = tab_rects(AREA, tabs, 3);
    assert_eq!((rects[0].0, rects[0].1), (100, 50));
    assert_eq!(rects[1].1, rects[0].1 + rects[0].3);
    assert_eq!(rects[0].2, tabs.width);
}

#[test]
fn glass_cards_have_even_room_around_them_and_their_picture() {
    let tabs = glass(TabPosition::Left);
    let strip = strip_rect(AREA, tabs);
    let rects = tab_rects(AREA, tabs, 3);
    assert_eq!(rects[0].0, strip.0 + CARD_GAP);
    assert_eq!(rects[0].1, strip.1 + CARD_GAP);
    assert_eq!(rects[0].2, strip.2 - 2 * CARD_GAP);
    assert_eq!(rects[1].1, rects[0].1 + rects[0].3 + CARD_GAP);
    let picture = thumb_area(rects[0], tabs).unwrap();
    assert_eq!(picture.0 - rects[0].0, CARD_PAD);
    assert_eq!(rects[0].1 + rects[0].3 - (picture.1 + picture.3), CARD_PAD);
    // the picture has the shape of the windows
    let content = content_rect(AREA, tabs);
    let shape = |r: (i32, i32, i32, i32)| f64::from(r.2) / f64::from(r.3);
    assert!((shape(picture) - shape(content)).abs() < 0.02);
    // between two cards there is no tab
    let between = f64::from(rects[0].1 + rects[0].3) + 1.0;
    assert_eq!(tab_at(&rects, (f64::from(rects[0].0) + 5.0, between)), None);
}

#[test]
fn many_glass_cards_shrink_to_stay_in_the_strip() {
    for position in [TabPosition::Left, TabPosition::Top] {
        let tabs = glass(position);
        let strip = strip_rect(AREA, tabs);
        for count in [1, 9, 40] {
            let last = *tab_rects(AREA, tabs, count).last().unwrap();
            assert!(last.0 + last.2 <= strip.0 + strip.2, "{position:?} {count}");
            assert!(last.1 + last.3 <= strip.1 + strip.3, "{position:?} {count}");
        }
    }
    assert!(tab_rects(AREA, glass(TabPosition::Left), 0).is_empty());
}

#[test]
fn the_highlight_goes_from_one_tab_to_the_other() {
    let (from, to) = ((0, 0, 200, 100), (0, 300, 200, 100));
    assert_eq!(slide(from, to, Duration::ZERO)[1], 0.0);
    let half = slide(from, to, SLIDE / 2)[1];
    assert!(half > 150.0 && half < 300.0);
    assert_eq!(slide(from, to, SLIDE * 3), [0.0, 300.0, 200.0, 100.0]);
}

#[test]
fn a_picture_fills_the_width_of_a_glass_card_and_is_cut_below() {
    let room = (10, 20, 200, 80);
    let (at, scale) = picture(room, (1000, 800), TabStyle::Glass);
    assert_eq!((at, scale), ((10, 20, 200, 160), 0.2));
    let (at, scale) = picture(room, (1000, 800), TabStyle::Flat);
    assert_eq!((at, scale), ((60, 20, 100, 80), 0.1));
    // a window flatter than the room is in the middle of it
    assert_eq!(
        picture(room, (1000, 200), TabStyle::Glass).0,
        (10, 40, 200, 40)
    );
}
