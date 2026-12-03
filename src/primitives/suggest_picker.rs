//! Spell and grammar suggestions on a key chord. `Super+/` (by default) asks for the suggestions
//! for the word before the text cursor, the answer comes later (a dictionary or a LanguageTool
//! server, `feature/spell.rs`), and a row of them opens above the cursor. A number, the arrows
//! with Enter, or a click then replaces the word.
//!
//! Nothing is looked at until the chord is pressed: no key is delayed, no text is read, no work is
//! done on the side. While the answer is pending a key typed cancels it (the text changed under
//! it), once the row is open the keys that are not its own close it and go on to the app.

use super::key_types::{
    Caret, CloseReason, Key, Mods, Out, PopupItem, PopupKind, PopupView, ShellEvent, Sym, TextOp,
    Verdict,
};

/// The most suggestions shown: one per number key.
pub const MAX_SUGGESTIONS: usize = 9;

/// Where suggestions come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpellBackend {
    /// A word list, `None` for the first of the usual places that exists.
    Dictionary { path: Option<String> },
    /// A spell checker speaking the ispell pipe protocol: `hunspell -d en_US -a`, `aspell -a`.
    Command { command: String },
    /// A LanguageTool server (`languagetool-server`), spelling and grammar.
    LanguageTool { url: String, language: String },
}

/// The modifier a live row's keys need (`live-modifier`): with it held, a number, Enter or a left
/// or right arrow is the row's. Plain keys are never taken while the user is typing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveModifier {
    #[default]
    Alt,
    Ctrl,
    Shift,
    Super,
}

impl LiveModifier {
    /// Exactly this modifier is held, and no other one.
    pub fn held(self, mods: Mods) -> bool {
        let want = (
            self == Self::Shift,
            self == Self::Ctrl,
            self == Self::Alt,
            self == Self::Super,
        );
        (mods.shift, mods.ctrl, mods.alt, mods.logo) == want
    }

    /// What the shell is told, so it can show the right key next to the numbers.
    pub fn name(self) -> &'static str {
        match self {
            Self::Alt => "alt",
            Self::Ctrl => "ctrl",
            Self::Shift => "shift",
            Self::Super => "super",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestConfig {
    /// Characters that ask for suggestions with Super held.
    pub keys: Vec<char>,
    pub max_results: usize,
    pub backend: SpellBackend,
    /// How long typing pauses before a window with `live-suggest` asks by itself, in ms.
    pub live_delay_ms: u64,
    /// The modifier the keys of a live row need.
    pub live_modifier: LiveModifier,
}

impl Default for SuggestConfig {
    fn default() -> Self {
        Self {
            keys: vec!['/'],
            max_results: 5,
            backend: SpellBackend::Dictionary { path: None },
            live_delay_ms: 700,
            live_modifier: LiveModifier::Alt,
        }
    }
}

/// One replacement: `delete_before` bytes before the cursor go, `text` is committed in their
/// place. `shown` is what the row shows (the part that changes, not the text carried over).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub shown: String,
    pub delete_before: u32,
    pub text: String,
}

enum State {
    Idle,
    /// The question went out. `activator` is the key that asked, still down (none when asked
    /// by a typing pause), `live` says it was.
    Pending {
        id: u64,
        activator: Option<u32>,
        live: bool,
    },
    Open {
        activator: Option<u32>,
        live: bool,
        items: Vec<Suggestion>,
        selected: usize,
    },
}

pub struct SuggestPicker {
    cfg: SuggestConfig,
    state: State,
    next_id: u64,
}

impl SuggestPicker {
    pub fn new(cfg: SuggestConfig) -> Self {
        Self {
            cfg,
            state: State::Idle,
            next_id: 1,
        }
    }

    pub fn config(&self) -> &SuggestConfig {
        &self.cfg
    }

    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Open { .. })
    }

    /// Asked, or open: either way the picker has the keys.
    pub fn is_active(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    pub fn activator(&self) -> Option<u32> {
        match self.state {
            State::Pending { activator, .. } | State::Open { activator, .. } => activator,
            State::Idle => None,
        }
    }

    /// Asked by a typing pause (`live-suggest`), not by the chord: no toast says how it went.
    pub fn is_live(&self) -> bool {
        matches!(
            self.state,
            State::Pending { live: true, .. } | State::Open { live: true, .. }
        )
    }

    /// `key` is the chord that asks (or, while active, cancels).
    pub fn is_chord(&self, key: &Key) -> bool {
        key.pressed
            && !key.repeat
            && key.mods.logo
            && !key.mods.ctrl
            && !key.mods.alt
            && matches!(key.sym, Sym::Char(c) if self.cfg.keys.contains(&c))
    }

    /// The chord was pressed: ask the caller for the text around the cursor.
    pub fn start(&mut self, activator: u32, outs: &mut Vec<Out>) {
        let id = self.next_id;
        self.next_id += 1;
        self.state = State::Pending {
            id,
            activator: Some(activator),
            live: false,
        };
        outs.push(Out::SuggestQuery(id));
    }

    /// Typing paused in a window that asked for live suggestions.
    pub fn start_live(&mut self, outs: &mut Vec<Out>) {
        let id = self.next_id;
        self.next_id += 1;
        self.state = State::Pending {
            id,
            activator: None,
            live: true,
        };
        outs.push(Out::SuggestQuery(id));
    }

    /// The answer to question `id`. Nothing happens for an answer nobody waits for any more.
    /// True when the row opened.
    pub fn results(
        &mut self,
        id: u64,
        mut items: Vec<Suggestion>,
        caret: Option<Caret>,
        outs: &mut Vec<Out>,
    ) -> bool {
        let State::Pending {
            id: waiting,
            activator,
            live,
        } = self.state
        else {
            return false;
        };
        if waiting != id {
            return false;
        }
        items.truncate(self.cfg.max_results.clamp(1, MAX_SUGGESTIONS));
        if items.is_empty() {
            self.state = State::Idle;
            return false;
        }
        self.state = State::Open {
            activator,
            live,
            items,
            selected: 0,
        };
        outs.push(Out::Shell(ShellEvent::Open {
            kind: PopupKind::Suggest,
            caret,
            view: self.view(),
        }));
        true
    }

    /// Question `id` is still waiting for its answer.
    pub fn is_waiting(&self, id: u64) -> bool {
        matches!(self.state, State::Pending { id: waiting, .. } if waiting == id)
    }

    /// Question `id` cannot be answered.
    pub fn cancel(&mut self, id: u64) {
        if matches!(self.state, State::Pending { id: waiting, .. } if waiting == id) {
            self.state = State::Idle;
        }
    }

    /// Back to idle whatever the state: an open row closes.
    pub fn close(&mut self, reason: CloseReason, outs: &mut Vec<Out>) {
        let was_open = self.is_open();
        self.state = State::Idle;
        if was_open {
            outs.push(Out::Shell(ShellEvent::Close {
                kind: PopupKind::Suggest,
                reason,
            }));
        }
    }

    /// A key while asked or open.
    pub fn on_key(&mut self, key: &Key, outs: &mut Vec<Out>) -> Verdict {
        if matches!(key.sym, Sym::Modifier) {
            return Verdict::Pass;
        }
        if !self.is_open() {
            // Typing while the answer is on its way: the text it was about is gone.
            self.state = State::Idle;
            return Verdict::Pass;
        }
        if self.is_live() {
            return self.on_live_key(key, outs);
        }
        match key.sym {
            Sym::Escape => self.close(CloseReason::Dismissed, outs),
            Sym::Enter => {
                if let State::Open { selected, .. } = self.state {
                    self.pick(selected, outs);
                }
            }
            Sym::Left | Sym::Up | Sym::BackTab => self.step(-1, outs),
            Sym::Right | Sym::Down | Sym::Tab => self.step(1, outs),
            Sym::Char(c) if !key.mods.shortcut() && ('1'..='9').contains(&c) => {
                self.pick(c as usize - '1' as usize, outs);
            }
            // Anything else is the user going on typing.
            _ => {
                self.close(CloseReason::Dismissed, outs);
                return Verdict::Pass;
            }
        }
        Verdict::Drop
    }

    /// A key while a live row is open. The user is typing, so plain keys are never taken: the
    /// `live-modifier` (Alt by default) with a number or Enter or an arrow is the row's, anything
    /// else closes it and goes on.
    fn on_live_key(&mut self, key: &Key, outs: &mut Vec<Out>) -> Verdict {
        let alt = self.cfg.live_modifier.held(key.mods);
        match key.sym {
            Sym::Char(c) if alt && ('1'..='9').contains(&c) => {
                self.pick(c as usize - '1' as usize, outs)
            }
            Sym::Enter if alt => {
                if let State::Open { selected, .. } = self.state {
                    self.pick(selected, outs);
                }
            }
            Sym::Left if alt => self.step(-1, outs),
            Sym::Right if alt => self.step(1, outs),
            _ => {
                self.close(CloseReason::Dismissed, outs);
                return Verdict::Pass;
            }
        }
        Verdict::Drop
    }

    /// Choose suggestion `index` (a number key, Enter, or a click on the row).
    pub fn pick(&mut self, index: usize, outs: &mut Vec<Out>) {
        let State::Open { items, .. } = &self.state else {
            return;
        };
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        outs.push(Out::Text(TextOp::Replace {
            delete_before: item.delete_before,
            text: item.text.clone(),
        }));
        outs.push(Out::Shell(ShellEvent::Commit {
            kind: PopupKind::Suggest,
            text: item.text,
            delete_before: item.delete_before,
        }));
        self.close(CloseReason::Committed, outs);
    }

    fn step(&mut self, by: i64, outs: &mut Vec<Out>) {
        let State::Open {
            items, selected, ..
        } = &mut self.state
        else {
            return;
        };
        let count = items.len() as i64;
        *selected = (*selected as i64 + by).rem_euclid(count) as usize;
        outs.push(Out::Shell(ShellEvent::Update {
            kind: PopupKind::Suggest,
            view: self.view(),
        }));
    }

    fn view(&self) -> PopupView {
        let State::Open {
            items,
            selected,
            live,
            ..
        } = &self.state
        else {
            return PopupView::default();
        };
        PopupView {
            // Tells the shell which modifier the numbers need.
            base: if *live {
                self.cfg.live_modifier.name().into()
            } else {
                String::new()
            },
            uppercase: false,
            query: String::new(),
            columns: items.len() as u32,
            selected: *selected as u32,
            items: items
                .iter()
                .map(|item| PopupItem {
                    text: item.shown.clone(),
                    name: String::new(),
                })
                .collect(),
        }
    }
}
