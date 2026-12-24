//! A list a program shows at the text cursor for the user to pick from (`jff msg pick-list`), like
//! the last copies of a clipboard history. This is which entry is marked and what a key does.

use super::json_read::{self, Json};
use super::key_types::{PopupItem, PopupView, Sym};

/// The most entries a list has.
pub const MAX_ITEMS: usize = 50;
/// A longer text does not fit in one Wayland message. The entry is then only reported, and the
/// program inserts it its own way.
pub const MAX_TEXT: usize = 4000;
const MAX_NAME: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    /// What the list shows.
    pub name: String,
    /// What goes into the text field, `None` when jff only says that this one was picked.
    pub text: Option<String>,
}

/// What `pick-list` asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickList {
    pub items: Vec<ListItem>,
    /// Letting go of Ctrl, Alt and Super picks the marked entry, as in the window switcher.
    pub hold: bool,
}

impl PickList {
    pub fn parse(json: &str) -> Result<Self, String> {
        let json = json_read::parse(json).ok_or("pick-list needs JSON")?;
        let items = json
            .get("items")
            .and_then(Json::as_array)
            .ok_or("pick-list needs \"items\"")?;
        if items.len() > MAX_ITEMS {
            return Err(format!("pick-list takes up to {MAX_ITEMS} items"));
        }
        let items = items
            .iter()
            .map(|item| {
                let name = item
                    .get("name")
                    .and_then(Json::as_str)
                    .ok_or("every item needs a \"name\"")?;
                let text = item.get("text").and_then(Json::as_str);
                Ok(ListItem {
                    name: one_line(name),
                    text: text
                        .filter(|text| !text.is_empty() && text.len() <= MAX_TEXT)
                        .map(str::to_owned),
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            items,
            hold: matches!(json.get("hold"), Some(Json::Bool(true))),
        })
    }
}

fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").chars().take(MAX_NAME).collect()
}

/// What a key did to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKey {
    /// It is not for the list.
    Pass,
    /// Kept from the app, nothing changed.
    Drop,
    Moved,
    Pick,
    Dismiss,
}

#[derive(Clone, Debug)]
pub struct ListPicker {
    pub list: PickList,
    selected: usize,
}

impl ListPicker {
    /// `list` has at least one item.
    pub fn new(list: PickList) -> Self {
        Self { list, selected: 0 }
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn item(&self) -> Option<&ListItem> {
        self.list.items.get(self.selected)
    }

    /// Mark the entry `by` further on, round at the ends.
    pub fn step(&mut self, by: i32) {
        let count = self.list.items.len().max(1) as i64;
        self.selected = (self.selected as i64 + i64::from(by)).rem_euclid(count) as usize;
    }

    /// Mark entry `index`. False when there is none.
    pub fn select(&mut self, index: usize) -> bool {
        let there = index < self.list.items.len();
        if there {
            self.selected = index;
        }
        there
    }

    pub fn on_key(&mut self, sym: Sym) -> ListKey {
        match sym {
            Sym::Modifier => ListKey::Pass,
            Sym::Escape => ListKey::Dismiss,
            Sym::Enter => ListKey::Pick,
            Sym::Down | Sym::Right | Sym::Tab => {
                self.step(1);
                ListKey::Moved
            }
            Sym::Up | Sym::Left | Sym::BackTab => {
                self.step(-1);
                ListKey::Moved
            }
            Sym::Char(c @ '1'..='9') if self.select(c as usize - '1' as usize) => ListKey::Pick,
            _ => ListKey::Drop,
        }
    }

    pub fn view(&self) -> PopupView {
        PopupView {
            columns: 1,
            selected: self.selected as u32,
            items: self
                .list
                .items
                .iter()
                .map(|item| PopupItem {
                    text: item.name.clone(),
                    name: String::new(),
                })
                .collect(),
            ..PopupView::default()
        }
    }
}
