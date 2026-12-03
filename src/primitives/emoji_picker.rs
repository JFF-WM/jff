//! The emoji picker's state: `Super+.` opens it, typed characters search, the arrows pick, Enter
//! commits. While it is open it takes every key (modifiers still go through, or the compositor's
//! idea of them would drift from the clients'). The shell draws the grid from `ShellEvent`s, this
//! only decides.
//!
//! The results can be many more than fit on screen: the view holds `VISIBLE_ROWS` rows of them,
//! and the selection moving past the first or last row scrolls the next ones in. A shell sees only
//! the rows on screen, `selected` and the cell a click picks count from the first of them.

use std::cmp::Reverse;
use std::collections::HashMap;

use super::emoji_data::{Emoji, TABLE};
use super::key_types::{
    Caret, CloseReason, Key, Out, PopupItem, PopupKind, PopupView, ShellEvent, Sym, TextOp, Verdict,
};

/// Rows of the grid on screen at once.
pub const VISIBLE_ROWS: usize = 6;

/// How many of the most used emoji `EmojiPicker::usage` hands back to be kept.
const USAGE_KEPT: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmojiConfig {
    pub columns: u32,
    pub max_results: usize,
    /// Show the search text underlined in the target field.
    pub preedit: bool,
    /// Characters that open the picker with Super held.
    pub keys: Vec<char>,
}

impl Default for EmojiConfig {
    fn default() -> Self {
        Self {
            columns: 8,
            max_results: 48,
            preedit: true,
            keys: vec!['.', ';'],
        }
    }
}

/// Indices into `table` of what matches `query`: every word of it must be in the name or the
/// keywords. Names starting with the first word come first, then names holding every word, then
/// the rest. Within each of those the shorter name comes first (so `fire` is above `fire
/// engine`), then table order. An empty query matches everything, in table order.
pub fn search(table: &[Emoji], query: &str, max: usize) -> Vec<usize> {
    search_by_use(table, query, max, &|_| 0)
}

/// [`search`] with the emoji picked most often first: `uses` says how many times an emoji (its
/// glyph) was picked. Only the order inside each of the groups above changes, a name that
/// starts with the query is still above one that merely has it, however much the latter is used.
/// With nothing typed the used ones come first, the most used on top, then the rest in table
/// order.
pub fn search_by_use(
    table: &[Emoji],
    query: &str,
    max: usize,
    uses: &dyn Fn(&str) -> u32,
) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut hits: Vec<(u8, Reverse<u32>, usize, usize)> = Vec::new();
    for (index, (glyph, name, keywords)) in table.iter().enumerate() {
        let in_name = |w: &String| name.contains(w.as_str());
        let in_any = |w: &String| in_name(w) || keywords.contains(w.as_str());
        if !words.iter().all(in_any) {
            continue;
        }
        let rank = match words.first() {
            None => 0,
            Some(first) if name.starts_with(first.as_str()) => 0,
            Some(_) if words.iter().all(in_name) => 1,
            Some(_) => 2,
        };
        // With nothing typed the table's own order is the point, it is a tour of the emoji.
        let length = if words.is_empty() { 0 } else { name.len() };
        hits.push((rank, Reverse(uses(*glyph)), length, index));
    }
    hits.sort();
    hits.into_iter()
        .map(|(_, _, _, index)| index)
        .take(max)
        .collect()
}

pub struct EmojiPicker {
    cfg: EmojiConfig,
    table: &'static [Emoji],
    open: bool,
    query: String,
    results: Vec<usize>,
    selected: usize,
    /// The first row of the results that is on screen.
    scroll: usize,
    /// How many times each emoji (its glyph) was picked, to list the most used first.
    usage: HashMap<String, u32>,
    /// The key that opened it: its repeats must not toggle it shut.
    activator: Option<u32>,
    preedit_shown: bool,
}

impl EmojiPicker {
    pub fn new(cfg: EmojiConfig) -> Self {
        Self::with_table(cfg, TABLE)
    }

    pub fn with_table(cfg: EmojiConfig, table: &'static [Emoji]) -> Self {
        Self {
            cfg,
            table,
            open: false,
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            scroll: 0,
            usage: HashMap::new(),
            activator: None,
            preedit_shown: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// What was picked how often before, from what the compositor kept.
    pub fn set_usage(&mut self, usage: Vec<(String, u32)>) {
        self.usage = usage.into_iter().collect();
    }

    /// The most used emoji and their counts, the most used first, for the compositor to keep.
    pub fn usage(&self) -> Vec<(String, u32)> {
        let mut usage: Vec<(String, u32)> = self
            .usage
            .iter()
            .map(|(glyph, count)| (glyph.clone(), *count))
            .collect();
        usage.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        usage.truncate(USAGE_KEPT);
        usage
    }

    /// What matches `query`, the most used first.
    fn ranked(&self, query: &str) -> Vec<usize> {
        let uses = |glyph: &str| self.usage.get(glyph).copied().unwrap_or(0);
        search_by_use(self.table, query, self.cfg.max_results, &uses)
    }

    pub fn activator(&self) -> Option<u32> {
        self.activator
    }

    /// `key` is the chord that opens (or, while open, closes) the picker.
    pub fn is_chord(&self, key: &Key) -> bool {
        key.pressed
            && !key.repeat
            && key.mods.logo
            && !key.mods.ctrl
            && !key.mods.alt
            && matches!(key.sym, Sym::Char(c) if self.cfg.keys.contains(&c))
    }

    pub fn open(&mut self, activator: u32, caret: Option<Caret>, outs: &mut Vec<Out>) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.scroll = 0;
        self.activator = Some(activator);
        self.preedit_shown = false;
        self.results = self.ranked("");
        outs.push(Out::Shell(ShellEvent::Open {
            kind: PopupKind::Emoji,
            caret,
            view: self.view(),
        }));
    }

    /// Clears the preedit, closes the popup. Does nothing when it is not open.
    pub fn close(&mut self, reason: CloseReason, outs: &mut Vec<Out>) {
        if !self.open {
            return;
        }
        self.clear_preedit(outs);
        self.open = false;
        self.query.clear();
        self.results.clear();
        outs.push(Out::Shell(ShellEvent::Close {
            kind: PopupKind::Emoji,
            reason,
        }));
    }

    /// A key while the picker is open. Everything but a modifier is kept from the client.
    pub fn on_key(&mut self, key: &Key, outs: &mut Vec<Out>) -> Verdict {
        if !self.open {
            return Verdict::Pass;
        }
        if matches!(key.sym, Sym::Modifier) {
            return Verdict::Pass;
        }
        let cols = self.cfg.columns.max(1) as i64;
        match key.sym {
            Sym::Escape => self.close(CloseReason::Dismissed, outs),
            Sym::Enter => {
                self.commit_selected(outs);
            }
            Sym::Backspace => {
                if self.query.pop().is_none() {
                    self.close(CloseReason::Dismissed, outs);
                } else {
                    self.refilter(outs);
                }
            }
            Sym::Left => self.step(-1, true, outs),
            Sym::Right | Sym::Tab => self.step(1, true, outs),
            Sym::BackTab => self.step(-1, true, outs),
            Sym::Up => self.step(-cols, false, outs),
            Sym::Down => self.step(cols, false, outs),
            Sym::Char(c) if !key.mods.shortcut() => {
                self.query.push(c);
                self.refilter(outs);
            }
            _ => {}
        }
        Verdict::Drop
    }

    /// A click (or any other pick from the shell) on cell `index`.
    pub fn pick(&mut self, index: usize, outs: &mut Vec<Out>) {
        // `index` counts from the first emoji on screen, which is what the shell was shown.
        let index = self.window().start.saturating_add(index);
        if self.open && index < self.window().end {
            self.selected = index;
            self.commit_selected(outs);
        }
    }

    fn columns(&self) -> usize {
        self.cfg.columns.max(1) as usize
    }

    /// Which of the results are on screen.
    fn window(&self) -> std::ops::Range<usize> {
        let start = (self.scroll * self.columns()).min(self.results.len());
        let end = (start + VISIBLE_ROWS * self.columns()).min(self.results.len());
        start..end
    }

    /// Scrolls just far enough for the selected emoji to be on screen.
    fn keep_selected_visible(&mut self) {
        let row = self.selected / self.columns();
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + VISIBLE_ROWS {
            self.scroll = row + 1 - VISIBLE_ROWS;
        }
    }

    fn commit_selected(&mut self, outs: &mut Vec<Out>) -> bool {
        let Some(&index) = self.results.get(self.selected) else {
            return false;
        };
        let glyph = self.table[index].0.to_string();
        let count = self.usage.entry(glyph.clone()).or_insert(0);
        *count = count.saturating_add(1);
        self.clear_preedit(outs);
        outs.push(Out::Text(TextOp::Commit(glyph.clone())));
        outs.push(Out::Shell(ShellEvent::Commit {
            kind: PopupKind::Emoji,
            text: glyph,
            delete_before: 0,
        }));
        self.close(CloseReason::Committed, outs);
        true
    }

    fn refilter(&mut self, outs: &mut Vec<Out>) {
        self.results = self.ranked(&self.query);
        self.selected = 0;
        self.scroll = 0;
        if self.cfg.preedit {
            if self.query.is_empty() {
                self.clear_preedit(outs);
            } else {
                outs.push(Out::Text(TextOp::Preedit(self.query.clone())));
                self.preedit_shown = true;
            }
        }
        self.update(outs);
    }

    fn step(&mut self, delta: i64, wrap: bool, outs: &mut Vec<Out>) {
        let len = self.results.len() as i64;
        if len == 0 {
            return;
        }
        let next = self.selected as i64 + delta;
        self.selected = if wrap {
            next.rem_euclid(len)
        } else {
            next.clamp(0, len - 1)
        } as usize;
        self.keep_selected_visible();
        self.update(outs);
    }

    fn clear_preedit(&mut self, outs: &mut Vec<Out>) {
        if self.preedit_shown {
            outs.push(Out::Text(TextOp::ClearPreedit));
            self.preedit_shown = false;
        }
    }

    fn update(&self, outs: &mut Vec<Out>) {
        outs.push(Out::Shell(ShellEvent::Update {
            kind: PopupKind::Emoji,
            view: self.view(),
        }));
    }

    fn view(&self) -> PopupView {
        let window = self.window();
        PopupView {
            base: String::new(),
            uppercase: false,
            query: self.query.clone(),
            columns: self.cfg.columns,
            selected: self.selected.saturating_sub(window.start) as u32,
            items: self.results[window]
                .iter()
                .map(|&index| PopupItem {
                    text: self.table[index].0.to_string(),
                    name: self.table[index].1.to_string(),
                })
                .collect(),
        }
    }
}
