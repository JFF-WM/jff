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
//! The global is hidden from sandboxed clients, see `JffState::new`.

use smithay::backend::input::{Event, InputEvent, KeyboardKeyEvent};
use smithay::input::keyboard::KeymapFile;
use smithay::wayland::input_method::InputMethodSeat;
use smithay::wayland::virtual_keyboard::{VirtualKeyboardBackend, VirtualKeyboardHandler};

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
                if grab_client.is_some() && grab_client == device.client() {
                    self.forward_key_bypassing_grab(
                        event.key_code(),
                        event.state(),
                        Event::time(&event),
                    );
                    return;
                }
                self.activate_virtual_keymap(device.keymap());
                self.keyboard_key(
                    device.source(),
                    event.key_code(),
                    event.state(),
                    Event::time(&event),
                );
            }
            // The keyboard is gone, so is its keymap.
            InputEvent::DeviceRemoved { device } => {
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
        match keyboard.set_keymap_from_keymap_file(self, keymap) {
            Ok(()) => self.active_virtual_keymap = Some(id),
            Err(err) => tracing::warn!("virtual keyboard keymap not applied: {err:?}"),
        }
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
        // A new keymap starts with every lock off.
        self.apply_numlock();
    }
}
