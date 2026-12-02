//! xx-keyboard-filter-v1: an input method gets the keys meant for the focused text field first
//! and decides, one by one, which ones the app still sees.
//!
//! The input method binds one of its `wl_keyboard`s to its `xx_input_method_v1`. While that
//! input method is active, `keyboard_key` hands the keys to `xx_keyboard_filter_take` instead of
//! the focused client. Each key is sent to the bound keyboard and kept in a queue, `filter`
//! answers the oldest one: consume drops it, passthrough forwards it to the client.
//!
//! Compositor shortcuts never get here, they are handled before. Keys still waiting when the
//! input method deactivates are passed through on the next key (or at once on unbind and when
//! the input method goes away). While a filter is bound the compositor repeats keys itself, see
//! `input/repeat.rs`, so a held key is filtered like the first press. Not done: the `wrong_seat`
//! error (there is one seat).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use smithay::backend::input::{InputTime, KeyState, Keycode};
use smithay::input::keyboard::KeyboardHandle;
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_keyboard::{
    KeyState as WlKeyState, WlKeyboard,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Serial, SERIAL_COUNTER};

use super::xx_input_method::{ImData, Inner, Shared};
use super::xx_keyboard_filter_bindings::server::xx_keyboard_filter_manager_v1::{
    self, XxKeyboardFilterManagerV1,
};
use super::xx_keyboard_filter_bindings::server::xx_keyboard_filter_v1::{
    self, FilterAction, XxKeyboardFilterV1,
};
use crate::state::JffState;

/// Create the global.
pub(super) fn create_global(display: &DisplayHandle) -> GlobalId {
    let version = <XxKeyboardFilterManagerV1 as Resource>::interface().version;
    display.create_global::<JffState, XxKeyboardFilterManagerV1, ()>(version, ())
}

/// A key the filter client has not answered yet.
pub(crate) struct Pending {
    serial: Serial,
    keycode: Keycode,
    state: KeyState,
    time: InputTime,
    mods_changed: bool,
}

/// What an input method bound.
pub(super) struct Filter {
    resource: XxKeyboardFilterV1,
    keyboard: WlKeyboard,
    /// Only used as the target of enter and leave.
    surface: WlSurface,
    /// The keyboard got `enter` and not `leave` yet.
    entered: bool,
    /// The keyboard knows the current modifiers.
    mods_sent: bool,
    queue: VecDeque<Pending>,
}

impl Filter {
    /// The client did not destroy the keyboard or the surface it bound.
    fn alive(&self) -> bool {
        self.keyboard.is_alive() && self.surface.is_alive()
    }

    /// The input method is no longer active. Keys it never answered stay queued, the next key
    /// (or an unbind) passes them through.
    pub(super) fn deactivate(&mut self) {
        if self.entered && self.alive() {
            self.keyboard
                .leave(u32::from(SERIAL_COUNTER.next_serial()), &self.surface);
        }
        self.entered = false;
    }
}

/// Take the filter out of an input method, with the keys it still held. `notify` sends `leave`
/// to the keyboard, it must be false from a `destroyed` callback: the client may be going away
/// and wayland-backend panics on an event sent to it then.
pub(super) fn release(inner: &mut Inner, notify: bool) -> Vec<Pending> {
    let Some(mut filter) = inner.filter.take() else {
        return Vec::new();
    };
    if notify {
        filter.deactivate();
    }
    filter.queue.drain(..).collect()
}

impl JffState {
    /// An input method holds a keyboard filter.
    pub(crate) fn xx_keyboard_filter_bound(&self) -> bool {
        self.text_input
            .xx_input_method
            .current
            .as_ref()
            .is_some_and(|shared| {
                let inner = shared.inner.lock().unwrap();
                inner.available && inner.filter.is_some()
            })
    }

    /// A key from the keyboard. Returns `true` when the filter has it and the caller must not
    /// forward it.
    pub(crate) fn xx_keyboard_filter_take(
        &mut self,
        keyboard: &KeyboardHandle<JffState>,
        keycode: Keycode,
        key_state: KeyState,
        serial: Serial,
        time: InputTime,
        mods_changed: bool,
    ) -> bool {
        let Some(shared) = self.text_input.xx_input_method.current.clone() else {
            return false;
        };

        // Keys left from before the input method was deactivated go first, in order.
        let stale: Vec<Pending> = {
            let mut inner = shared.inner.lock().unwrap();
            let intercepting = inner.available && inner.active;
            match inner.filter.as_mut() {
                None => return false,
                Some(filter) if !intercepting || !filter.entered || !filter.alive() => {
                    filter.queue.drain(..).collect()
                }
                Some(_) => Vec::new(),
            }
        };
        if !stale.is_empty() {
            self.xx_keyboard_filter_forward_all(stale);
        }

        let mut inner = shared.inner.lock().unwrap();
        if !(inner.available && inner.active) {
            return false;
        }
        let Some(filter) = inner.filter.as_mut().filter(|f| f.alive()) else {
            return false;
        };
        if !filter.entered {
            filter.keyboard.enter(
                u32::from(SERIAL_COUNTER.next_serial()),
                &filter.surface,
                Vec::new(),
            );
            filter.entered = true;
            filter.mods_sent = false;
        }
        if mods_changed || !filter.mods_sent {
            let mods = keyboard.modifier_state().serialized;
            filter.keyboard.modifiers(
                u32::from(serial),
                mods.depressed,
                mods.latched,
                mods.locked,
                mods.layout_effective,
            );
            filter.mods_sent = true;
        }
        let wl_state = match key_state {
            KeyState::Pressed => WlKeyState::Pressed,
            KeyState::Released => WlKeyState::Released,
        };
        filter.keyboard.key(
            u32::from(serial),
            (time.micros() / 1000) as u32,
            keycode.raw() - 8,
            wl_state,
        );
        filter.queue.push_back(Pending {
            serial,
            keycode,
            state: key_state,
            time,
            mods_changed,
        });
        true
    }

    /// Give keys back to the focused client, in order.
    pub(crate) fn xx_keyboard_filter_forward_all(&mut self, keys: Vec<Pending>) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        for key in keys {
            self.forward_key_to_focus(
                &keyboard,
                key.keycode,
                key.state,
                key.serial,
                key.time,
                key.mods_changed,
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------------------------

/// User data of an `xx_keyboard_filter_v1`: the input method it is bound to, once it is.
pub struct FilterData(Mutex<Option<Arc<Shared>>>);

impl GlobalDispatch<XxKeyboardFilterManagerV1, ()> for JffState {
    // Same rule as for the input method: sandboxed clients stay out.
    fn can_view(client: Client, _: &()) -> bool {
        !crate::state::is_sandboxed(&client)
    }

    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XxKeyboardFilterManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<XxKeyboardFilterManagerV1, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &XxKeyboardFilterManagerV1,
        request: xx_keyboard_filter_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        let xx_keyboard_filter_manager_v1::Request::BindToInputMethod {
            keyboard,
            input_method,
            surface,
            extensions,
        } = request
        else {
            return;
        };
        // The new id gets an object whatever happens next.
        let filter = data_init.init(extensions, FilterData(Mutex::new(None)));
        let Some(im) = input_method.data::<ImData>() else {
            return;
        };
        let shared = im.shared().clone();
        let mut inner = shared.inner.lock().unwrap();
        // An input method that lost the seat has nothing to filter: the object stays inert.
        if !inner.available {
            return;
        }
        if inner.filter.is_some() {
            resource.post_error(
                xx_keyboard_filter_manager_v1::Error::AlreadyBound,
                "input method already has a keyboard filter",
            );
            return;
        }
        inner.filter = Some(Filter {
            resource: filter.clone(),
            keyboard,
            surface,
            entered: false,
            mods_sent: false,
            queue: VecDeque::new(),
        });
        drop(inner);
        if let Some(data) = filter.data::<FilterData>() {
            *data.0.lock().unwrap() = Some(shared);
        }
        state.sync_key_repeat();
    }
}

/// Unbind: the keyboard leaves and whatever was waiting for an answer goes through. `notify` is
/// false from `destroyed`, see [`release`].
fn unbind(state: &mut JffState, data: &FilterData, resource: &XxKeyboardFilterV1, notify: bool) {
    let Some(shared) = data.0.lock().unwrap().take() else {
        return;
    };
    let pending = {
        let mut inner = shared.inner.lock().unwrap();
        if inner
            .filter
            .as_ref()
            .is_some_and(|f| f.resource == *resource)
        {
            release(&mut inner, notify)
        } else {
            Vec::new()
        }
    };
    state.xx_keyboard_filter_forward_all(pending);
    state.sync_key_repeat();
}

impl Dispatch<XxKeyboardFilterV1, FilterData> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &XxKeyboardFilterV1,
        request: xx_keyboard_filter_v1::Request,
        data: &FilterData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        match request {
            xx_keyboard_filter_v1::Request::Filter { serial, action } => {
                let Some(shared) = data.0.lock().unwrap().clone() else {
                    return;
                };
                // Only the oldest key can be answered, anything else is ignored.
                let key = {
                    let mut inner = shared.inner.lock().unwrap();
                    let Some(filter) = inner.filter.as_mut().filter(|f| f.resource == *resource)
                    else {
                        return;
                    };
                    match filter.queue.front() {
                        Some(front) if u32::from(front.serial) == serial => {
                            filter.queue.pop_front()
                        }
                        _ => None,
                    }
                };
                if let Some(key) = key {
                    if matches!(action, WEnum::Value(FilterAction::Passthrough)) {
                        state.xx_keyboard_filter_forward_all(vec![key]);
                    }
                }
            }
            xx_keyboard_filter_v1::Request::Unbind | xx_keyboard_filter_v1::Request::Destroy => {
                unbind(state, data, resource, true);
            }
        }
    }

    // Also runs when the client goes away without destroying it.
    fn destroyed(
        state: &mut JffState,
        _client: ClientId,
        resource: &XxKeyboardFilterV1,
        data: &FilterData,
    ) {
        unbind(state, data, resource, false);
    }
}
