//! zwp-virtual-keyboard-v1: lets a client (wtype, wayvnc, input method helpers) type for the
//! user. Smithay turns each request into an `InputEvent` and hands it over here, so synthetic
//! keys take the same road as a real keyboard: key bindings, the overview and screenshot key
//! handling, and idle detection (see `keyboard_key` in `input/mod.rs`).
//!
//! A virtual keyboard's keycodes are numbers in its own keymap (wtype builds one for the text
//! it types), so that keymap is put on the seat before its keys are processed. Clients see a
//! new keymap, and the configured one comes back when the virtual keyboard goes away or when a
//! real key is pressed ([`JffState::restore_seat_keymap`]).
//!
//! An input method that grabbed the keyboard sends the keys it does not use through its own
//! virtual keyboard. Those skip the bindings and the xkb state (the grab saw the real key
//! already) and go to the focused client past the grab, see `forward_key_bypassing_grab`.
//!
//! Modifiers can come without a key (`wtype -M ctrl`, wayvnc): they are put on the seat as they
//! are, for the bindings as for the clients.
//!
//! The global is hidden from sandboxed clients, see `JffState::new`.

use smithay::backend::input::{Event, InputEvent, KeyState, KeyboardKeyEvent};
use smithay::input::keyboard::{KeymapFile, Layout, ModifiersState};
use smithay::reexports::wayland_server::Client;
use smithay::wayland::input_method::InputMethodSeat;
use smithay::wayland::virtual_keyboard::{
    VirtualKeyboardBackend, VirtualKeyboardHandler, VirtualKeyboardKeyEvent,
    VirtualKeyboardSpecialEvent,
};

use crate::state::JffState;

impl VirtualKeyboardHandler for JffState {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        self.redraw_all_after_batch();
        match event {
            InputEvent::Keyboard { event } => {
                // Idle tools count this as input, like a real keyboard.
                self.idle_notifier_state.notify_activity(&self.seat);
                let device = Event::device(&event);
                // An input method that grabbed the keyboard (fcitx5) types the keys it does not
                // use through a virtual keyboard of its own. Those go straight to the client:
                // sent through the grab again they would loop, and being held by two sources
                // at once the press never reached the client at all.
                let grab_client = self.seat.input_method().keyboard_grab_client();
                let client = device.client();
                let has_grab = grab_client.is_some() && grab_client == client;
                if has_grab || self.passed_on_release(client.as_ref(), &event) {
                    self.note_passed_on(client, &event);
                    self.forward_key_bypassing_grab(
                        event.key_code(),
                        event.state(),
                        Event::time(&event),
                    );
                    return;
                }
                // A late release of an input method: nothing to read with its keymap.
                if event.state() == KeyState::Pressed || !self.is_input_method(client.as_ref()) {
                    self.activate_virtual_keymap(device.keymap());
                }
                self.keyboard_key(
                    device.source(),
                    event.key_code(),
                    event.state(),
                    Event::time(&event),
                );
            }
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
                device,
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            }) => {
                // An input method repeats what its grab was told, the seat has that already. It
                // also clears its own when it lets go, and would turn Caps Lock off.
                if self.is_input_method(device.client().as_ref()) {
                    return;
                }
                let held = mods_depressed | mods_latched != 0;
                self.activate_virtual_keymap(device.keymap());
                self.set_seat_modifiers(mods_depressed, mods_latched, mods_locked, group);
                self.virtual_modifiers = held.then_some(device);
            }
            // The keyboard is gone, so are its keymap and the modifiers it held.
            InputEvent::DeviceRemoved { device } => {
                if self.virtual_modifiers.as_ref() == Some(&device) {
                    self.virtual_modifiers = None;
                    if let Some(keyboard) = self.seat.get_keyboard() {
                        let now = keyboard.modifier_state().serialized;
                        self.set_seat_modifiers(0, 0, now.locked, now.layout_effective);
                    }
                }
                self.restore_seat_keymap();
                self.process_input_event::<VirtualKeyboardBackend>(InputEvent::DeviceRemoved {
                    device,
                });
            }
            other => self.process_input_event(other),
        }
    }
}

impl JffState {
    pub(crate) fn note_input_method_grab(&mut self) {
        if let Some(client) = self.seat.input_method().keyboard_grab_client() {
            self.grabbing_input_method = Some(client);
        }
    }

    /// Whether `client` is an input method that has, or had, the keyboard grabbed.
    fn is_input_method(&mut self, client: Option<&Client>) -> bool {
        self.note_input_method_grab();
        client.is_some() && self.grabbing_input_method.as_ref() == client
    }

    /// A quick tap that leaves the text field ends the grab before the input method passes the
    /// release on. The app has to get it, or it repeats the key forever.
    fn passed_on_release(&self, client: Option<&Client>, event: &VirtualKeyboardKeyEvent) -> bool {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        event.state() == KeyState::Released
            && self
                .passed_on_keys
                .get(&event.key_code())
                .is_some_and(|(by, to)| Some(by) == client && Some(to) == focus.as_ref())
    }

    fn note_passed_on(&mut self, client: Option<Client>, event: &VirtualKeyboardKeyEvent) {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        match (event.state(), client, focus) {
            (KeyState::Pressed, Some(client), Some(focus)) => {
                self.passed_on_keys
                    .insert(event.key_code(), (client, focus));
            }
            _ => {
                self.passed_on_keys.remove(&event.key_code());
            }
        }
    }

    /// Masks and layout as the keymap on the seat counts them. The focused client is told.
    fn set_seat_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.with_xkb_state(self, |mut context| {
                context.set_modifier_mask(depressed, latched, locked, group)
            });
        }
    }

    /// Make the seat read keycodes with `keymap`, a virtual keyboard's own. `None` is a keyboard
    /// that uses the seat's keymap, so the configured one is put back.
    fn activate_virtual_keymap(&mut self, keymap: Option<KeymapFile>) {
        let Some(keymap) = keymap else {
            self.restore_seat_keymap();
            return;
        };
        if self.active_virtual_keymap == Some(keymap.id()) {
            return;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let id = keymap.id();
        if self.active_virtual_keymap.is_none() {
            self.locks_before_virtual = Some(keyboard.modifier_state());
        }
        match keyboard.set_keymap_from_keymap_file(self, keymap) {
            Ok(()) => self.active_virtual_keymap = Some(id),
            Err(err) => tracing::warn!("virtual keyboard keymap not applied: {err:?}"),
        }
    }

    /// Caps Lock, Num Lock and the layout as they were in `before`.
    fn restore_locks(&mut self, before: ModifiersState) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let mut mods = keyboard.modifier_state();
        if (mods.caps_lock, mods.num_lock) != (before.caps_lock, before.num_lock) {
            mods.caps_lock = before.caps_lock;
            mods.num_lock = before.num_lock;
            let _ = keyboard.set_modifier_state(mods);
            keyboard.advertise_modifier_state(self);
            self.update_leds(keyboard.led_state());
        }
        // After the locks: `set_modifier_state` goes back to the first layout.
        keyboard.with_xkb_state(self, |mut context| {
            context.set_layout(Layout(before.serialized.layout_effective))
        });
    }

    /// Put the `keyboard` settings of the config back on the seat after a virtual keyboard had
    /// its own keymap there. Does nothing when none did.
    pub(crate) fn restore_seat_keymap(&mut self) {
        if self.active_virtual_keymap.take().is_none() {
            return;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let config = self.config.keyboard().clone();
        if let Err(err) = keyboard.set_xkb_config(self, config.xkb_config()) {
            tracing::warn!("keyboard layout not restored: {err:?}");
        }
        // A new keymap starts with every lock off, and only with what real keys hold.
        self.virtual_modifiers = None;
        match self.locks_before_virtual.take() {
            Some(before) => self.restore_locks(before),
            None => self.apply_numlock(),
        }
    }
}
