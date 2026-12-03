//! Key repeat made by the compositor, used while an input method holds a keyboard filter, or
//! while the key engine's accent or emoji picker is on (see `key_glue::key_repeat_wanted`).
//!
//! A client repeats a held key on its own, from events the filter never sees. So while a filter is
//! bound every `wl_keyboard` is told `repeat_info` with rate 0 and jff repeats the key itself,
//! each repeat going through the filter like the first press. Without a filter nothing changes:
//! the clients repeat, with the rate and delay of the `keyboard` config.

use std::time::Duration;

use smithay::backend::input::{InputTime, KeyState, Keycode};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::RegistrationToken;
use smithay::utils::SERIAL_COUNTER;

use crate::input::key_glue::KeyInfo;
use crate::state::JffState;

/// The key being repeated and the timer that repeats it.
#[derive(Default)]
pub struct KeyRepeat {
    held: Option<(Keycode, RegistrationToken)>,
    /// What the held key typed: its repeats carry no keysym of their own.
    info: Option<KeyInfo>,
    /// The clients were told to stop repeating on their own.
    clients_silenced: bool,
}

impl JffState {
    /// A key that went to the client was pressed: repeat it after the configured delay.
    pub(crate) fn key_repeat_start(&mut self, key: Keycode, info: KeyInfo) {
        if !self.key_repeat_wanted() {
            return;
        }
        self.key_repeat_stop();
        let keyboard = self.config.keyboard();
        let (rate, delay) = (keyboard.repeat_rate, keyboard.repeat_delay);
        if rate <= 0 {
            return;
        }
        let delay = Duration::from_millis(delay.max(0) as u64);
        let interval = Duration::from_micros(1_000_000 / rate as u64);
        let timer =
            self.loop_handle
                .insert_source(Timer::from_duration(delay), move |_, _, state| {
                    let held = state.key_repeat.held.as_ref().map(|(held, _)| *held);
                    if held == Some(key) && state.key_repeat_fire(key) {
                        return TimeoutAction::ToDuration(interval);
                    }
                    if held == Some(key) {
                        state.key_repeat.held = None;
                    }
                    TimeoutAction::Drop
                });
        match timer {
            Ok(token) => {
                self.key_repeat.held = Some((key, token));
                self.key_repeat.info = Some(info);
            }
            Err(_) => tracing::warn!("key repeat timer not started"),
        }
    }

    /// `key` came up: if it is the one being repeated, that ends.
    pub(crate) fn key_repeat_released(&mut self, key: Keycode) {
        if self
            .key_repeat
            .held
            .as_ref()
            .is_some_and(|(held, _)| *held == key)
        {
            self.key_repeat_stop();
        }
    }

    /// Stop repeating, whatever key it was.
    pub(crate) fn key_repeat_stop(&mut self) {
        if let Some((_, token)) = self.key_repeat.held.take() {
            self.loop_handle.remove(token);
        }
    }

    /// One repeat of `key`, as a press that goes through the filter. False when it must end.
    fn key_repeat_fire(&mut self, key: Keycode) -> bool {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        if !self.key_repeat_wanted() {
            return false;
        }
        let (serial, time) = (SERIAL_COUNTER.next_serial(), InputTime::now());
        let info = self.key_repeat.info.unwrap_or(KeyInfo::OTHER);
        self.route_key(
            &keyboard,
            key,
            KeyState::Pressed,
            serial,
            time,
            false,
            true,
            info,
        );
        true
    }

    /// A keyboard filter was bound or went away: the repeat stops if it has to, and the clients
    /// are told who repeats from now on. That is done from the event loop, not here, because
    /// this can run while a client is being destroyed and no event may be sent to it then.
    pub(crate) fn sync_key_repeat(&mut self) {
        if !self.key_repeat_wanted() {
            self.key_repeat_stop();
        }
        self.loop_handle
            .insert_idle(|state| state.advertise_key_repeat());
    }

    /// Tell the clients to stop repeating while a filter is bound, and to repeat again after.
    fn advertise_key_repeat(&mut self) {
        let silenced = self.key_repeat_wanted();
        if silenced != self.key_repeat.clients_silenced {
            self.key_repeat.clients_silenced = silenced;
            self.advertise_repeat_info();
        }
    }

    /// Send the repeat settings to every client: rate 0 while the compositor repeats.
    pub(crate) fn advertise_repeat_info(&self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let config = self.config.keyboard();
        let rate = if self.key_repeat.clients_silenced {
            0
        } else {
            config.repeat_rate
        };
        keyboard.change_repeat_info(rate, config.repeat_delay);
    }
}
