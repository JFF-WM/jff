//! The key engine (`primitives/key_engine.rs`) at the compositor's door.
//!
//! The engine decides, this reads what is true of the focused surface, gives the engine the keys,
//! and does what it answers: lets a key go on, keeps it back, makes one up, starts a timer, edits
//! the text field, tells the shell. It runs in two places of `keyboard_key`: before xkb for
//! tap-hold (`key_engine_physical`), and after the compositor's bindings for the pickers
//! (`route_key`), in front of the client-bound `xx_keyboard_filter`.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use smithay::backend::input::{ButtonState, InputTime, KeyState, Keycode};
use smithay::input::keyboard::{KeyboardHandle, KeyboardSource, Keysym};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::Serial;
use smithay::wayland::pointer_constraints::with_pointer_constraint;
use smithay::wayland::text_input::TextInputSeat;

use crate::feature::overview_mode::typed_char;
use crate::input::pick_list::PickListState;
use crate::input::BTN_LEFT;
use crate::ipc::events::Event;
use crate::primitives::key_bypass::{is_gaming_bypass, BypassFacts, Feature};
use crate::primitives::key_engine::{Ctx, KeyEngine, KeyEngineConfig};
use crate::primitives::key_types::{Caret, CloseReason, Key, Mods, Out, ShellEvent, Sym, TextOp};
use crate::protocol::content_type::{content, Content};
use crate::protocol::xx_hotkey::is_modifier_keysym;
use crate::state::JffState;

/// What a key meant when it went down: kept for its repeats, which carry no keysym of their own.
#[derive(Clone, Copy, Debug)]
pub struct KeyInfo {
    pub sym: Sym,
    pub mods: Mods,
}

impl KeyInfo {
    pub const OTHER: KeyInfo = KeyInfo {
        sym: Sym::Other,
        mods: Mods {
            shift: false,
            ctrl: false,
            alt: false,
            logo: false,
        },
    };
}

/// `sym` with layout, Shift and Caps Lock applied, as the pickers understand it.
pub fn key_info(sym: Keysym, mods: Mods) -> KeyInfo {
    let sym = if is_modifier_keysym(sym.raw()) {
        Sym::Modifier
    } else if sym == Keysym::Escape {
        Sym::Escape
    } else if sym == Keysym::Return || sym == Keysym::KP_Enter {
        Sym::Enter
    } else if sym == Keysym::BackSpace {
        Sym::Backspace
    } else if sym == Keysym::Tab {
        Sym::Tab
    } else if sym == Keysym::ISO_Left_Tab {
        Sym::BackTab
    } else if sym == Keysym::Left {
        Sym::Left
    } else if sym == Keysym::Right {
        Sym::Right
    } else if sym == Keysym::Up {
        Sym::Up
    } else if sym == Keysym::Down {
        Sym::Down
    } else {
        // Ctrl, Alt and Super are `mods`: the character itself is still what the key types.
        typed_char(sym, false, false, false).map_or(Sym::Other, Sym::Char)
    };
    KeyInfo { sym, mods }
}

/// A key the engine holds on to (or has not answered yet), as `keyboard_key` got it.
pub struct RawKey {
    code: Keycode,
    state: KeyState,
    serial: Serial,
    time: InputTime,
    mods_changed: bool,
}

/// The key engine and what it needs between calls.
pub struct KeyGlue {
    pub engine: KeyEngine,
    held: HashMap<u32, RawKey>,
    timers: HashMap<u64, RegistrationToken>,
    /// Whether the compositor was repeating keys at the last look.
    repeating: bool,
    /// The pause timer of live suggestions, started by every typed key.
    live_timer: Option<RegistrationToken>,
    /// The text a live look was last made for, so the same text is not looked at twice.
    live_last: Option<(String, u32)>,
    /// The enabled text field is a password or says its content is sensitive.
    pub sensitive: bool,
    /// Last time a text field was seen enabled, lets an open popup ride out a short blip.
    text_input_last_on: Cell<Option<Instant>>,
    /// The window whose text field was asked to enter again because it was not enabled while
    /// the user typed, how many times, and when last.
    text_input_nudged: Option<(ObjectId, u8, Instant)>,
    /// A program's list at the text cursor.
    pub pick_list: PickListState,
}

impl KeyGlue {
    pub fn new(cfg: KeyEngineConfig) -> Self {
        let mut engine = KeyEngine::new(cfg);
        engine.set_emoji_usage(crate::feature::emoji_usage::read());
        Self {
            engine,
            held: HashMap::new(),
            timers: HashMap::new(),
            repeating: false,
            live_timer: None,
            live_last: None,
            sensitive: false,
            text_input_last_on: Cell::new(None),
            text_input_nudged: None,
            pick_list: PickListState::default(),
        }
    }
}

/// Text field changes of one batch, folded into what a single `done` applies.
#[derive(Default)]
pub(super) struct TextBatch {
    /// `Some(None)` clears the preedit.
    preedit: Option<Option<String>>,
    delete: u32,
    commit: Option<String>,
}

impl TextBatch {
    pub(super) fn add(&mut self, op: TextOp) {
        match op {
            TextOp::Preedit(text) => self.preedit = Some(Some(text)),
            TextOp::ClearPreedit => self.preedit = Some(None),
            TextOp::Commit(text) => self.commit = Some(text),
            TextOp::Replace {
                delete_before,
                text,
            } => {
                self.delete = delete_before;
                self.commit = Some(text);
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.preedit.is_none() && self.delete == 0 && self.commit.is_none()
    }
}

/// The xkb keycode of an evdev code.
fn keycode(evdev: u32) -> Keycode {
    Keycode::from(evdev + 8)
}

impl JffState {
    /// `zwp_text_input_v3` is enabled on the surface that has the keyboard.
    fn text_input_enabled(&self) -> bool {
        let on = Cell::new(false);
        self.seat
            .text_input()
            .with_active_text_input(|_, _| on.set(true));
        if on.get() {
            self.key_glue.text_input_last_on.set(Some(Instant::now()));
            return true;
        }
        // A popup is open: a text field that went away for a moment doesn't close it.
        let popup_open = self.key_glue.engine.emoji_open()
            || self.key_glue.engine.accent_open()
            || self.key_glue.engine.suggest_open()
            || self.key_glue.pick_list.is_open();
        popup_open
            && self
                .key_glue
                .text_input_last_on
                .get()
                .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
    }

    /// The text cursor as the focused text field reported it (`set_cursor_rectangle`), in desktop
    /// coordinates. Only a text field that sends one has it, the others leave the popup to the
    /// fallback position.
    fn text_input_caret(&self) -> Option<Caret> {
        let handle = self.seat.text_input();
        let rect = handle.cursor_rectangle()?;
        let surface = handle.focus()?;
        let parent =
            crate::protocol::text_input::surface_rect(&self.desk, &self.outputs, &surface)?;
        Some(Caret {
            x: parent.loc.x + rect.loc.x,
            y: parent.loc.y + rect.loc.y,
            w: rect.size.w,
            h: rect.size.h,
        })
    }

    /// What is true of the focused surface right now. `with_caret` also asks where the text
    /// cursor is, which costs a lookup: only for the moments a popup can open.
    pub(crate) fn key_ctx(&self, with_caret: bool) -> Ctx {
        let Some(focus) = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
        else {
            return Ctx::default();
        };
        let pointer_constrained = self.seat.get_pointer().is_some_and(|pointer| {
            with_pointer_constraint(&focus, &pointer, |constraint| {
                constraint.is_some_and(|c| c.is_active())
            })
        });
        let facts = BypassFacts {
            focused: true,
            content_game: matches!(content(&focus), Some(Content::Game)),
            shortcuts_inhibited: self.surface_inhibits_shortcuts(&focus),
            pointer_constrained,
            text_input_enabled: self.text_input_enabled(),
        };
        let mut hasher = DefaultHasher::new();
        focus.id().hash(&mut hasher);
        let caret = if with_caret && facts.text_input_enabled {
            crate::protocol::text_input::caret_rect(&self.text_input, &self.desk, &self.outputs)
                .map(|rect| Caret {
                    x: rect.loc.x,
                    y: rect.loc.y,
                    w: rect.size.w,
                    h: rect.size.h,
                })
                // No input method is running: the rectangle the text field itself sent.
                .or_else(|| self.text_input_caret())
        } else {
            None
        };
        Ctx {
            facts,
            // 0 means nothing has the keyboard.
            focus: hasher.finish() | 1,
            caret,
        }
    }

    /// The compositor repeats keys itself, so the engine can see the repeats: a keyboard filter
    /// is bound, or a picker is on and not bypassed here.
    pub(crate) fn key_repeat_wanted(&self) -> bool {
        if self.xx_keyboard_filter_bound() {
            return true;
        }
        if !self.key_glue.engine.pickers_enabled() {
            return false;
        }
        let ctx = self.key_ctx(false);
        !is_gaming_bypass(&ctx.facts, Feature::Accent)
            || !is_gaming_bypass(&ctx.facts, Feature::Emoji)
            || !is_gaming_bypass(&ctx.facts, Feature::Suggest)
    }

    /// A physical key of the real keyboard, when tap-hold is on: it goes through the engine
    /// before xkb sees it.
    pub(crate) fn key_engine_physical(&mut self, key: Keycode, state: KeyState) {
        let ctx = self.key_ctx(false);
        let outs = self.key_glue.engine.physical(
            key.raw().saturating_sub(8),
            state == KeyState::Pressed,
            &ctx,
        );
        self.apply_key_outs(outs);
    }

    /// Step 2 of `keyboard_key`, for a key the bindings left alone: the pickers, then the
    /// input method's keyboard filter, then the client. `repeat` is the compositor's own repeat.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn route_key(
        &mut self,
        keyboard: &KeyboardHandle<JffState>,
        code: Keycode,
        state: KeyState,
        serial: Serial,
        time: InputTime,
        mods_changed: bool,
        repeat: bool,
        info: KeyInfo,
    ) {
        let raw = RawKey {
            code,
            state,
            serial,
            time,
            mods_changed,
        };
        let key = Key {
            serial: u32::from(serial),
            code: code.raw().saturating_sub(8),
            pressed: state == KeyState::Pressed,
            repeat,
            sym: info.sym,
            mods: info.mods,
        };
        if self.pick_list_key(&key) {
            return;
        }
        if !self.key_glue.engine.pickers_enabled() {
            self.deliver_key(keyboard, raw);
            self.text_input_nudge(&key);
            return;
        }
        // The emoji chord needs Super, a hold timer asks for the caret itself.
        let ctx = self.key_ctx(key.pressed && key.mods.logo);
        // Diagnostic: why did (or didn't) Super+. open the picker for this window?
        if key.pressed
            && !key.repeat
            && key.mods.logo
            && matches!(key.sym, Sym::Char('.' | ';' | ','))
        {
            tracing::info!(
                "emoji chord: sym={:?} focus={:?} facts={:?} bypass_emoji={} emoji_open_before={}",
                key.sym,
                self.seat
                    .get_keyboard()
                    .and_then(|keyboard| keyboard.current_focus())
                    .map(|surface| surface.id()),
                ctx.facts,
                is_gaming_bypass(&ctx.facts, Feature::Emoji),
                self.key_glue.engine.emoji_open(),
            );
        }
        self.key_glue.held.insert(key.serial, raw);
        let outs = self.key_glue.engine.typed(key, &ctx);
        self.apply_key_outs(outs);
        self.text_input_nudge(&key);
        self.live_suggest_arm(&key);
    }

    /// A window that starts with the keyboard (gedit, GTK3) can make its `zwp_text_input_v3`
    /// after the keyboard focus went to it, and then never hears `enter`: its text field stays
    /// off, so no picker and no live suggestion works until the focus leaves and comes back.
    /// While the user types in such a window, ask the text input to enter again, at most three
    /// times per window and a second apart.
    fn text_input_nudge(&mut self, key: &Key) {
        if !key.pressed
            || key.mods.shortcut()
            || !(self.key_glue.engine.pickers_enabled() || self.key_glue.pick_list.wanted)
            || self.text_input_enabled()
        {
            return;
        }
        let Some(focus) = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
        else {
            return;
        };
        let id = focus.id();
        let tries = match &self.key_glue.text_input_nudged {
            Some((last, tries, at)) if *last == id => {
                if *tries >= 3 || at.elapsed() < Duration::from_secs(1) {
                    return;
                }
                *tries
            }
            _ => 0,
        };
        self.key_glue.text_input_nudged = Some((id, tries + 1, Instant::now()));
        tracing::info!("text-input: not enabled in the focused window, entering it again");
        self.seat.text_input().enter();
    }

    /// A typed key restarts the pause that ends in a live look, in a window with `live-suggest`.
    fn live_suggest_arm(&mut self, key: &Key) {
        if !key.pressed || key.mods.shortcut() || !matches!(key.sym, Sym::Char(_) | Sym::Backspace)
        {
            return;
        }
        if let Some(timer) = self.key_glue.live_timer.take() {
            self.loop_handle.remove(timer);
        }
        let Some(delay) = self
            .key_glue
            .engine
            .suggest_config()
            .map(|cfg| cfg.live_delay_ms)
        else {
            return;
        };
        if !self.config.any_live_suggest() || !self.live_suggest_window() {
            return;
        }
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(delay)),
            |_, _, state| {
                state.key_glue.live_timer = None;
                state.live_suggest_fire();
                TimeoutAction::Drop
            },
        );
        self.key_glue.live_timer = timer.ok();
    }

    /// The window that has the keyboard has a `live-suggest` rule.
    fn live_suggest_window(&self) -> bool {
        let Some(mut surface) = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
        else {
            return false;
        };
        while let Some(parent) = smithay::wayland::compositor::get_parent(&surface) {
            surface = parent;
        }
        let (app_id, title) = crate::feature::osd::toplevel_names(&surface);
        let tag = crate::protocol::toplevel_tag::tag_of(&surface);
        let process = crate::state::process_of(&surface);
        self.config.live_suggest_for(&crate::config::WindowFacts {
            app_id: &app_id,
            title: &title,
            tag: tag.as_deref(),
            process: process.as_deref(),
            dialog: false,
            restored: false,
        })
    }

    /// Typing paused: look at the word before the cursor, once, whether it is finished or not.
    fn live_suggest_fire(&mut self) {
        tracing::info!(
            "live-suggest: sensitive={} active={} ti_enabled={} window={}",
            self.key_glue.sensitive,
            self.key_glue.engine.suggest_active(),
            self.text_input_enabled(),
            self.live_suggest_window(),
        );
        if self.key_glue.sensitive
            || self.key_glue.engine.suggest_active()
            || !self.text_input_enabled()
            || !self.live_suggest_window()
        {
            return;
        }
        let Some((text, cursor, _anchor)) = self.seat.text_input().surrounding_text() else {
            tracing::info!("live-suggest: no surrounding_text");
            return;
        };
        // Something has to be before the cursor. A pause mid-word counts too: the word so far
        // is looked at, so a half-typed word can get a suggestion.
        let has_text = text
            .get(..cursor as usize)
            .is_some_and(|head| head.chars().any(|c| !c.is_whitespace()));
        let same = self
            .key_glue
            .live_last
            .as_ref()
            .is_some_and(|(last, at)| *last == text && *at == cursor);
        if !has_text || same {
            tracing::info!("live-suggest: skipped has_text={has_text} same={same}");
            return;
        }
        self.key_glue.live_last = Some((text, cursor));
        let ctx = self.key_ctx(false);
        let outs = self.key_glue.engine.suggest_start_live(&ctx);
        self.apply_key_outs(outs);
    }

    /// The key goes on: the input method's filter first, then the focused client.
    fn deliver_key(&mut self, keyboard: &KeyboardHandle<JffState>, raw: RawKey) {
        let RawKey {
            code,
            state,
            serial,
            time,
            mods_changed,
        } = raw;
        if self.xx_keyboard_filter_take(keyboard, code, state, serial, time, mods_changed) {
            return;
        }
        self.forward_key_to_focus(keyboard, code, state, serial, time, mods_changed);
    }

    /// Do what the engine answered, in order.
    pub(crate) fn apply_key_outs(&mut self, outs: Vec<Out>) {
        let mut text = TextBatch::default();
        for out in outs {
            match out {
                Out::Pass(serial) => {
                    if let (Some(raw), Some(keyboard)) =
                        (self.key_glue.held.remove(&serial), self.seat.get_keyboard())
                    {
                        self.deliver_key(&keyboard, raw);
                    }
                }
                Out::Drop(serial) => {
                    self.key_glue.held.remove(&serial);
                }
                Out::Emit { code, pressed } => {
                    let state = if pressed {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    };
                    self.keyboard_key(KeyboardSource::MAIN, keycode(code), state, InputTime::now());
                }
                Out::Timer { token, ms } => self.key_engine_timer(token, ms),
                Out::CancelTimer(token) => {
                    if let Some(registration) = self.key_glue.timers.remove(&token) {
                        self.loop_handle.remove(registration);
                    }
                }
                Out::StopRepeat => self.key_repeat_stop(),
                Out::Text(op) => text.add(op),
                Out::Shell(event) => self.queue_key_event(event),
                Out::SuggestQuery(id) => self.spell_query(id),
            }
        }
        self.send_text(text);
    }

    fn key_engine_timer(&mut self, token: u64, ms: u64) {
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(ms)),
            move |_, _, state| {
                state.key_glue.timers.remove(&token);
                let ctx = state.key_ctx(true);
                let outs = state.key_glue.engine.on_timer(token, &ctx);
                state.apply_key_outs(outs);
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(registration) => {
                self.key_glue.timers.insert(token, registration);
            }
            Err(_) => tracing::warn!("key engine timer not started"),
        }
    }

    /// Edit the focused text field: one `done` for the whole batch, which the protocol applies
    /// in its own order (preedit replaced, text deleted, text committed).
    pub(super) fn send_text(&mut self, batch: TextBatch) {
        if batch.is_empty() {
            return;
        }
        let text_input = self.seat.text_input().clone();
        text_input.with_active_text_input(|ti, _surface| {
            match &batch.preedit {
                Some(Some(text)) => {
                    let end = text.len() as i32;
                    ti.preedit_string(Some(text.clone()), end, end);
                }
                Some(None) => ti.preedit_string(None, 0, 0),
                None => {}
            }
            if batch.delete > 0 {
                ti.delete_surrounding_text(batch.delete, 0);
            }
            if let Some(text) = &batch.commit {
                ti.commit_string(Some(text.clone()));
            }
        });
        text_input.done(false);
    }

    /// Show the popup the event is about, and tell the watchers of the `keyboard` group.
    pub(super) fn queue_key_event(&mut self, event: ShellEvent) {
        // Without an input method nobody tells where the text cursor is, and the shell would get
        // `caret: null` and have to guess a position (and a monitor). Give it the same fallback
        // the accent popup uses: the lower middle of the window that has the keyboard.
        let event = match event {
            ShellEvent::Open {
                kind,
                caret: None,
                view,
            } => ShellEvent::Open {
                kind,
                caret: Some(self.popup_fallback_caret()),
                view,
            },
            other => other,
        };
        // Diagnostic: when does a popup open, and why does it close?
        match &event {
            ShellEvent::Open { kind, caret, .. } => {
                tracing::info!("key popup open: {kind:?} caret={caret:?}")
            }
            ShellEvent::Close { kind, reason } => {
                tracing::info!("key popup close: {kind:?} reason={reason:?}")
            }
            ShellEvent::Commit {
                kind,
                text,
                delete_before,
            } => {
                tracing::info!("key popup commit: {kind:?} {text:?} delete_before={delete_before}")
            }
            ShellEvent::Picked { index, inserted } => {
                tracing::info!("list picked: {index:?} inserted={inserted}")
            }
            ShellEvent::Update { .. } => {}
        }
        // An emoji was picked: keep the counts that put the most used on top.
        if matches!(
            &event,
            ShellEvent::Commit {
                kind: crate::primitives::key_types::PopupKind::Emoji,
                ..
            }
        ) {
            crate::feature::emoji_usage::write(&self.key_glue.engine.emoji_usage());
        }
        let fallback =
            matches!(event, ShellEvent::Open { .. }).then(|| self.popup_fallback_caret());
        self.key_popup.apply(&event, fallback);
        self.queue_redraw_all();
        if !self.subscribers.is_empty() {
            self.pending_events.push(Event::KeyPopup(event));
        }
    }

    /// Where the accent popup goes when the text field never told where its cursor is (only an
    /// input method learns that): the lower middle of the window that has the keyboard, or the
    /// pointer when that window is not known.
    fn popup_fallback_caret(&self) -> Caret {
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .and_then(|surface| {
                crate::protocol::text_input::surface_rect(&self.desk, &self.outputs, &surface)
            });
        let (x, y) = match focus {
            Some(rect) => (
                rect.loc.x + rect.size.w / 2,
                rect.loc.y + rect.size.h * 3 / 4,
            ),
            None => {
                let at = self.pointer().current_location();
                (at.x as i32, at.y as i32)
            }
        };
        Caret { x, y, w: 0, h: 0 }
    }

    /// A pointer button while the accent popup is up. A left press on a cell picks it, a press on
    /// the box anywhere else is kept from the windows, a press outside closes the popup and goes
    /// on. True when the popup took the click.
    pub(crate) fn key_popup_button(&mut self, button: u32, state: ButtonState) -> bool {
        if state != ButtonState::Pressed || !self.key_popup.is_open() {
            return false;
        }
        let at = self.pointer().current_location();
        if !self.key_popup.contains(at) {
            self.key_popup_dismiss();
            return false;
        }
        self.swallowed_buttons.insert(button);
        if let Some(index) = (button == BTN_LEFT)
            .then(|| self.key_popup.cell_at(at))
            .flatten()
        {
            self.key_popup_pick(index);
        }
        true
    }

    /// A compositor hotkey fired: tap-hold stops buffering until the keys are up.
    pub(crate) fn key_engine_hotkey(&mut self) {
        if self.key_glue.engine.tap_hold_enabled() {
            let outs = self.key_glue.engine.note_hotkey();
            self.apply_key_outs(outs);
        }
    }

    /// `key-popup-pick N`.
    pub(crate) fn key_popup_pick(&mut self, index: usize) {
        if self.key_glue.pick_list.is_open() {
            self.pick_list_click(index);
            return;
        }
        let outs = self.key_glue.engine.pick(index);
        self.apply_key_outs(outs);
    }

    /// `key-popup-dismiss`.
    pub(crate) fn key_popup_dismiss(&mut self) {
        self.pick_list_close(CloseReason::Dismissed);
        let outs = self.key_glue.engine.dismiss();
        self.apply_key_outs(outs);
    }

    /// Once per loop turn: a focus change, a game taking the keys or a chat closing finishes
    /// whatever was half done, even with no key to notice it, and decides who repeats keys.
    pub(crate) fn key_engine_tick(&mut self) {
        crate::zone!("key_engine_tick");
        self.sync_compositor_input_method();
        self.pick_list_tick();
        if !self.key_glue.engine.is_enabled() {
            return;
        }
        let ctx = self.key_ctx(false);
        let outs = self.key_glue.engine.context_changed(&ctx);
        self.apply_key_outs(outs);
        let repeating = self.key_repeat_wanted();
        if repeating != self.key_glue.repeating {
            self.key_glue.repeating = repeating;
            self.sync_key_repeat();
        }
    }

    /// Makes the compositor act as the input method while a picker is configured, so that
    /// `zwp_text_input_v3` requests are accepted even when no real input method (fcitx5, ibus)
    /// is running. The on-screen keyboard needs them too. Without this the text-input never becomes active, `text_input_enabled` stays
    /// false and `is_gaming_bypass` switches the accent and emoji pickers off for every window.
    /// The popup font is loaded in the same breath, so it is there when the first popup opens.
    /// Cheap and idempotent: the seat ignores a call that does not change anything.
    pub(super) fn sync_compositor_input_method(&mut self) {
        let wanted = self.key_glue.engine.pickers_enabled() || self.key_glue.pick_list.wanted;
        let fields = wanted || self.osk_wanted();
        self.seat.text_input().set_compositor_input_method(fields);
        if wanted {
            self.osd.preload_fonts();
        }
    }

    /// The config changed: finish what is half done, then start over with the new settings.
    pub(crate) fn key_engine_reload(&mut self) {
        self.pick_list_close(CloseReason::Context);
        let list_wanted = self.key_glue.pick_list.wanted;
        let outs = self.key_glue.engine.shutdown();
        self.apply_key_outs(outs);
        for (_, registration) in self.key_glue.timers.drain() {
            self.loop_handle.remove(registration);
        }
        if let Some(timer) = self.key_glue.live_timer.take() {
            self.loop_handle.remove(timer);
        }
        let cfg = self.config.keyboard().engine.clone();
        self.key_glue = KeyGlue::new(cfg);
        self.key_glue.pick_list.wanted = list_wanted;
        self.sync_key_repeat();
    }
}
