//! Press-and-hold accents. The press of an eligible letter goes through at once (typing keeps
//! zero latency), and a timer starts. Released before it fires, nothing happened. Still held
//! when it fires, the repeats of that key are kept from the client and the shell is asked to show
//! the accents, a number, the arrows with Enter or Space, or a click then replaces the letter.
//!
//! The compositor repeats keys itself while this runs (`input/repeat.rs`), which is what makes
//! "the repeats of that key" something the engine can see at all.

use super::key_types::{
    Caret, CloseReason, Key, Ms, Out, PopupItem, PopupKind, PopupView, ShellEvent, Sym, TextOp,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccentConfig {
    pub hold_ms: Ms,
    /// Lowercase letter and its lowercase variants, at most nine (one per number key).
    pub map: Vec<(char, Vec<char>)>,
}

impl Default for AccentConfig {
    fn default() -> Self {
        let map = [
            ('a', "àáâäæãåā"),
            ('e', "èéêëēėę"),
            ('i', "îïíīįì"),
            ('o', "ôöòóœøōõ"),
            ('u', "ûüùúū"),
            ('c', "çćč"),
            ('n', "ñń"),
            ('s', "ßśš"),
            ('y', "ÿ"),
            ('z', "žźż"),
        ];
        Self {
            hold_ms: 350,
            map: map
                .iter()
                .map(|(base, variants)| (*base, variants.chars().collect()))
                .collect(),
        }
    }
}

enum State {
    Idle,
    /// The letter went through, the timer decides whether this becomes a hold.
    Armed {
        code: u32,
        token: u64,
        base: char,
        upper: bool,
        /// Repeats waiting for the timer, oldest first.
        queued: Vec<u32>,
    },
    Open {
        code: u32,
        /// The letter as typed, for how many bytes to delete.
        typed: char,
        variants: Vec<String>,
        base: char,
        upper: bool,
        selected: usize,
        base_down: bool,
    },
}

pub struct AccentPicker {
    cfg: AccentConfig,
    state: State,
}

impl AccentPicker {
    pub fn new(cfg: AccentConfig) -> Self {
        Self {
            cfg,
            state: State::Idle,
        }
    }

    pub fn hold_ms(&self) -> Ms {
        self.cfg.hold_ms
    }

    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Open { .. })
    }

    pub fn is_armed(&self) -> bool {
        matches!(self.state, State::Armed { .. })
    }

    /// Repeats parked in the queue: serials that have no answer yet.
    pub fn queued(&self) -> usize {
        match &self.state {
            State::Armed { queued, .. } => queued.len(),
            _ => 0,
        }
    }

    /// `Some(letter in lower case, typed in upper case)` for a letter that has accents.
    fn eligible(&self, c: char) -> Option<(char, bool)> {
        let mut lower = c.to_lowercase();
        let (base, rest) = (lower.next()?, lower.next());
        if rest.is_some() || !self.cfg.map.iter().any(|(b, _)| *b == base) {
            return None;
        }
        Some((base, c != base))
    }

    /// A press that can start a hold. True when it did: the caller lets the key through now and
    /// starts a timer for `token`.
    pub fn arm(&mut self, key: &Key, token: u64, outs: &mut Vec<Out>) -> bool {
        if !matches!(self.state, State::Idle) || !key.pressed || key.repeat || key.mods.shortcut() {
            return false;
        }
        let Sym::Char(c) = key.sym else {
            return false;
        };
        let Some((base, upper)) = self.eligible(c) else {
            return false;
        };
        self.state = State::Armed {
            code: key.code,
            token,
            base,
            upper,
            queued: Vec::new(),
        };
        outs.push(Out::Timer {
            token,
            ms: self.cfg.hold_ms,
        });
        true
    }

    /// A key while armed or open. True when this answered it (a `Pass` or `Drop` for its serial,
    /// or a parked repeat is in `outs` or kept), false leaves it to the caller as if idle.
    pub fn on_key(&mut self, key: &Key, outs: &mut Vec<Out>) -> bool {
        match &mut self.state {
            State::Idle => false,
            State::Armed {
                code,
                token,
                queued,
                ..
            } => {
                if key.code == *code && key.repeat && key.pressed {
                    queued.push(key.serial);
                    return true;
                }
                if key.code == *code && !key.pressed {
                    outs.push(Out::CancelTimer(*token));
                    outs.extend(queued.drain(..).map(Out::Pass));
                    outs.push(Out::Pass(key.serial));
                    self.state = State::Idle;
                    return true;
                }
                if !key.pressed || matches!(key.sym, Sym::Modifier) {
                    return false;
                }
                // Another letter while one is held: it was typing, not a hold.
                outs.push(Out::CancelTimer(*token));
                outs.extend(queued.drain(..).map(Out::Pass));
                self.state = State::Idle;
                false
            }
            State::Open {
                code, base_down, ..
            } => {
                if key.code == *code {
                    if !key.pressed {
                        *base_down = false;
                        outs.push(Out::Pass(key.serial));
                    } else {
                        outs.push(Out::Drop(key.serial));
                    }
                    return true;
                }
                if !key.pressed {
                    return false;
                }
                self.open_key(key, outs)
            }
        }
    }

    fn open_key(&mut self, key: &Key, outs: &mut Vec<Out>) -> bool {
        let State::Open {
            variants, selected, ..
        } = &mut self.state
        else {
            return false;
        };
        let count = variants.len();
        match key.sym {
            Sym::Modifier => outs.push(Out::Pass(key.serial)),
            Sym::Char(c) if !key.mods.shortcut() && ('1'..='9').contains(&c) => {
                outs.push(Out::Drop(key.serial));
                self.pick(c as usize - '1' as usize, outs);
            }
            Sym::Left | Sym::Right => {
                let delta = if matches!(key.sym, Sym::Left) {
                    count - 1
                } else {
                    1
                };
                *selected = (*selected + delta) % count;
                outs.push(Out::Drop(key.serial));
                self.update(outs);
            }
            Sym::Enter => {
                outs.push(Out::Drop(key.serial));
                let at = *selected;
                self.pick(at, outs);
            }
            Sym::Char(' ') if !key.mods.shortcut() => {
                outs.push(Out::Drop(key.serial));
                let at = *selected;
                self.pick(at, outs);
            }
            Sym::Escape => {
                outs.push(Out::Drop(key.serial));
                self.close(CloseReason::Dismissed, outs);
            }
            // Anything else is typing: the popup goes away and the key is for the app.
            _ => {
                self.close(CloseReason::Dismissed, outs);
                return false;
            }
        }
        true
    }

    /// The hold timer fired. True when it was this picker's timer and the popup is now open.
    pub fn on_timer(&mut self, token: u64, caret: Option<Caret>, outs: &mut Vec<Out>) -> bool {
        let State::Armed {
            code,
            token: armed,
            base,
            upper,
            queued,
        } = &mut self.state
        else {
            return false;
        };
        if *armed != token {
            return false;
        }
        let variants: Vec<String> = self
            .cfg
            .map
            .iter()
            .find(|(b, _)| *b == *base)
            .map(|(_, v)| v.iter().take(9).map(|c| cased(*c, *upper)).collect())
            .unwrap_or_default();
        // Held back until now, and they are not going to the app.
        outs.extend(queued.drain(..).map(Out::Drop));
        if variants.is_empty() {
            self.state = State::Idle;
            return false;
        }
        let typed = if *upper {
            base.to_uppercase().next().unwrap_or(*base)
        } else {
            *base
        };
        self.state = State::Open {
            code: *code,
            typed,
            variants,
            base: *base,
            upper: *upper,
            selected: 0,
            base_down: true,
        };
        outs.push(Out::Shell(ShellEvent::Open {
            kind: PopupKind::Accent,
            caret,
            view: self.view(),
        }));
        true
    }

    /// Choose accent `index` (a number key, Enter, or a click on the popup).
    pub fn pick(&mut self, index: usize, outs: &mut Vec<Out>) {
        let State::Open {
            variants,
            typed,
            base_down,
            ..
        } = &self.state
        else {
            return;
        };
        let Some(text) = variants.get(index).cloned() else {
            return;
        };
        let delete_before = typed.len_utf8() as u32;
        let held = *base_down;
        outs.push(Out::Text(TextOp::Replace {
            delete_before,
            text: text.clone(),
        }));
        outs.push(Out::Shell(ShellEvent::Commit {
            kind: PopupKind::Accent,
            text,
            delete_before,
        }));
        // The letter may still be down: its repeats must not follow the accent into the app.
        if held {
            outs.push(Out::StopRepeat);
        }
        self.close(CloseReason::Committed, outs);
    }

    /// Back to idle whatever the state: the queued repeats go through, an open popup closes.
    pub fn reset(&mut self, reason: CloseReason, outs: &mut Vec<Out>) {
        match &mut self.state {
            State::Idle => {}
            State::Armed { token, queued, .. } => {
                outs.push(Out::CancelTimer(*token));
                outs.extend(queued.drain(..).map(Out::Pass));
                self.state = State::Idle;
            }
            State::Open { .. } => self.close(reason, outs),
        }
    }

    fn close(&mut self, reason: CloseReason, outs: &mut Vec<Out>) {
        if matches!(self.state, State::Open { .. }) {
            self.state = State::Idle;
            outs.push(Out::Shell(ShellEvent::Close {
                kind: PopupKind::Accent,
                reason,
            }));
        }
    }

    fn update(&self, outs: &mut Vec<Out>) {
        outs.push(Out::Shell(ShellEvent::Update {
            kind: PopupKind::Accent,
            view: self.view(),
        }));
    }

    fn view(&self) -> PopupView {
        let State::Open {
            variants,
            base,
            upper,
            selected,
            ..
        } = &self.state
        else {
            return PopupView::default();
        };
        PopupView {
            base: cased(*base, *upper),
            uppercase: *upper,
            query: String::new(),
            columns: variants.len() as u32,
            selected: *selected as u32,
            items: variants
                .iter()
                .map(|text| PopupItem {
                    text: text.clone(),
                    name: String::new(),
                })
                .collect(),
        }
    }
}

/// `c` in upper case when it has a single-letter one (ß has none, it stays).
fn cased(c: char, upper: bool) -> String {
    if !upper {
        return c.to_string();
    }
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(one), None) => one.to_string(),
        _ => c.to_string(),
    }
}
