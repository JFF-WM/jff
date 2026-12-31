//! `on-screen-keyboard "PROGRAM" …`: a keyboard on the touchscreen, for a tap on a text field.
//!
//! jff only decides when (`primitives/osk.rs`), the keyboard is a program of the user's choice
//! (wvkbd). It is started to show it and ended to hide it, which works for any of them. It opens
//! on the monitor that was touched, like every panel that names none.
//!
//! On the lock screen every tap brings it, see `protocol/session_lock.rs`.
//!
//! Apps tell about their text fields with `zwp_text_input_v3`, and Smithay listens only while
//! there is an input method. jff stands in for one, see `sync_compositor_input_method`.

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use rustix::process::{kill_process, Pid, Signal};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Logical, Point};
use smithay::wayland::text_input::TextInputSeat;

use crate::primitives::osk::{Osk, Step, LINGER};
use crate::state::JffState;

/// How far beside, and above or below, the text cursor (px) a tap is still on its field.
const CARET_REACH: (f64, f64) = (500.0, 20.0);

/// Whose text field was tapped.
#[derive(Clone, PartialEq)]
enum Field {
    App(ClientId),
    /// The search box of the overview.
    Search,
    /// The lock screen, all of it: lockers do not tell about a field.
    Lock,
}

#[derive(Default)]
pub struct OnScreenKeyboard {
    pub when: Osk,
    program: Option<Child>,
    tapped: Option<Field>,
    /// The field that is on is a terminal: all of its window takes the keys.
    pub terminal: bool,
    /// A finger has been on a screen, maybe one without a device (a virtual touchscreen).
    touched: bool,
}

impl JffState {
    /// Whether apps should tell about their text fields for this: there is a touchscreen.
    pub(crate) fn osk_wanted(&self) -> bool {
        self.config.on_screen_keyboard().is_some()
            && (self.osk.touched || !self.touch_sizes.is_empty())
    }

    pub(crate) fn osk_touch_down(&mut self, at: Point<f64, Logical>, alone: bool) {
        self.osk.touched = true;
        // In the overview only its search box is a field: a tap on a window picks it.
        let counts = alone
            && self.screenshot.is_none()
            && (!self.overview_active() || self.overview_search_at(at));
        self.osk.when.down((at.x, at.y), counts);
    }

    /// A key of a real keyboard went to an app.
    pub(crate) fn osk_real_key(&mut self) {
        if self.osk.when.real_key() {
            self.osk_end();
        }
    }

    /// The `toggle-on-screen-keyboard` action. Whether it is shown now.
    pub(crate) fn toggle_osk(&mut self) -> Result<bool, String> {
        if self.config.on_screen_keyboard().is_none() {
            return Err("no on-screen-keyboard in the config".to_owned());
        }
        if self.session_locked() {
            return Err("the session is locked".to_owned());
        }
        if self.osk.when.toggle() {
            self.osk_start();
        } else {
            self.osk_end();
        }
        Ok(self.osk.when.is_shown())
    }

    /// Once per loop turn.
    pub(crate) fn osk_tick(&mut self) {
        if !self.osk.touched && self.osk.program.is_none() {
            return;
        }
        if let Some(program) = self.osk.program.as_mut() {
            if !matches!(program.try_wait(), Ok(None)) {
                self.osk.program = None;
                self.osk.when.gone();
                self.lock_forget_keyboard();
            }
        }
        if self.config.on_screen_keyboard().is_none() {
            self.osk_stop();
            return;
        }
        let now = Instant::now();
        let mut current = None;
        if self.session_locked() {
            current = self.lock_keyboard_surface().map(|_| Field::Lock);
        } else if self.overview_active() {
            current = Some(Field::Search);
        } else {
            self.seat.text_input().with_active_text_input(|_, surface| {
                current = surface.client().map(|client| Field::App(client.id()));
            });
        }
        let on_caret = self.osk.when.tapped(now).is_some_and(|at| match current {
            Some(Field::Search) => self.overview_search_at(at.into()),
            Some(Field::App(_)) => self.osk_on_caret(at),
            Some(Field::Lock) => true,
            None => false,
        });
        let tapped = on_caret || self.osk.when.tap_got_field();
        if tapped && current.is_some() {
            self.osk.tapped = current.clone();
        }
        // Another app that gets the keyboard, with a field that is on, was not asked for.
        let field = current.is_some() && current == self.osk.tapped;
        let touching = !self.fingers.is_empty();
        match self.osk.when.step(field, on_caret, touching, now) {
            Step::Nothing => {}
            Step::Show => self.osk_start(),
            Step::Hide => self.osk_end(),
            Step::Wait => {
                // Only to have a turn of the loop then.
                let timer = Timer::from_duration(LINGER);
                if let Err(err) = self
                    .loop_handle
                    .insert_source(timer, |_, _, _| TimeoutAction::Drop)
                {
                    tracing::warn!("on-screen keyboard: no timer: {}", err.error);
                }
            }
        }
    }

    /// Whether `at` is about where the text cursor of the active field is, or anywhere in a
    /// terminal.
    fn osk_on_caret(&self, at: (f64, f64)) -> bool {
        let text_input = self.seat.text_input();
        let Some(surface) = text_input.focus() else {
            return false;
        };
        let Some(window) =
            crate::protocol::text_input::surface_rect(&self.desk, &self.outputs, &surface)
        else {
            return false;
        };
        if self.osk.terminal {
            return window.to_f64().contains(at);
        }
        let Some(caret) = text_input.cursor_rectangle() else {
            return false;
        };
        let mut caret = caret.to_f64();
        caret.loc += window.loc.to_f64();
        caret.loc -= Point::from(CARET_REACH);
        caret.size += (CARET_REACH.0 * 2.0, CARET_REACH.1 * 2.0).into();
        window.to_f64().contains(at) && caret.contains(at)
    }

    fn osk_start(&mut self) {
        let Some((name, args)) = self
            .config
            .on_screen_keyboard()
            .and_then(|argv| argv.split_first())
        else {
            return;
        };
        let started = Command::new(name)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        match started {
            Ok(program) => self.osk.program = Some(program),
            Err(err) => {
                let name = name.clone();
                self.osk.when.gone();
                tracing::warn!("on-screen keyboard: cannot start {name:?}: {err}");
                self.show_error("On-screen keyboard", &format!("cannot start {name}: {err}"));
            }
        }
    }

    /// End it, and forget the tap that brought it.
    pub(crate) fn osk_stop(&mut self) {
        self.osk.when.gone();
        self.osk_end();
    }

    /// The process that is the keyboard. It is ours until it was waited for, so no other one can
    /// have this id.
    pub(crate) fn osk_pid(&self) -> Option<i32> {
        let program = self.osk.program.as_ref()?;
        i32::try_from(program.id()).ok()
    }

    fn osk_end(&mut self) {
        self.lock_forget_keyboard();
        let Some(mut program) = self.osk.program.take() else {
            return;
        };
        let pid = i32::try_from(program.id()).ok().and_then(Pid::from_raw);
        if let Some(pid) = pid {
            let _ = kill_process(pid, Signal::TERM);
        }
        // Somebody has to wait for it, or it stays a zombie.
        let reaper = std::thread::Builder::new()
            .name("jff-reap".into())
            .spawn(move || {
                let _ = program.wait();
            });
        if let Err(err) = reaper {
            tracing::warn!("on-screen keyboard: cannot start a reaper thread: {err}");
        }
    }
}
