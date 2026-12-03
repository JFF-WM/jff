//! When the key engine must stay out of the way: games.
//!
//! Evaluated first for every key, before any tap-hold, accent or emoji logic, so a game pays
//! nothing: no buffering, no timer, no delay.

/// What is true of the surface that has the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BypassFacts {
    /// Some surface has the keyboard at all.
    pub focused: bool,
    /// `wp_content_type_v1` says `game` (a `window-rule` may say it instead).
    pub content_game: bool,
    /// `zwp_keyboard_shortcuts_inhibit_v1` is active.
    pub shortcuts_inhibited: bool,
    /// `zwp_pointer_constraints_v1`: the pointer is locked or confined.
    pub pointer_constrained: bool,
    /// `zwp_text_input_v3` is enabled on the surface.
    pub text_input_enabled: bool,
}

/// The parts of the engine that can be switched off separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Accent,
    Emoji,
    Suggest,
    TapHold,
}

impl BypassFacts {
    /// Any of the three signals a game gives.
    pub fn game_like(&self) -> bool {
        self.content_game || self.shortcuts_inhibited || self.pointer_constrained
    }

    /// A game opened its chat: the text field is on and the pointer is free again. This is the
    /// one way back in while the game's other signals stay up, and it ends the moment the chat
    /// closes (the text field goes off, or the pointer is locked again).
    pub fn chat_open(&self) -> bool {
        self.text_input_enabled && !self.pointer_constrained
    }
}

/// Whether every key must go straight through, with no delay, for `feature`.
///
/// - Nothing has the keyboard: nothing to filter.
/// - A game (content type, shortcuts inhibitor or pointer constraint) is bypassed, unless its
///   chat is open.
/// - Accents, emoji and suggestions also need a text field: no `text-input` on the surface, no picker.
///   Tap-hold does not, it works in any window.
pub fn is_gaming_bypass(facts: &BypassFacts, feature: Feature) -> bool {
    if !facts.focused {
        return true;
    }
    if facts.game_like() && !facts.chat_open() {
        return true;
    }
    match feature {
        Feature::Accent | Feature::Emoji | Feature::Suggest => !facts.text_input_enabled,
        Feature::TapHold => false,
    }
}
