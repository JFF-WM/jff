//! Types the key engine's state machines share (`key_engine`, `accent_picker`, `emoji_picker`,
//! `tap_hold`). Nothing here knows about Smithay: the input code turns a keysym into a [`Sym`] and
//! a serial into a [`Key`], and turns every [`Out`] back into a Wayland call.

use super::json::json_str;

/// Milliseconds on a clock the caller owns. The engine never reads a clock itself.
pub type Ms = u64;

/// Modifiers held when a key arrives. Caps Lock is not here: it is already in the keysym.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

impl Mods {
    /// Ctrl, Alt or Super make a shortcut, not text.
    pub fn shortcut(self) -> bool {
        self.ctrl || self.alt || self.logo
    }
}

/// What a key means to the pickers, from the keysym with layout, Shift and Caps Lock applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sym {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Tab,
    BackTab,
    Left,
    Right,
    Up,
    Down,
    /// Shift, Ctrl, Alt, Super, Caps Lock...: always goes through.
    Modifier,
    Other,
}

/// One key event as the pickers see it, after compositor bindings. `serial` names the event in
/// every [`Out`] that answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub serial: u32,
    /// Evdev code (the xkb keycode minus 8).
    pub code: u32,
    pub pressed: bool,
    /// Made by the compositor's key repeat, not by the keyboard.
    pub repeat: bool,
    pub sym: Sym,
    pub mods: Mods,
}

/// The text cursor in desktop coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKind {
    Accent,
    Emoji,
    /// Spell and grammar suggestions.
    Suggest,
    /// A program's list (`pick-list`).
    List,
}

impl PopupKind {
    pub fn name(self) -> &'static str {
        match self {
            PopupKind::Accent => "accent",
            PopupKind::Emoji => "emoji",
            PopupKind::Suggest => "suggest",
            PopupKind::List => "list",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Committed,
    Dismissed,
    /// The focus moved, the text field went away, or a game took the keys.
    Context,
}

impl CloseReason {
    pub fn name(self) -> &'static str {
        match self {
            CloseReason::Committed => "committed",
            CloseReason::Dismissed => "dismissed",
            CloseReason::Context => "context",
        }
    }
}

/// One cell of a popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupItem {
    pub text: String,
    /// Empty for an accent.
    pub name: String,
}

/// What a shell draws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PopupView {
    /// The key held, for an accent popup. Empty for emoji.
    pub base: String,
    pub uppercase: bool,
    /// The search text, for emoji. Empty for accents.
    pub query: String,
    pub columns: u32,
    pub selected: u32,
    pub items: Vec<PopupItem>,
}

/// What the desktop shell is told, over the `keyboard` group of `jff msg watch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    Open {
        kind: PopupKind,
        caret: Option<Caret>,
        view: PopupView,
    },
    /// The query or the selection changed.
    Update { kind: PopupKind, view: PopupView },
    Close {
        kind: PopupKind,
        reason: CloseReason,
    },
    /// What went into the text field. `delete_before` bytes before the cursor went first.
    Commit {
        kind: PopupKind,
        text: String,
        delete_before: u32,
    },
    /// The end of a `pick-list`: the entry that was picked, `None` for none, and whether its text
    /// is in the text field. The text itself is left out, it may be anyone's to read.
    Picked { index: Option<u32>, inserted: bool },
}

impl ShellEvent {
    /// One line of JSON, no trailing newline.
    pub fn to_json(&self) -> String {
        match self {
            ShellEvent::Open { kind, caret, view } => {
                let caret = caret.map_or("null".to_string(), |c| {
                    format!("{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}", c.x, c.y, c.w, c.h)
                });
                format!(
                    "{{\"event\":\"key-popup-open\",\"kind\":\"{}\",\"caret\":{caret},{}}}",
                    kind.name(),
                    view_members(view)
                )
            }
            ShellEvent::Update { kind, view } => format!(
                "{{\"event\":\"key-popup-update\",\"kind\":\"{}\",{}}}",
                kind.name(),
                view_members(view)
            ),
            ShellEvent::Close { kind, reason } => format!(
                "{{\"event\":\"key-popup-close\",\"kind\":\"{}\",\"reason\":\"{}\"}}",
                kind.name(),
                reason.name()
            ),
            ShellEvent::Commit {
                kind,
                text,
                delete_before,
            } => format!(
                "{{\"event\":\"key-text-commit\",\"kind\":\"{}\",\"text\":{},\"delete_before\":{delete_before}}}",
                kind.name(),
                json_str(text)
            ),
            ShellEvent::Picked { index, inserted } => format!(
                "{{\"event\":\"list-picked\",\"index\":{},\"inserted\":{inserted}}}",
                index.map_or("null".to_string(), |index| index.to_string())
            ),
        }
    }
}

fn view_members(view: &PopupView) -> String {
    let items: Vec<String> = view
        .items
        .iter()
        .map(|item| {
            format!(
                "{{\"text\":{},\"name\":{}}}",
                json_str(&item.text),
                json_str(&item.name)
            )
        })
        .collect();
    format!(
        "\"base\":{},\"uppercase\":{},\"query\":{},\"columns\":{},\"selected\":{},\"items\":[{}]",
        json_str(&view.base),
        view.uppercase,
        json_str(&view.query),
        view.columns,
        view.selected,
        items.join(",")
    )
}

/// A change to the focused text field, sent as `zwp_text_input_v3` events followed by `done`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextOp {
    /// The search text, shown underlined in the field.
    Preedit(String),
    ClearPreedit,
    Commit(String),
    /// Delete `delete_before` bytes before the cursor, then commit `text`.
    Replace {
        delete_before: u32,
        text: String,
    },
}

/// What the engine asks the input code to do. Order matters: they are done in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    /// The key (by serial) goes on to the client path.
    Pass(u32),
    /// The key (by serial) is kept from the client.
    Drop(u32),
    /// A key the engine makes up (tap-hold), in evdev code. Goes through the whole key path.
    Emit {
        code: u32,
        pressed: bool,
    },
    /// Call `on_timer(token)` after `ms`.
    Timer {
        token: u64,
        ms: Ms,
    },
    CancelTimer(u64),
    /// Stop the compositor's key repeat.
    StopRepeat,
    Text(TextOp),
    Shell(ShellEvent),
    /// Ask for the text around the cursor, to look up suggestions: answered later through
    /// `KeyEngine::suggest_results` with the same id.
    SuggestQuery(u64),
}

/// What a picker does with a key it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Drop,
}
