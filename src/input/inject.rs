//! Keys and the wheel from the IPC: `jff msg type-key KEY`, `jff msg hold-key KEY MS` and
//! `jff msg scroll up|down|left|right [N]`. `jff msg type-key-only KEY [N]` types a key without the
//! modifiers the user is holding. `jff msg click-hold left|right|middle [MS]` holds a
//! mouse button down the way `hold-key` holds a key, and `jff msg click-release` lets go of it.
//! `jff msg hold-key KEY` without a time holds the key until `jff msg release-key`, or until a key
//! is pressed on the real keyboard. `jff msg click-hold BUTTON` without a time holds the button
//! until `jff msg click-release`, or until a button is pressed on the real mouse.
//!
//! The keys go through [`JffState::keyboard_key`], the path of a key the key engine makes up
//! (tap-hold). So bindings, the overview, the pickers and the focused client all see them as
//! they see a physical key, and `hold-key` releases the key by itself after the time given.
//!
//! `KEY` is a keysym name or one character (`a`, `A`, `5`, `Return`, `F5`, `comma`, `@`), or an
//! evdev key name (`esc`, `enter`, `super`). Modifiers come before it, joined with `+`
//! (`ctrl+c`, `ctrl+shift+t`). The key is looked up in the keymap in use, on the layout in use,
//! on the first two levels: a character that needs Shift gets Shift pressed with it.

use std::time::Duration;

use smithay::backend::input::{Axis, AxisSource, ButtonState, InputTime, KeyState, Keycode};
use smithay::input::keyboard::{xkb, KeyboardSource, ModifiersState};
use smithay::input::pointer::AxisFrame;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::ipc::ScrollDirection;
use crate::primitives::tap_hold::key_code;
use crate::state::JffState;

/// The longest time `hold-key` holds a key for, in milliseconds.
pub const MAX_HOLD_MS: u64 = 60_000;

/// The evdev code of the left Shift key.
const SHIFT: u32 = 42;
/// The evdev code of the right Shift key.
const RSHIFT: u32 = 54;
/// The highest evdev code looked at when a key is searched in the keymap (xkb keycodes stop
/// at 255, and an xkb keycode is the evdev code plus 8).
const LAST_EVDEV: u32 = 247;

/// The evdev code of a modifier name, `None` for any other word.
fn modifier_code(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let name = match lower.as_str() {
        "control" => "ctrl",
        "logo" | "win" => "super",
        other => other,
    };
    let is_modifier = matches!(
        name,
        "ctrl"
            | "lctrl"
            | "rctrl"
            | "shift"
            | "lshift"
            | "rshift"
            | "alt"
            | "lalt"
            | "ralt"
            | "super"
            | "lsuper"
            | "rsuper"
            | "meta"
    );
    if is_modifier {
        key_code(name)
    } else {
        None
    }
}

/// Split `ctrl+shift+t` into its modifiers (`ctrl+shift`) and its key (`t`). A key that is a
/// plus sign itself (`+`, `ctrl++`) is told apart from the separators.
fn split_spec(spec: &str) -> (&str, &str) {
    if spec == "+" {
        return ("", "+");
    }
    if let Some(head) = spec.strip_suffix("++") {
        return (head, "+");
    }
    spec.rsplit_once('+').unwrap_or(("", spec))
}

impl JffState {
    /// Press `spec` (see the module's text) and let go of it at once, or after `hold_ms`
    /// milliseconds. The error is what the IPC answers when there is no such key.
    pub(crate) fn inject_key(&mut self, spec: &str, hold_ms: Option<u64>) -> Result<(), String> {
        // A virtual keyboard may have put its own keymap on the seat: the keys are looked up
        // in, and typed on, the configured one.
        self.restore_seat_keymap();
        let codes = self.keys_for_spec(spec)?;
        // A key an earlier `hold-key` keeps down is not pressed again, nor let go of here:
        // `hold-key ctrl` and then `type-key c` types Ctrl+C.
        let codes: Vec<u32> = codes
            .into_iter()
            .filter(|code| !self.held_keys.iter().any(|(_, held)| held.contains(code)))
            .collect();
        for &code in &codes {
            self.inject_key_event(code, true);
        }
        let Some(ms) = hold_ms else {
            self.inject_key_release(&codes);
            return Ok(());
        };
        let release = codes.clone();
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(ms)),
            move |_, _, state| {
                state.inject_key_release(&release);
                TimeoutAction::Drop
            },
        );
        if timer.is_err() {
            // Nothing would ever let go of the keys.
            self.inject_key_release(&codes);
            return Err("could not start the timer that releases the key".to_string());
        }
        Ok(())
    }

    /// Type `spec` `times` times with its own modifiers only: those the user holds are left out, and count
    /// again right after. For a program that answers a shortcut (Ctrl+Alt+V) with keys of its
    /// own (Ctrl+V) while the shortcut is still held. The error is what the IPC answers when
    /// there is no such key or it is down already, a press would not arrive then.
    pub(crate) fn inject_key_only(&mut self, spec: &str, times: u32) -> Result<(), String> {
        self.restore_seat_keymap();
        let codes = self.keys_for_spec(spec)?;
        let (Some(keyboard), Some((&key, mods))) = (self.seat.get_keyboard(), codes.split_last())
        else {
            return Err("there is no keyboard".to_string());
        };
        if keyboard.pressed_keys().contains(&Keycode::from(key + 8)) {
            return Err(format!("the key of {spec:?} is held down"));
        }
        let wants = |names: [&str; 2]| {
            names
                .iter()
                .any(|name| key_code(name).is_some_and(|code| mods.contains(&code)))
        };
        let held = keyboard.modifier_state();
        let only = ModifiersState {
            ctrl: wants(["ctrl", "rctrl"]),
            alt: wants(["alt", "ralt"]),
            shift: wants(["shift", "rshift"]),
            logo: wants(["super", "rsuper"]),
            iso_level3_shift: false,
            iso_level5_shift: false,
            ..held
        };
        keyboard.set_modifier_state(only);
        keyboard.advertise_modifier_state(self);
        for _ in 0..times {
            self.inject_key_event(key, true);
            self.inject_key_event(key, false);
        }
        keyboard.set_modifier_state(held);
        keyboard.advertise_modifier_state(self);
        Ok(())
    }

    /// Turn the wheel `clicks` notches in `direction`, where the pointer is. Each notch is one
    /// 120 step of a wheel (15 px of the continuous value), sent as a physical wheel sends it, so
    /// the zoom, the overview and a tab strip see it before the window under the pointer does.
    pub(crate) fn inject_scroll(&mut self, direction: ScrollDirection, clicks: u32) {
        // Idle tools (ext-idle-notify) measure time since the last input, this is one.
        self.idle_notifier_state.notify_activity(&self.seat);
        self.cursor_pointer_activity();
        self.hotkey_input_seen(None);
        // A wheel notch down or to the right is a positive value.
        let (axis, sign) = match direction {
            ScrollDirection::Up => (Axis::Vertical, -1.0),
            ScrollDirection::Down => (Axis::Vertical, 1.0),
            ScrollDirection::Left => (Axis::Horizontal, -1.0),
            ScrollDirection::Right => (Axis::Horizontal, 1.0),
        };
        let source = AxisSource::Wheel;
        let (amount, v120) = (sign * 15.0, sign * 120.0);
        for _ in 0..clicks {
            // jff's own uses of the vertical wheel, as for a physical one.
            if axis == Axis::Vertical
                && (self.zoom_scroll(source, amount, Some(v120), false)
                    || self.overview_scroll(source, amount, Some(v120), false)
                    || self.tab_scroll(source, amount, Some(v120), false))
            {
                continue;
            }
            let pointer = self.pointer();
            // Not to a frozen app: what it is sent waits until it thaws and crashes it then.
            if pointer.current_focus().is_some_and(|s| self.is_frozen(&s)) {
                return;
            }
            let frame = AxisFrame::new(InputTime::now())
                .source(source)
                .value(axis, amount)
                .v120(axis, v120 as i32);
            self.stamp_pointer();
            pointer.axis(self, frame);
            pointer.frame(self);
            self.pc_axis(frame);
        }
    }

    /// Press `spec` and keep it down until `inject_key_release_held`, which `release-key` calls
    /// and a key pressed on the real keyboard calls too. A key another hold keeps down already
    /// (a modifier two holds share) is pressed once. The error is what the IPC answers when there
    /// is no such key or `spec` is held already.
    pub(crate) fn inject_key_hold(&mut self, spec: &str) -> Result<(), String> {
        self.restore_seat_keymap();
        let codes = self.keys_for_spec(spec)?;
        if self.held_keys.iter().any(|(held, _)| held == spec) {
            return Err(format!("{spec:?} is already held down"));
        }
        for &code in &codes {
            if !self
                .held_keys
                .iter()
                .any(|(_, other)| other.contains(&code))
            {
                self.inject_key_event(code, true);
            }
        }
        self.held_keys.push((spec.to_string(), codes));
        Ok(())
    }

    /// Let go of the keys `inject_key_hold` holds for `spec`, all of them without it, the last
    /// pressed first. A key another hold still has down stays down. What was let go of, in the
    /// order it was pressed, nothing for a `spec` that is not held.
    pub(crate) fn inject_key_release_held(&mut self, spec: Option<&str>) -> Vec<String> {
        let mut released = Vec::new();
        let mut index = self.held_keys.len();
        while index > 0 {
            index -= 1;
            if spec.is_some_and(|spec| self.held_keys[index].0 != spec) {
                continue;
            }
            let (name, codes) = self.held_keys.remove(index);
            for &code in codes.iter().rev() {
                if !self
                    .held_keys
                    .iter()
                    .any(|(_, other)| other.contains(&code))
                {
                    self.inject_key_event(code, false);
                }
            }
            released.push(name);
        }
        released.reverse();
        released
    }

    /// Let go of `codes`, the last pressed first.
    fn inject_key_release(&mut self, codes: &[u32]) {
        for &code in codes.iter().rev() {
            self.inject_key_event(code, false);
        }
    }

    /// Press the mouse button `button` (an evdev code) where the pointer is. With `ms` it lets
    /// go after that many milliseconds, as a real button goes down and up, without, it stays down
    /// until [`JffState::inject_click_release`]. The pointer can move in between (`move-cursor`),
    /// which makes it a drag. The error is what the IPC answers when the button is already held by
    /// an earlier call or the timer could not be started.
    pub(crate) fn inject_click_hold(&mut self, button: u32, ms: Option<u64>) -> Result<(), String> {
        if self.held_buttons.contains_key(&button) {
            return Err("that button is already held down by click-hold".to_string());
        }
        self.idle_notifier_state.notify_activity(&self.seat);
        self.pointer_button(button, ButtonState::Pressed, InputTime::now());
        let Some(ms) = ms else {
            self.held_buttons.insert(button, None);
            return Ok(());
        };
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(ms)),
            move |_, _, state| {
                // The timer drops itself, `click-release` is what removes it earlier.
                if state.held_buttons.remove(&button).is_some() {
                    state.idle_notifier_state.notify_activity(&state.seat);
                    state.pointer_button(button, ButtonState::Released, InputTime::now());
                }
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(token) => {
                self.held_buttons.insert(button, Some(token));
                Ok(())
            }
            Err(_) => {
                // Nothing would ever let go of the button.
                self.pointer_button(button, ButtonState::Released, InputTime::now());
                Err("could not start the timer that releases the button".to_string())
            }
        }
    }

    /// Let go of the button `button` (an evdev code) `click-hold` holds, every one held without
    /// it, and stop the timer that would have done it later. The evdev codes let go of, the
    /// lowest first, none for a button that is not held.
    pub(crate) fn inject_click_release(&mut self, button: Option<u32>) -> Vec<u32> {
        let mut codes: Vec<u32> = match button {
            Some(code) => self
                .held_buttons
                .contains_key(&code)
                .then_some(code)
                .into_iter()
                .collect(),
            None => self.held_buttons.keys().copied().collect(),
        };
        codes.sort_unstable();
        for &code in &codes {
            if let Some(Some(token)) = self.held_buttons.remove(&code) {
                self.loop_handle.remove(token);
            }
            self.idle_notifier_state.notify_activity(&self.seat);
            self.pointer_button(code, ButtonState::Released, InputTime::now());
        }
        codes
    }

    /// One key event by evdev code, as if the keyboard had sent it.
    fn inject_key_event(&mut self, evdev: u32, pressed: bool) {
        // Idle tools (ext-idle-notify) measure time since the last input, this is one.
        self.idle_notifier_state.notify_activity(&self.seat);
        let state = if pressed {
            self.cursor.key_pressed();
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        self.keyboard_key(
            KeyboardSource::MAIN,
            Keycode::from(evdev + 8),
            state,
            InputTime::now(),
        );
    }

    /// The evdev codes to press for `spec`, in the order to press them: the modifiers, Shift
    /// when the character needs it, then the key.
    pub(super) fn keys_for_spec(&mut self, spec: &str) -> Result<Vec<u32>, String> {
        let (mods, key) = split_spec(spec);
        if key.is_empty() {
            return Err(format!("{spec:?} has no key after the +"));
        }
        let mut codes = Vec::new();
        if !mods.is_empty() {
            for word in mods.split('+') {
                let code = modifier_code(word).ok_or_else(|| {
                    format!("{word:?} is not a modifier, use ctrl, shift, alt or super")
                })?;
                if !codes.contains(&code) {
                    codes.push(code);
                }
            }
        }
        let (code, shifted) = self.key_for_name(key)?;
        if shifted && !codes.contains(&SHIFT) && !codes.contains(&RSHIFT) {
            codes.push(SHIFT);
        }
        codes.push(code);
        Ok(codes)
    }

    /// The evdev code of the key that types `name`, and whether it takes Shift.
    fn key_for_name(&mut self, name: &str) -> Result<(u32, bool), String> {
        let mut chars = name.chars();
        let sym = match (chars.next(), chars.next()) {
            (Some(one), None) => xkb::utf32_to_keysym(u32::from(one)),
            _ => {
                let exact = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
                if exact.raw() == 0 {
                    xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE)
                } else {
                    exact
                }
            }
        };
        if sym.raw() != 0 {
            if let Some(keymap) = self.config.keyboard().keymap() {
                let active = self
                    .keyboard_info()
                    .active
                    .map_or(0, |index| index.saturating_sub(1)) as u32;
                // Without Shift first: `a` is the key that types it, not Shift and another.
                for level in 0..2u32 {
                    for evdev in 1..=LAST_EVDEV {
                        let key = xkb::Keycode::new(evdev + 8);
                        let layouts = keymap.num_layouts_for_key(key);
                        if layouts == 0 {
                            continue;
                        }
                        let layout = if active < layouts { active } else { 0 };
                        let types_it = keymap
                            .key_get_syms_by_level(key, layout, level)
                            .iter()
                            .any(|found| found.raw() == sym.raw());
                        if types_it {
                            return Ok((evdev, level == 1));
                        }
                    }
                }
            }
        }
        // Not on the layout: a key by its evdev name (`esc`, `enter`, `super`).
        key_code(name).map(|code| (code, false)).ok_or_else(|| {
            format!("{name:?} is not a key on the keyboard, use a name like a, Return, F5 or comma")
        })
    }
}
