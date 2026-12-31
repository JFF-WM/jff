//! `wl_keyboard.modifiers` for the app under the pointer (see `primitives/pointer_mods.rs`).

use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::SERIAL_COUNTER;

use crate::primitives::pointer_mods::Mods;
use crate::state::JffState;

impl JffState {
    /// Before a scroll or a click goes out, and once per loop turn: the app under the pointer
    /// knows what is held.
    pub(crate) fn sync_pointer_mods(&mut self) {
        let (Some(keyboard), Some(pointer)) = (self.seat.get_keyboard(), self.seat.get_pointer())
        else {
            return;
        };
        let held = keyboard.modifier_state().serialized;
        if self.pointer_mods.is_idle() && held.depressed == 0 && held.latched == 0 {
            return;
        }
        let now = Mods {
            depressed: held.depressed,
            latched: held.latched,
            locked: held.locked,
            layout: held.layout_effective,
        };
        let under: Option<Client> = pointer
            .current_focus()
            .filter(|surface| !self.is_frozen(surface))
            .and_then(|surface| surface.client());
        let focus = keyboard
            .current_focus()
            .and_then(|surface| surface.client());
        for (client, mods) in self.pointer_mods.update(under, focus.as_ref(), now) {
            let serial = SERIAL_COUNTER.next_serial();
            for wl_keyboard in keyboard.client_keyboards(&client) {
                wl_keyboard.modifiers(
                    serial.into(),
                    mods.depressed,
                    mods.latched,
                    mods.locked,
                    mods.layout,
                );
            }
        }
    }
}
