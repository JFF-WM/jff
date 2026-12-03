//! The key engine: press-and-hold accents, the emoji picker, spell suggestions and tap-hold layers
//! behind one door.
//!
//! Two stages, because they need different things from xkb:
//!
//! [`KeyEngine::physical`], before xkb: tap-hold turns the keyboard's keys into the keys the
//!    user means (`Emit`). xkb never sees the physical CapsLock of a CapsLock-is-Ctrl setup.
//! [`KeyEngine::typed`], after the compositor's bindings: the pickers, which need the keysym
//!    and the modifiers xkb worked out. Answers every key with `Pass` or `Drop` by serial, and
//!    may park a key (a repeat of a held accent letter) and answer it later, still in order.
//!
//! Before either runs, `is_gaming_bypass` decides whether the engine is in the way. When it
//! says so, the key goes straight through. Nothing here reads a clock or touches Wayland: the
//! caller gives the facts (`Ctx`), runs the timers it is asked for (`Out::Timer`) and does what
//! every other `Out` says.

use std::collections::HashSet;

use super::accent_picker::{AccentConfig, AccentPicker};
use super::emoji_picker::{EmojiConfig, EmojiPicker};
use super::key_bypass::{is_gaming_bypass, BypassFacts, Feature};
use super::key_types::{Caret, CloseReason, Key, Out, Verdict};
use super::suggest_picker::{SuggestConfig, SuggestPicker, Suggestion};
use super::tap_hold::{TapHold, TapHoldConfig};

/// Each part is off until the config turns it on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyEngineConfig {
    pub accent: Option<AccentConfig>,
    pub emoji: Option<EmojiConfig>,
    pub suggest: Option<SuggestConfig>,
    pub tap_hold: TapHoldConfig,
}

impl KeyEngineConfig {
    pub fn is_enabled(&self) -> bool {
        self.accent.is_some()
            || self.emoji.is_some()
            || self.suggest.is_some()
            || !self.tap_hold.is_empty()
    }
}

/// What the caller knows about the moment a key arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ctx {
    pub facts: BypassFacts,
    /// Which surface has the keyboard, 0 for none. Only compared for equality.
    pub focus: u64,
    /// The text cursor, when the text input told where it is.
    pub caret: Option<Caret>,
}

pub struct KeyEngine {
    accent: Option<AccentPicker>,
    emoji: Option<EmojiPicker>,
    suggest: Option<SuggestPicker>,
    tap_hold: TapHold,
    /// Keys whose press was kept from the client: their release (and repeats) are too.
    consumed: HashSet<u32>,
    next_token: u64,
    /// Whether each part was bypassed at the last look: a change resets it.
    bypassed: (bool, bool, bool, bool),
    focus: u64,
}

impl KeyEngine {
    pub fn new(cfg: KeyEngineConfig) -> Self {
        Self {
            accent: cfg.accent.map(AccentPicker::new),
            emoji: cfg.emoji.map(EmojiPicker::new),
            suggest: cfg.suggest.map(SuggestPicker::new),
            tap_hold: TapHold::new(cfg.tap_hold),
            consumed: HashSet::new(),
            next_token: 1,
            bypassed: (false, false, false, false),
            focus: 0,
        }
    }

    /// How often each emoji was picked before, for the picker to list the most used first.
    pub fn set_emoji_usage(&mut self, usage: Vec<(String, u32)>) {
        if let Some(emoji) = self.emoji.as_mut() {
            emoji.set_usage(usage);
        }
    }

    /// The counts to keep: what `set_emoji_usage` was given, and every pick since.
    pub fn emoji_usage(&self) -> Vec<(String, u32)> {
        self.emoji
            .as_ref()
            .map(EmojiPicker::usage)
            .unwrap_or_default()
    }

    pub fn is_enabled(&self) -> bool {
        self.accent.is_some()
            || self.emoji.is_some()
            || self.suggest.is_some()
            || self.tap_hold.is_enabled()
    }

    pub fn tap_hold_enabled(&self) -> bool {
        self.tap_hold.is_enabled()
    }

    /// Accents, emoji or suggestions are on: the compositor has to repeat keys itself for them to
    /// see repeats, and act as the input method for the text field to be enabled at all.
    pub fn pickers_enabled(&self) -> bool {
        self.accent.is_some() || self.emoji.is_some() || self.suggest.is_some()
    }

    pub fn suggest_open(&self) -> bool {
        self.suggest.as_ref().is_some_and(SuggestPicker::is_open)
    }

    /// The suggest picker's settings, when it is on.
    pub fn suggest_config(&self) -> Option<&SuggestConfig> {
        self.suggest.as_ref().map(SuggestPicker::config)
    }

    pub fn accent_open(&self) -> bool {
        self.accent.as_ref().is_some_and(AccentPicker::is_open)
    }

    pub fn emoji_open(&self) -> bool {
        self.emoji.as_ref().is_some_and(EmojiPicker::is_open)
    }

    pub fn tap_hold_pending(&self) -> bool {
        self.tap_hold.is_pending()
    }

    pub fn layers_active(&self) -> usize {
        self.tap_hold.layers_active()
    }

    /// Key events held back for later: they have no answer yet.
    pub fn deferred(&self) -> usize {
        self.accent.as_ref().map_or(0, AccentPicker::queued)
    }

    /// Stage 1: a physical key, by evdev code, before xkb sees it.
    pub fn physical(&mut self, code: u32, pressed: bool, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        if !self.tap_hold.is_enabled() {
            outs.push(Out::Emit { code, pressed });
        } else if pressed {
            let bypass = is_gaming_bypass(&ctx.facts, Feature::TapHold);
            self.tap_hold
                .press(code, bypass, &mut self.next_token, &mut outs);
        } else {
            self.tap_hold.release(code, &mut outs);
        }
        outs
    }

    /// Stage 2: a key the compositor's bindings left alone.
    pub fn typed(&mut self, key: Key, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        self.typed_inner(&key, ctx, &mut outs);
        if key.pressed
            && !key.repeat
            && outs
                .iter()
                .any(|out| matches!(out, Out::Drop(serial) if *serial == key.serial))
        {
            self.consumed.insert(key.code);
        }
        outs
    }

    fn typed_inner(&mut self, key: &Key, ctx: &Ctx, outs: &mut Vec<Out>) {
        let accent_on = !is_gaming_bypass(&ctx.facts, Feature::Accent);
        let emoji_on = !is_gaming_bypass(&ctx.facts, Feature::Emoji);
        let suggest_on = !is_gaming_bypass(&ctx.facts, Feature::Suggest);

        if !key.pressed {
            if accent_on && self.accent.as_mut().is_some_and(|a| a.on_key(key, outs)) {
                return;
            }
            outs.push(if self.consumed.remove(&key.code) {
                Out::Drop(key.serial)
            } else {
                Out::Pass(key.serial)
            });
            return;
        }

        // The emoji picker is modal: it has every key until it closes.
        if emoji_on {
            if let Some(emoji) = self.emoji.as_mut().filter(|e| e.is_open()) {
                if emoji.is_chord(key) {
                    emoji.close(CloseReason::Dismissed, outs);
                    outs.push(Out::Drop(key.serial));
                } else if key.repeat && emoji.activator() == Some(key.code) {
                    outs.push(Out::Drop(key.serial));
                } else {
                    let verdict = emoji.on_key(key, outs);
                    outs.push(match verdict {
                        Verdict::Pass => Out::Pass(key.serial),
                        Verdict::Drop => Out::Drop(key.serial),
                    });
                }
                return;
            }
        }

        // Suggestions are modal only until the user types on.
        if suggest_on {
            if let Some(suggest) = self.suggest.as_mut().filter(|s| s.is_active()) {
                if suggest.is_chord(key) {
                    suggest.close(CloseReason::Dismissed, outs);
                    outs.push(Out::Drop(key.serial));
                } else if key.repeat && suggest.activator() == Some(key.code) {
                    outs.push(Out::Drop(key.serial));
                } else {
                    let verdict = suggest.on_key(key, outs);
                    outs.push(match verdict {
                        Verdict::Pass => Out::Pass(key.serial),
                        Verdict::Drop => Out::Drop(key.serial),
                    });
                }
                return;
            }
        }

        if accent_on && self.accent.as_mut().is_some_and(|a| a.on_key(key, outs)) {
            return;
        }

        // A repeat of a key whose press was kept: the key is not ours to give away now.
        if key.repeat && self.consumed.contains(&key.code) {
            outs.push(Out::Drop(key.serial));
            return;
        }

        if emoji_on {
            if let Some(emoji) = self.emoji.as_mut().filter(|e| e.is_chord(key)) {
                emoji.open(key.code, ctx.caret, outs);
                outs.push(Out::Drop(key.serial));
                return;
            }
        }

        if suggest_on {
            if let Some(suggest) = self.suggest.as_mut().filter(|s| s.is_chord(key)) {
                suggest.start(key.code, outs);
                outs.push(Out::Drop(key.serial));
                return;
            }
        }

        if accent_on {
            if let Some(accent) = self.accent.as_mut() {
                if accent.arm(key, self.next_token, outs) {
                    self.next_token += 1;
                }
            }
        }
        outs.push(Out::Pass(key.serial));
    }

    /// A timer the engine asked for fired.
    pub fn on_timer(&mut self, token: u64, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        if self.tap_hold.on_timer(token, &mut outs) {
            return outs;
        }
        if let Some(accent) = self.accent.as_mut() {
            accent.on_timer(token, ctx.caret, &mut outs);
        }
        outs
    }

    /// Look at the context without a key: the focus moved, a game took the keys, the text field
    /// went away. Anything half done is finished cleanly.
    pub fn context_changed(&mut self, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        outs
    }

    /// A compositor hotkey fired: tap-hold stops buffering until every key is up.
    pub fn note_hotkey(&mut self) -> Vec<Out> {
        let mut outs = Vec::new();
        self.tap_hold.suspend(&mut outs);
        outs
    }

    /// The shell picked cell `index` of the open popup.
    pub fn pick(&mut self, index: usize) -> Vec<Out> {
        let mut outs = Vec::new();
        if let Some(emoji) = self.emoji.as_mut().filter(|e| e.is_open()) {
            emoji.pick(index, &mut outs);
        } else if let Some(suggest) = self.suggest.as_mut().filter(|s| s.is_open()) {
            suggest.pick(index, &mut outs);
        } else if let Some(accent) = self.accent.as_mut() {
            accent.pick(index, &mut outs);
        }
        outs
    }

    /// The suggestions for question `id` (`Out::SuggestQuery`) came back. `caret` is where the row
    /// goes. A question the user has moved on from is dropped.
    pub fn suggest_results(&mut self, id: u64, items: Vec<Suggestion>, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        if let Some(suggest) = self.suggest.as_mut() {
            suggest.results(id, items, ctx.caret, &mut outs);
        }
        outs
    }

    /// Typing paused in a window that has `live-suggest`: ask for suggestions, unless something
    /// is open or asked already.
    pub fn suggest_start_live(&mut self, ctx: &Ctx) -> Vec<Out> {
        let mut outs = Vec::new();
        self.sync(ctx, &mut outs);
        if is_gaming_bypass(&ctx.facts, Feature::Suggest) {
            return outs;
        }
        if let Some(suggest) = self.suggest.as_mut().filter(|s| !s.is_active()) {
            suggest.start_live(&mut outs);
        }
        outs
    }

    /// The row open or asked for is a live one.
    pub fn suggest_live(&self) -> bool {
        self.suggest.as_ref().is_some_and(SuggestPicker::is_live)
    }

    /// Whether the suggest picker is open or waiting for an answer.
    pub fn suggest_active(&self) -> bool {
        self.suggest.as_ref().is_some_and(SuggestPicker::is_active)
    }

    /// Question `id` is still wanted: the user has not typed on or moved away since.
    pub fn suggest_waiting(&self, id: u64) -> bool {
        self.suggest.as_ref().is_some_and(|s| s.is_waiting(id))
    }

    /// Question `id` has no answer (nothing to look at, no backend).
    pub fn suggest_cancel(&mut self, id: u64) {
        if let Some(suggest) = self.suggest.as_mut() {
            suggest.cancel(id);
        }
    }

    /// The shell closed the open popup.
    pub fn dismiss(&mut self) -> Vec<Out> {
        let mut outs = Vec::new();
        self.close_pickers(CloseReason::Dismissed, &mut outs);
        outs
    }

    /// Everything half done is finished: for a config reload, before the engine is replaced.
    pub fn shutdown(&mut self) -> Vec<Out> {
        let mut outs = Vec::new();
        self.close_pickers(CloseReason::Context, &mut outs);
        self.tap_hold.flush(&mut outs);
        outs
    }

    fn close_pickers(&mut self, reason: CloseReason, outs: &mut Vec<Out>) {
        if let Some(accent) = self.accent.as_mut() {
            accent.reset(reason, outs);
        }
        if let Some(emoji) = self.emoji.as_mut() {
            emoji.close(reason, outs);
        }
        if let Some(suggest) = self.suggest.as_mut() {
            suggest.close(reason, outs);
        }
    }

    /// Reset what the context took away: a part that just became bypassed, or all of it when
    /// the focus moved.
    fn sync(&mut self, ctx: &Ctx, outs: &mut Vec<Out>) {
        let now = (
            is_gaming_bypass(&ctx.facts, Feature::Accent),
            is_gaming_bypass(&ctx.facts, Feature::Emoji),
            is_gaming_bypass(&ctx.facts, Feature::Suggest),
            is_gaming_bypass(&ctx.facts, Feature::TapHold),
        );
        let moved = ctx.focus != self.focus;
        if moved || (now.0 && !self.bypassed.0) {
            if let Some(accent) = self.accent.as_mut() {
                accent.reset(CloseReason::Context, outs);
            }
        }
        if moved || (now.1 && !self.bypassed.1) {
            if let Some(emoji) = self.emoji.as_mut() {
                emoji.close(CloseReason::Context, outs);
            }
        }
        if moved || (now.2 && !self.bypassed.2) {
            if let Some(suggest) = self.suggest.as_mut() {
                suggest.close(CloseReason::Context, outs);
            }
        }
        if moved || (now.3 && !self.bypassed.3) {
            self.tap_hold.flush(outs);
        }
        self.bypassed = now;
        self.focus = ctx.focus;
    }
}
