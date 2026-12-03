//! The accent popup: where its box goes, which cell a click hits, and what the key engine's events
//! do to it. Nothing is drawn here, drawing needs a renderer.

use jff_wm::feature::key_popup::KeyPopup;
use jff_wm::feature::key_popup::{
    box_size, cell_index, emoji_box_size, emoji_cell_index, place, Area, CELL_H, CELL_W,
    EMOJI_CELL, EMOJI_HEADER, PAD,
};
use jff_wm::primitives::key_types::{
    Caret, CloseReason, PopupItem, PopupKind, PopupView, ShellEvent,
};

const MONITOR: (i32, i32, i32, i32) = (0, 0, 1920, 1080);

fn caret(x: i32, y: i32) -> Caret {
    Caret { x, y, w: 2, h: 20 }
}

fn view(count: usize) -> PopupView {
    PopupView {
        base: "e".into(),
        items: (0..count)
            .map(|i| PopupItem {
                text: char::from(b'a' + i as u8).to_string(),
                name: String::new(),
            })
            .collect(),
        ..PopupView::default()
    }
}

#[test]
fn box_goes_above_the_cursor() {
    let size = box_size(4);
    let (x, y) = place(caret(500, 400), size, MONITOR);
    assert_eq!(x, 500);
    assert!(y + size.1 <= 400);
}

#[test]
fn box_goes_below_when_there_is_no_room_above() {
    let size = box_size(4);
    let (_, y) = place(caret(500, 10), size, MONITOR);
    assert!(y >= 10 + 20);
}

#[test]
fn box_stays_on_the_monitor() {
    let size = box_size(9);
    let (x, y) = place(caret(1900, 1075), size, MONITOR);
    assert_eq!(x, 1920 - size.0);
    assert!(y + size.1 <= 1080);
}

#[test]
fn click_finds_the_cell() {
    let area = Area {
        x: 100,
        y: 100,
        width: box_size(3).0,
        height: box_size(3).1,
    };
    let row = f64::from(100 + PAD + CELL_H / 2);
    let cell = |n: i32| f64::from(100 + PAD + n * CELL_W + CELL_W / 2);
    assert_eq!(cell_index(area, 3, cell(0), row), Some(0));
    assert_eq!(cell_index(area, 3, cell(2), row), Some(2));
    assert_eq!(cell_index(area, 3, cell(3), row), None);
    assert_eq!(cell_index(area, 3, 100.0, row), None);
    assert_eq!(cell_index(area, 3, cell(1), 100.0), None);
}

#[test]
fn events_open_update_and_close_it() {
    let mut popup = KeyPopup::default();
    assert!(!popup.is_open());
    popup.apply(
        &ShellEvent::Open {
            kind: PopupKind::Accent,
            caret: None,
            view: view(3),
        },
        Some(caret(10, 10)),
    );
    assert!(popup.is_open());
    popup.apply(
        &ShellEvent::Update {
            kind: PopupKind::Accent,
            view: PopupView {
                selected: 1,
                ..view(3)
            },
        },
        None,
    );
    assert!(popup.is_open());
    popup.apply(
        &ShellEvent::Close {
            kind: PopupKind::Accent,
            reason: CloseReason::Committed,
        },
        None,
    );
    assert!(!popup.is_open());
}

#[test]
fn emoji_events_open_and_close_the_grid() {
    let mut popup = KeyPopup::default();
    popup.apply(
        &ShellEvent::Open {
            kind: PopupKind::Emoji,
            caret: Some(caret(10, 10)),
            view: view(3),
        },
        None,
    );
    assert!(popup.is_open());
    // An accent close does not close the emoji grid.
    popup.apply(
        &ShellEvent::Close {
            kind: PopupKind::Accent,
            reason: CloseReason::Dismissed,
        },
        None,
    );
    assert!(popup.is_open());
    popup.apply(
        &ShellEvent::Close {
            kind: PopupKind::Emoji,
            reason: CloseReason::Dismissed,
        },
        None,
    );
    assert!(!popup.is_open());
}

#[test]
fn emoji_box_has_a_row_per_columns_and_a_row_when_empty() {
    let (w8, h48) = emoji_box_size(48, 8);
    let (w_few, h_few) = emoji_box_size(3, 8);
    let (_, h_none) = emoji_box_size(0, 8);
    assert_eq!(w8, w_few);
    assert_eq!(h48 - h_few, 5 * EMOJI_CELL);
    assert_eq!(h_few, h_none);
    // 49 results would need a seventh row.
    assert_eq!(emoji_box_size(49, 8).1 - h48, EMOJI_CELL);
}

#[test]
fn click_finds_the_emoji() {
    let (width, height) = emoji_box_size(20, 8);
    let area = Area {
        x: 100,
        y: 100,
        width,
        height,
    };
    let at = |col: i32, row: i32| {
        (
            f64::from(100 + PAD + col * EMOJI_CELL + EMOJI_CELL / 2),
            f64::from(100 + PAD + EMOJI_HEADER + row * EMOJI_CELL + EMOJI_CELL / 2),
        )
    };
    let hit = |(x, y): (f64, f64)| emoji_cell_index(area, 20, 8, x, y);
    assert_eq!(hit(at(0, 0)), Some(0));
    assert_eq!(hit(at(7, 0)), Some(7));
    assert_eq!(hit(at(3, 2)), Some(19));
    // Row 2 has only 4 emoji of the 20.
    assert_eq!(hit(at(4, 2)), None);
    // Past the last column, and on the search line.
    assert_eq!(hit(at(8, 0)), None);
    assert_eq!(
        emoji_cell_index(area, 20, 8, 110.0, 100.0 + f64::from(PAD)),
        None
    );
}
