//! The list of `pick-list`: what it is sent, what its keys do, and which row a click hits.

use jff_wm::feature::key_popup::{
    list_box_size, list_cell_index, list_rows, Area, LIST_ROW, LIST_ROWS, PAD,
};
use jff_wm::ipc::{parse_request, Request};
use jff_wm::primitives::key_types::{ShellEvent, Sym};
use jff_wm::primitives::list_picker::{ListKey, ListPicker, PickList, MAX_ITEMS, MAX_TEXT};

fn picker(count: usize) -> ListPicker {
    let items: Vec<String> = (0..count)
        .map(|i| format!("{{\"name\":\"n{i}\",\"text\":\"t{i}\"}}"))
        .collect();
    ListPicker::new(PickList::parse(&format!("{{\"items\":[{}]}}", items.join(","))).unwrap())
}

#[test]
fn a_list_comes_as_json() {
    let list = r#"pick-list {"items":[{"name":"two\n lines","text":"two\n lines"},{"name":"a picture"}],"hold":true}"#;
    let Ok(Request::PickList(list)) = parse_request(list) else {
        panic!("not a list");
    };
    assert!(list.hold);
    assert_eq!(list.items[0].name, "two lines");
    assert_eq!(list.items[0].text.as_deref(), Some("two\n lines"));
    assert_eq!(list.items[1].text, None);
    assert!(parse_request("pick-list").is_err());
    assert!(parse_request("pick-list {\"items\":[{}]}").is_err());
    assert_eq!(
        parse_request("pick-list-step"),
        Ok(Request::PickListStep(1))
    );
    assert_eq!(
        parse_request("pick-list-step -1"),
        Ok(Request::PickListStep(-1))
    );
    assert!(parse_request("pick-list-step x").is_err());
}

#[test]
fn what_is_too_much_for_wayland_is_only_reported() {
    let one = |size: usize| {
        let text = "x".repeat(size);
        PickList::parse(&format!(
            "{{\"items\":[{{\"name\":\"n\",\"text\":\"{text}\"}}]}}"
        ))
        .unwrap()
    };
    assert!(one(MAX_TEXT).items[0].text.is_some());
    assert!(one(MAX_TEXT + 1).items[0].text.is_none());
    let many = vec!["{\"name\":\"n\"}"; MAX_ITEMS + 1].join(",");
    assert!(PickList::parse(&format!("{{\"items\":[{many}]}}")).is_err());
}

#[test]
fn steps_go_round() {
    let mut list = picker(3);
    list.step(1);
    list.step(1);
    assert_eq!(list.item().unwrap().text.as_deref(), Some("t2"));
    list.step(1);
    assert_eq!(list.selected(), 0);
    list.step(-1);
    assert_eq!(list.selected(), 2);
}

#[test]
fn keys() {
    let mut list = picker(3);
    assert_eq!(list.on_key(Sym::Modifier), ListKey::Pass);
    assert_eq!(list.on_key(Sym::Down), ListKey::Moved);
    assert_eq!(list.selected(), 1);
    assert_eq!(list.on_key(Sym::Char('3')), ListKey::Pick);
    assert_eq!(list.selected(), 2);
    assert_eq!(list.on_key(Sym::Char('4')), ListKey::Drop);
    assert_eq!(list.on_key(Sym::Char('x')), ListKey::Drop);
    assert_eq!(list.on_key(Sym::Enter), ListKey::Pick);
    assert_eq!(list.on_key(Sym::Escape), ListKey::Dismiss);
}

#[test]
fn a_long_list_scrolls() {
    assert_eq!(list_rows(3, 2), 0..3);
    assert_eq!(list_rows(20, 0), 0..LIST_ROWS);
    assert_eq!(list_rows(20, 10), 6..14);
    assert_eq!(list_rows(20, 19), 12..20);
}

#[test]
fn a_click_hits_the_row_on_screen() {
    let (width, height) = list_box_size(20);
    let area = Area {
        x: 100,
        y: 200,
        width,
        height,
    };
    let at = |row: i32| {
        let y = f64::from(200 + PAD + row * LIST_ROW + 5);
        list_cell_index(area, 20, 10, 150.0, y)
    };
    assert_eq!(at(0), Some(6));
    assert_eq!(at(7), Some(13));
    assert_eq!(at(8), None);
    assert_eq!(list_cell_index(area, 20, 10, 90.0, 220.0), None);
}

#[test]
fn the_end_tells_the_number_but_not_the_text() {
    let picked = ShellEvent::Picked {
        index: Some(2),
        inserted: true,
    };
    assert_eq!(
        picked.to_json(),
        r#"{"event":"list-picked","index":2,"inserted":true}"#
    );
    let none = ShellEvent::Picked {
        index: None,
        inserted: false,
    };
    assert_eq!(
        none.to_json(),
        r#"{"event":"list-picked","index":null,"inserted":false}"#
    );
}
