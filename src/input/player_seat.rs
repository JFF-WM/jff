//! Seats for players: a pointer and a keyboard focus of their own for the windows of one game,
//! so somebody can play (from a phone, on a virtual monitor) while the PC is in use.
//!
//! A program started with `JFF_SEAT=NAME` in its environment (`jff msg run-on-seat NAME`) is
//! shown that seat only and does not hear the PC's mouse and keyboard, everybody else never
//! sees the seat. This is decided when it connects. The X11 programs of a seat have an X server
//! of their own (`feature/xwayland.rs`), those on the shared one are a single client.
//!
//! Such a game can be played at the PC too: while the PC's pointer is on it, or it has the PC's
//! keyboard, that input is handed on to its seat (`pc_moved`, `pc_key` and the others).

use smithay::backend::input::{
    Axis, AxisSource, ButtonState, InputTime, KeyState, Keycode, TouchSlot,
};
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle, RelativeMotionEvent,
};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotionEvent, UpEvent};
use smithay::input::{Seat, SeatState};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{IsAlive, Logical, Point, SERIAL_COUNTER};
use smithay::wayland::pointer_constraints::{with_pointer_constraint, PointerConstraint};

use crate::feature::outputs::output_rect;
use crate::input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::ipc::WindowId;
use crate::primitives::json::json_str;
use crate::primitives::layout::{self, Rect};
use crate::render::cursor::Told;
use crate::state::{ClientState, JffState};

/// The variable that puts a program on a seat.
pub const SEAT_VAR: &str = "JFF_SEAT";
/// `player1` to `player8`. They are there from the start: wayland-backend announces a global that
/// is made later to every client, also those it is hidden from, and one that binds it is
/// disconnected.
const SEATS: usize = 8;
/// The highest evdev code a key has.
const LAST_KEY: u32 = 0x2ff;

pub struct PlayerSeat {
    name: String,
    seat: Seat<JffState>,
    /// The window that has its keyboard: the topmost of its programs.
    focus: Option<WlSurface>,
    /// The cursor its game wants, and the one `cursor-image` told of last.
    cursor: CursorImageStatus,
    told: Told,
    /// The fingers on the game. One is a mouse when the game takes no touches.
    fingers: Vec<Finger>,
    /// The game got a touch event that no `wl_touch.frame` followed yet.
    touch_sent: bool,
}

#[derive(Clone, Copy)]
struct Finger {
    slot: TouchSlot,
    at: Point<f64, Logical>,
    mouse: bool,
}

/// The seats, with no pointer and keyboard until somebody uses them.
pub fn player_seats(state: &mut SeatState<JffState>, display: &DisplayHandle) -> Vec<PlayerSeat> {
    let player = |number: usize| {
        let name = format!("player{number}");
        let only = name.clone();
        let seat = state.new_wl_seat_with_filter(display, name.clone(), move |client| {
            sees_seat(client, Some(&only))
        });
        PlayerSeat {
            name,
            seat,
            focus: None,
            cursor: CursorImageStatus::default_named(),
            told: Told::default(),
            fingers: Vec::new(),
            touch_sent: false,
        }
    };
    (1..=SEATS).map(player).collect()
}

/// What `seat NAME …` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeatOp {
    /// Only tell where it is.
    Get,
    Move(i32, i32),
    MoveRel(i32, i32),
    Button(u32, ButtonState),
    Click(u32),
    Scroll(Axis, i32),
    Key(String, KeyState),
    TypeKey(String),
    CursorImage(Option<u64>),
    /// The `DISPLAY` for its X11 programs, its X server is started for the first.
    X11,
}

const USAGE: &str = "usage: seat NAME [move X Y | move-rel DX DY | click|press|release left|right|middle | scroll up|down|left|right [N] | type-key|hold-key|release-key KEY | cursor-image [NUMBER] | x11]";

/// Whether there is a seat `name`.
pub fn check_name(name: &str) -> Result<(), String> {
    name.strip_prefix("player")
        .and_then(|number| number.parse::<usize>().ok())
        .filter(|n| (1..=SEATS).contains(n) && *name == format!("player{n}"))
        .map(|_| ())
        .ok_or_else(|| format!("there is no seat {name:?}, use player1 to player{SEATS}"))
}

/// The N of `code:N`: a key or button by its evdev code, whatever the layout has on it.
fn code_word(word: &str, allowed: std::ops::RangeInclusive<u32>) -> Option<Result<u32, String>> {
    let number = word.strip_prefix("code:")?;
    let code = number.parse().ok().filter(|code| allowed.contains(code));
    Some(code.ok_or_else(|| format!("{number:?} is not a code from {allowed:?}")))
}

/// Parse the words after `seat`.
pub fn parse(words: &[&str]) -> Result<(String, SeatOp), String> {
    let (name, op) = words.split_first().ok_or_else(|| USAGE.to_string())?;
    check_name(name)?;
    let number = |word: &str| {
        word.parse::<i32>()
            .map_err(|_| format!("{word:?} is not a whole number of pixels"))
    };
    let button = |word: &str| match word {
        "left" => Ok(BTN_LEFT),
        "right" => Ok(BTN_RIGHT),
        "middle" => Ok(BTN_MIDDLE),
        // The eight mouse buttons.
        _ => code_word(word, 0x110..=0x117).unwrap_or_else(|| Err(USAGE.to_string())),
    };
    let op = match op {
        [] => SeatOp::Get,
        ["move", x, y] => SeatOp::Move(number(x)?, number(y)?),
        ["move-rel", x, y] => SeatOp::MoveRel(number(x)?, number(y)?),
        ["click", which] => SeatOp::Click(button(which)?),
        ["press", which] => SeatOp::Button(button(which)?, ButtonState::Pressed),
        ["release", which] => SeatOp::Button(button(which)?, ButtonState::Released),
        ["scroll", direction, rest @ ..] => {
            let clicks = match rest {
                [] => 1,
                [n] => n
                    .parse::<i32>()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| format!("{n:?} is not a number from 1 to 100"))?,
                _ => return Err(USAGE.to_string()),
            };
            match *direction {
                "up" => SeatOp::Scroll(Axis::Vertical, -clicks),
                "down" => SeatOp::Scroll(Axis::Vertical, clicks),
                "left" => SeatOp::Scroll(Axis::Horizontal, -clicks),
                "right" => SeatOp::Scroll(Axis::Horizontal, clicks),
                _ => return Err(USAGE.to_string()),
            }
        }
        ["x11"] => SeatOp::X11,
        ["cursor-image"] => SeatOp::CursorImage(None),
        ["cursor-image", number] => {
            let number = number
                .parse()
                .map_err(|_| format!("{number:?} is not a number of `cursor-image`"))?;
            SeatOp::CursorImage(Some(number))
        }
        ["type-key", key] => SeatOp::TypeKey((*key).to_string()),
        ["hold-key", key] => SeatOp::Key((*key).to_string(), KeyState::Pressed),
        ["release-key", key] => SeatOp::Key((*key).to_string(), KeyState::Released),
        _ => return Err(USAGE.to_string()),
    };
    Ok(((*name).to_string(), op))
}

/// Whether `client` is shown the seat `name`, `None` for the PC's own.
pub(crate) fn sees_seat(client: &Client, name: Option<&str>) -> bool {
    client
        .get_data::<ClientState>()
        .and_then(|state| state.seat.as_deref())
        == name
}

/// `JFF_SEAT` in an environment as `/proc` has it.
fn asked_seat(environ: &[u8]) -> Option<String> {
    let name = environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(SEAT_VAR.as_bytes())?.strip_prefix(b"="))?;
    Some(String::from_utf8_lossy(name).into_owned())
}

impl JffState {
    /// The seat the client connecting on `stream` is on, `None` for the PC's own.
    pub(crate) fn seat_for(&self, stream: &std::os::unix::net::UnixStream) -> Option<String> {
        self.seat_of_process(crate::state::peer_pid(stream)?)
    }

    /// The seat of the process `pid`: `JFF_SEAT` in its environment, or that of an `open-on`.
    fn seat_of_process(&self, pid: u32) -> Option<String> {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let name =
            asked_seat(&environ).or_else(|| self.open_on.seat(&environ).map(str::to_owned))?;
        if let Err(err) = check_name(&name) {
            tracing::warn!("pid {pid}: {SEAT_VAR}: {err}");
            return None;
        }
        tracing::info!("pid {pid} is on the seat {name}");
        Some(name)
    }

    /// `seat auto PID`: which seat a program is to be started on.
    pub(crate) fn seat_auto(&self, pid: u32) -> String {
        let seat = self.seat_of_process(pid);
        let seat = seat.map_or("null".to_string(), |name| json_str(&name));
        format!("{{\"ok\":true,\"seat\":{seat}}}\n")
    }

    /// Give the seat `name` its pointer and keyboard, for the first program on it.
    pub(crate) fn ready_player_seat(&mut self, name: &str) -> Result<usize, String> {
        check_name(name)?;
        let i = self
            .player_seats
            .iter()
            .position(|player| player.name == name)
            .ok_or_else(|| format!("there is no seat {name:?}"))?;
        let seat = &mut self.player_seats[i].seat;
        if seat.get_pointer().is_none() {
            let kb = self.config.keyboard();
            if seat
                .add_keyboard(kb.xkb_config(), kb.repeat_delay, kb.repeat_rate)
                .is_err()
            {
                seat.add_keyboard(Default::default(), kb.repeat_delay, kb.repeat_rate)
                    .map_err(|err| format!("no keyboard for the seat: {err}"))?;
            }
            seat.add_pointer();
            seat.add_touch();
        }
        Ok(i)
    }

    /// Whether a player's seat was ever used, everything here is skipped until then.
    fn has_players(&self) -> bool {
        self.player_seats
            .iter()
            .any(|player| player.seat.get_pointer().is_some())
    }

    /// The name of the seat of a player `surface` is on.
    pub(crate) fn seat_of_surface(&self, surface: &WlSurface) -> Option<String> {
        if !self.has_players() {
            return None;
        }
        let i = self.player_of_surface(surface)?;
        Some(self.player_seats[i].name.clone())
    }

    /// Whether `surface` belongs to a program on a player's seat.
    pub(crate) fn on_player_seat(&self, surface: &WlSurface) -> bool {
        self.has_players()
            && surface
                .client()
                .is_some_and(|client| !sees_seat(&client, None))
    }

    pub(crate) fn is_player_window(&self, window: &smithay::desktop::Window) -> bool {
        self.has_players()
            && window
                .toplevel()
                .is_some_and(|toplevel| self.on_player_seat(toplevel.wl_surface()))
    }

    /// The topmost window on the seat `name`, and the monitor it is on.
    fn player_window(&self, name: &str) -> Option<(WlSurface, Rect)> {
        let entry = self.desk.all_top_down().find(|entry| {
            entry.hidden.is_none()
                && entry
                    .window
                    .toplevel()
                    .and_then(|toplevel| toplevel.wl_surface().client())
                    .is_some_and(|client| sees_seat(&client, Some(name)))
        })?;
        let area = self
            .outputs
            .iter()
            .find(|output| output.name() == entry.output)
            .map(output_rect)?;
        Some((entry.window.toplevel()?.wl_surface().clone(), area))
    }

    /// Give every player's keyboard and pointer to the topmost window of their game. Runs with
    /// the focus of the PC, on every pass.
    pub(crate) fn update_player_seats(&mut self) {
        if !self.has_players() {
            return;
        }
        for i in 0..self.player_seats.len() {
            let window = (!self.session_locked())
                .then(|| self.player_window(&self.player_seats[i].name))
                .flatten();
            let focus = window.as_ref().map(|(surface, _)| surface.clone());
            let seat = self.player_seats[i].seat.clone();
            let changed = self.player_seats[i].focus != focus;
            if changed {
                self.player_seats[i].focus.clone_from(&focus);
                if let Some(keyboard) = seat.get_keyboard() {
                    keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
                }
            }
            let Some(pointer) = seat.get_pointer() else {
                continue;
            };
            let at = pointer.current_location();
            match window {
                // The pointer comes along to the monitor of the game.
                Some((_, area))
                    if !layout::contains(area, (at.x, at.y))
                        && self.pc_pointer_player() != Some(i) =>
                {
                    let to = layout::center((area.0, area.1), (area.2, area.3));
                    self.player_motion(&pointer, i, to.into());
                }
                Some(_) | None if changed => self.player_motion(&pointer, i, at),
                _ => {}
            }
        }
    }

    /// What of the player's own game is at `at`.
    fn player_under(
        &self,
        i: usize,
        at: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.session_locked() {
            return None;
        }
        self.pointer_focus_under(at).filter(|(surface, _)| {
            surface
                .client()
                .is_some_and(|client| sees_seat(&client, Some(&self.player_seats[i].name)))
        })
    }

    fn player_motion(
        &mut self,
        pointer: &PointerHandle<JffState>,
        i: usize,
        at: Point<f64, Logical>,
    ) {
        let under = self.player_under(i, at);
        pointer.motion(
            self,
            under.clone(),
            &MotionEvent {
                location: at,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);
        // The game may have asked for a lock before the pointer was on it.
        if let Some((surface, origin)) = under {
            with_pointer_constraint(&surface, pointer, |constraint| {
                if let Some(constraint) = constraint.filter(|c| !c.is_active()) {
                    let local = (at - origin).to_i32_round();
                    if constraint.region().is_none_or(|r| r.contains(local)) {
                        constraint.activate();
                    }
                }
            });
        }
    }

    /// Raw motion of the player's mouse: what a game that locks the pointer turns the view with.
    fn player_motion_rel(&mut self, i: usize, area: Rect, delta: Point<f64, Logical>) {
        let Some(pointer) = self.player_seats[i].seat.get_pointer() else {
            return;
        };
        let at = pointer.current_location();
        let under = self.player_under(i, at);
        let (mut locked, mut confined) = (false, false);
        if let Some((surface, _)) = &under {
            with_pointer_constraint(surface, &pointer, |constraint| {
                if let Some(constraint) = constraint.filter(|c| c.is_active()) {
                    locked = matches!(&*constraint, PointerConstraint::Locked(_));
                    confined = !locked;
                }
            });
        }
        pointer.relative_motion(
            self,
            under.clone(),
            &RelativeMotionEvent {
                delta,
                delta_unaccel: delta,
                time: InputTime::now(),
            },
        );
        let to: Point<f64, Logical> =
            layout::clamp_to_rects((at.x + delta.x, at.y + delta.y), &[area]).into();
        if locked {
            pointer.frame(self);
            return;
        }
        let to = match under.filter(|_| confined) {
            Some((surface, _)) => self.player_slide(i, &surface, at, to),
            None => to,
        };
        self.player_motion(&pointer, i, to);
    }

    /// How far a pointer that `surface` confines gets on its way from `at` to `to`.
    fn player_slide(
        &self,
        i: usize,
        surface: &WlSurface,
        at: Point<f64, Logical>,
        to: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        layout::slide((at.x, at.y), (to.x, to.y), |p| {
            self.player_under(i, p.into())
                .is_some_and(|(under, _)| under == *surface)
        })
        .into()
    }

    /// The player whose game the PC's pointer is on.
    fn pc_pointer_player(&self) -> Option<usize> {
        if !self.has_players() || self.session_locked() {
            return None;
        }
        self.player_of_surface(&self.seat.get_pointer()?.current_focus()?)
    }

    /// The player whose game has the PC's keyboard.
    fn pc_keyboard_player(&self) -> Option<usize> {
        if !self.has_players() || self.session_locked() {
            return None;
        }
        self.player_of_surface(self.keyboard_focus.surface()?)
    }

    fn player_of_surface(&self, surface: &WlSurface) -> Option<usize> {
        let client = surface.client()?;
        self.player_seats
            .iter()
            .position(|player| sees_seat(&client, Some(&player.name)))
    }

    /// The PC's mouse moved by `delta`. `true` when it went to a game that holds the pointer in
    /// place, or confines it at its edge: the pointer is where it belongs then.
    pub(crate) fn pc_held(&mut self, delta: Point<f64, Logical>) -> bool {
        let Some(i) = self.pc_pointer_player() else {
            return false;
        };
        if self.pc_keyboard_player() != Some(i)
            || self.overview_active()
            || self.screenshot.is_some()
        {
            return false;
        }
        let Some(pointer) = self.player_seats[i].seat.get_pointer() else {
            return false;
        };
        let at = pointer.current_location();
        let Some((surface, origin)) = self.player_under(i, at) else {
            return false;
        };
        let (mut locked, mut confined) = (false, false);
        with_pointer_constraint(&surface, &pointer, |constraint| {
            if let Some(constraint) = constraint.filter(|c| c.is_active()) {
                locked = matches!(&*constraint, PointerConstraint::Locked(_));
                confined = !locked;
            }
        });
        let to = if confined {
            self.player_slide(i, &surface, at, at + delta)
        } else {
            at
        };
        if !locked && (!confined || to == at + delta) {
            return false;
        }
        let event = RelativeMotionEvent {
            delta,
            delta_unaccel: delta,
            time: InputTime::now(),
        };
        pointer.relative_motion(self, Some((surface, origin)), &event);
        pointer.frame(self);
        if to != at {
            self.pointer_motion_to(to, InputTime::now());
        }
        true
    }

    /// The PC's pointer is somewhere else now, by `delta` when a mouse did it: a game under it
    /// gets the motion.
    pub(crate) fn pc_moved(&mut self, delta: Option<Point<f64, Logical>>) {
        let Some(i) = self.pc_pointer_player() else {
            return;
        };
        self.cursor.set_status(self.player_seats[i].cursor.clone());
        let Some(pointer) = self.player_seats[i].seat.get_pointer() else {
            return;
        };
        // One it holds in place, but not for the PC: that has its keyboard elsewhere.
        let held = pointer.current_focus().is_some_and(|under| {
            with_pointer_constraint(&under, &pointer, |constraint| {
                constraint.is_some_and(|c| c.is_active())
            })
        });
        if held && self.pc_keyboard_player() != Some(i) {
            return;
        }
        let at = self.pointer().current_location();
        if let Some(delta) = delta {
            let under = self.player_under(i, at);
            let event = RelativeMotionEvent {
                delta,
                delta_unaccel: delta,
                time: InputTime::now(),
            };
            pointer.relative_motion(self, under, &event);
        }
        self.player_motion(&pointer, i, at);
    }

    /// A button of the PC's mouse went down or up, on a game or let go after a drag from it.
    pub(crate) fn pc_button(&mut self, button: u32, state: ButtonState) {
        if let Some(i) = self.pc_pointer_player() {
            if state == ButtonState::Pressed {
                self.pc_moved(None);
            }
            self.player_button(i, button, state);
        }
    }

    pub(crate) fn pc_axis(&mut self, frame: AxisFrame) {
        let player = self.pc_pointer_player();
        let seat = player.map(|i| self.player_seats[i].seat.clone());
        if let Some(pointer) = seat.and_then(|seat| seat.get_pointer()) {
            pointer.axis(self, frame);
            pointer.frame(self);
        }
    }

    /// A key for the client that has the PC's keyboard.
    pub(crate) fn pc_key(&mut self, code: Keycode, state: KeyState) {
        if let Some(i) = self.pc_keyboard_player() {
            self.player_key(i, &[code.raw() - 8], state);
        }
    }

    /// The PC's keyboard went from `before` to where it is now: no key stays down in a game that
    /// lost it, and one that got it types with the layout in use.
    pub(crate) fn pc_keyboard_moved(&mut self, before: Option<&WlSurface>) {
        if !self.has_players() {
            return;
        }
        let now = self.pc_keyboard_player();
        let left = before.and_then(|surface| self.player_of_surface(surface));
        if let Some(i) = left.filter(|_| left != now) {
            if let Some(keyboard) = self.player_seats[i].seat.get_keyboard() {
                let held: Vec<u32> = keyboard
                    .pressed_keys()
                    .into_iter()
                    .map(|code| code.raw() - 8)
                    .collect();
                self.player_key(i, &held, KeyState::Released);
            }
        }
        let theirs = now.and_then(|i| self.player_seats[i].seat.get_keyboard());
        if let (Some(theirs), Some(keyboard)) = (theirs, self.seat.get_keyboard()) {
            let layout = keyboard.with_xkb_state(self, |context| {
                context.xkb().lock().unwrap().active_layout()
            });
            theirs.with_xkb_state(self, |mut context| context.set_layout(layout));
        }
    }

    fn player_button(&mut self, i: usize, button: u32, state: ButtonState) {
        let Some(pointer) = self.player_seats[i].seat.get_pointer() else {
            return;
        };
        pointer.button(
            self,
            &ButtonEvent {
                button,
                state,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);
    }

    fn player_key(&mut self, i: usize, codes: &[u32], state: KeyState) {
        let Some(keyboard) = self.player_seats[i].seat.get_keyboard() else {
            return;
        };
        for &code in codes {
            let code = Keycode::from(code + 8);
            // Only what changes: a second press of a held key is none.
            if keyboard.pressed_keys().contains(&code) == (state == KeyState::Pressed) {
                continue;
            }
            keyboard.input::<(), _>(
                self,
                code,
                state,
                SERIAL_COUNTER.next_serial(),
                InputTime::now(),
                |_, _, _| FilterResult::Forward,
            );
        }
    }

    /// The cursor the client on `seat` wants, `false` when that is no player's seat.
    pub(crate) fn player_cursor(
        &mut self,
        seat: &Seat<JffState>,
        image: &CursorImageStatus,
    ) -> bool {
        let Some(player) = self.player_seats.iter_mut().find(|p| p.seat == *seat) else {
            return false;
        };
        player.cursor = image.clone();
        let name = player.name.clone();
        // The PC's pointer is on that game.
        if self
            .pc_pointer_player()
            .is_some_and(|i| self.player_seats[i].name == name)
        {
            self.cursor.set_status(image.clone());
        }
        true
    }

    /// `cursor-image` for a player: that of the PC, with their cursor in its place for a moment.
    fn player_cursor_image(&mut self, i: usize, known: Option<u64>) -> Result<String, String> {
        let player = &mut self.player_seats[i];
        self.cursor.swap(&mut player.cursor, &mut player.told);
        let reply = self.cursor_image_json(known);
        let player = &mut self.player_seats[i];
        self.cursor.swap(&mut player.cursor, &mut player.told);
        reply
    }

    /// The cursors games of players drew, on the monitor `area`: they wait for frame callbacks.
    pub(crate) fn player_cursor_surfaces(
        &self,
        area: Rect,
    ) -> impl Iterator<Item = WlSurface> + '_ {
        self.player_seats.iter().filter_map(move |player| {
            let at = player.seat.get_pointer()?.current_location();
            match &player.cursor {
                CursorImageStatus::Surface(surface)
                    if surface.alive() && layout::contains(area, (at.x, at.y)) =>
                {
                    Some(surface.clone())
                }
                _ => None,
            }
        })
    }

    /// Whether `surface` is the window a player's keyboard is on.
    pub(crate) fn player_has_keyboard(&self, surface: &WlSurface) -> bool {
        self.player_seats
            .iter()
            .any(|player| player.focus.as_ref() == Some(surface))
    }

    /// Whether the player whose game `surface` is holds the pointer in place.
    pub(crate) fn player_locks_pointer(&self, surface: &WlSurface) -> bool {
        self.player_seats
            .iter()
            .filter(|player| player.focus.as_ref() == Some(surface))
            .filter_map(|player| player.seat.get_pointer())
            .any(|pointer| {
                pointer.current_focus().is_some_and(|under| {
                    with_pointer_constraint(&under, &pointer, |constraint| {
                        constraint.is_some_and(|c| {
                            c.is_active() && matches!(&*c, PointerConstraint::Locked(_))
                        })
                    })
                })
            })
    }

    /// wp_pointer_warp from a player's game: `false` when `surface` is not one.
    pub(crate) fn player_warp(
        &mut self,
        surface: &WlSurface,
        local: Point<f64, Logical>,
        serial: u32,
    ) -> bool {
        if !self.on_player_seat(surface) {
            return false;
        }
        let found = self
            .player_seats
            .iter()
            .enumerate()
            .find_map(|(i, player)| {
                let pointer = player.seat.get_pointer()?;
                (pointer.current_focus().as_ref() == Some(surface)
                    && pointer.last_enter().map(u32::from) == Some(serial))
                .then_some((i, pointer))
            });
        if let Some((i, pointer)) = found {
            let under = self.player_under(i, pointer.current_location());
            if let Some((_, origin)) = under.filter(|(under, _)| under == surface) {
                let to = origin + local;
                if self.player_under(i, to).is_some() {
                    self.player_motion(&pointer, i, to);
                }
            }
        }
        true
    }

    /// The player whose game is at `at`.
    fn player_at(&self, at: Point<f64, Logical>) -> Option<usize> {
        if !self.has_players() {
            return None;
        }
        let (surface, _) = self.pointer_focus_under(at)?;
        let client = surface.client()?;
        self.player_seats
            .iter()
            .position(|player| sees_seat(&client, Some(&player.name)))
    }

    /// The player that has the finger `slot`, and whether it is their mouse.
    fn player_of(&self, slot: TouchSlot) -> Option<(usize, bool)> {
        self.player_seats
            .iter()
            .enumerate()
            .find_map(|(i, player)| {
                let finger = player.fingers.iter().find(|held| held.slot == slot)?;
                Some((i, finger.mouse))
            })
    }

    /// Whether a finger at `at`, or one that is down already, is a player's.
    pub(crate) fn is_player_touch(&self, slot: Option<TouchSlot>, at: Point<f64, Logical>) -> bool {
        match slot {
            Some(slot) => self.player_of(slot).is_some(),
            None => self.player_at(at).is_some(),
        }
    }

    /// A finger landed on the game of a player: it goes to their seat, and the PC's pointer
    /// stays where it is. `false` when there is no such game at `at`.
    pub(crate) fn player_touch_down(
        &mut self,
        slot: TouchSlot,
        at: Point<f64, Logical>,
        time: InputTime,
    ) -> bool {
        let Some(i) = self.player_at(at) else {
            return false;
        };
        let under = self.player_under(i, at);
        let touches = under
            .as_ref()
            .is_some_and(|(surface, _)| self.client_has_touch(surface));
        let seat = self.player_seats[i].seat.clone();
        if touches {
            let Some(touch) = seat.get_touch() else {
                return true;
            };
            self.player_seats[i].fingers.push(Finger {
                slot,
                at,
                mouse: false,
            });
            let event = DownEvent {
                slot,
                location: at,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            };
            self.player_seats[i].touch_sent = true;
            touch.down(self, under, &event);
        } else if self.player_seats[i].fingers.is_empty() {
            let Some(pointer) = seat.get_pointer() else {
                return true;
            };
            self.player_seats[i].fingers.push(Finger {
                slot,
                at,
                mouse: true,
            });
            self.player_motion(&pointer, i, at);
            self.player_button(i, BTN_LEFT, ButtonState::Pressed);
        }
        true
    }

    /// A finger moved: `false` when it is no player's.
    pub(crate) fn player_touch_motion(
        &mut self,
        slot: TouchSlot,
        at: Point<f64, Logical>,
        time: InputTime,
    ) -> bool {
        let Some((i, mouse)) = self.player_of(slot) else {
            return false;
        };
        let seat = self.player_seats[i].seat.clone();
        for finger in &mut self.player_seats[i].fingers {
            if finger.slot == slot {
                finger.at = at;
            }
        }
        match (mouse, seat.get_touch(), seat.get_pointer()) {
            (false, Some(touch), _) => {
                let under = self.player_under(i, at);
                let event = TouchMotionEvent {
                    slot,
                    location: at,
                    time,
                };
                self.player_seats[i].touch_sent = true;
                touch.motion(self, under, &event);
            }
            (true, _, Some(pointer)) => self.player_motion(&pointer, i, at),
            _ => {}
        }
        true
    }

    /// A finger was lifted: `false` when it is no player's.
    pub(crate) fn player_touch_up(&mut self, slot: TouchSlot, time: InputTime) -> bool {
        let Some((i, mouse)) = self.player_of(slot) else {
            return false;
        };
        self.player_seats[i]
            .fingers
            .retain(|held| held.slot != slot);
        match (mouse, self.player_seats[i].seat.get_touch()) {
            (false, Some(touch)) => {
                let serial = SERIAL_COUNTER.next_serial();
                self.player_seats[i].touch_sent = true;
                touch.up(self, &UpEvent { slot, serial, time });
            }
            (true, _) => self.player_button(i, BTN_LEFT, ButtonState::Released),
            _ => {}
        }
        true
    }

    /// The end of a batch of finger events.
    pub(crate) fn player_touch_frame(&mut self) {
        if !self.has_players() {
            return;
        }
        for i in 0..self.player_seats.len() {
            if !std::mem::take(&mut self.player_seats[i].touch_sent) {
                continue;
            }
            if let Some(touch) = self.player_seats[i].seat.get_touch() {
                touch.frame(self);
            }
        }
    }

    /// Fingers that are gone without a lift (the phone left): the game drops all it has.
    pub(crate) fn player_touch_cancel(&mut self, slots: &[TouchSlot], time: InputTime) {
        for i in 0..self.player_seats.len() {
            let fingers = &self.player_seats[i].fingers;
            if !fingers.iter().any(|held| slots.contains(&held.slot)) {
                continue;
            }
            let fingers = std::mem::take(&mut self.player_seats[i].fingers);
            let Some(touch) = self.player_seats[i].seat.get_touch() else {
                continue;
            };
            let mut cancel = false;
            for finger in fingers {
                if finger.mouse {
                    self.player_button(i, BTN_LEFT, ButtonState::Released);
                    continue;
                }
                // Smithay cancels only the touches with an event since the last frame.
                let event = TouchMotionEvent {
                    slot: finger.slot,
                    location: finger.at,
                    time,
                };
                touch.motion(self, None, &event);
                cancel = true;
            }
            if cancel {
                self.player_seats[i].touch_sent = false;
                touch.cancel(self);
            }
        }
    }

    /// Carry out `seat NAME …` and return the reply line.
    pub(crate) fn seat_request(&mut self, name: &str, op: SeatOp) -> Result<String, String> {
        let i = self.ready_player_seat(name)?;
        if op == SeatOp::X11 {
            let display = self.seat_x_display(name);
            let display = display.map_or("null".to_string(), |display| json_str(&display));
            return Ok(format!(
                "{{\"ok\":true,\"seat\":{},\"display\":{display}}}\n",
                json_str(name)
            ));
        }
        if let SeatOp::CursorImage(known) = op {
            return self.player_cursor_image(i, known);
        }
        let window = self.player_window(name);
        let lets_go = matches!(
            op,
            SeatOp::Button(_, ButtonState::Released) | SeatOp::Key(_, KeyState::Released)
        );
        if window.is_none() && lets_go {
            // Its game went away with it held: it must not be down for the next one.
            self.player_input(i, (0, 0, 0, 0), op)?;
        } else if op != SeatOp::Get {
            let Some((surface, area)) = &window else {
                return Err(format!("no window is on the seat {name:?}"));
            };
            if self.session_locked() {
                return Err("the session is locked".to_string());
            }
            // Not to a frozen app: what it is sent waits until it thaws and crashes it then.
            if self.is_frozen(surface) {
                return Err("the game is frozen".to_string());
            }
            let area = *area;
            self.idle_notifier_state.notify_activity(&self.seat);
            self.update_player_seats();
            self.player_input(i, area, op)?;
        }
        let at = self.player_seats[i]
            .seat
            .get_pointer()
            .map(|pointer| pointer.current_location())
            .unwrap_or_default();
        let id = window
            .and_then(|(surface, _)| {
                self.desk
                    .find_by(|w| w.toplevel().is_some_and(|t| *t.wl_surface() == surface))
                    .and_then(|entry| entry.window.user_data().get::<WindowId>().map(|id| id.0))
            })
            .map_or("null".to_string(), |id| id.to_string());
        Ok(format!(
            "{{\"ok\":true,\"seat\":{},\"window\":{id},\"x\":{},\"y\":{}}}\n",
            json_str(name),
            at.x.round() as i32,
            at.y.round() as i32
        ))
    }

    fn player_keys(&mut self, key: &str) -> Result<Vec<u32>, String> {
        match code_word(key, 1..=LAST_KEY) {
            Some(code) => Ok(vec![code?]),
            None => self.keys_for_spec(key),
        }
    }

    fn player_input(&mut self, i: usize, area: Rect, op: SeatOp) -> Result<(), String> {
        match op {
            SeatOp::Get | SeatOp::CursorImage(_) | SeatOp::X11 => {}
            SeatOp::Move(x, y) => {
                let to = layout::clamp_to_rects((f64::from(x), f64::from(y)), &[area]);
                if let Some(pointer) = self.player_seats[i].seat.get_pointer() {
                    self.player_motion(&pointer, i, to.into());
                }
            }
            SeatOp::MoveRel(dx, dy) => {
                self.player_motion_rel(i, area, (f64::from(dx), f64::from(dy)).into())
            }
            SeatOp::Button(button, state) => self.player_button(i, button, state),
            SeatOp::Click(button) => {
                self.player_button(i, button, ButtonState::Pressed);
                self.player_button(i, button, ButtonState::Released);
            }
            SeatOp::Scroll(axis, clicks) => {
                if let Some(pointer) = self.player_seats[i].seat.get_pointer() {
                    let frame = AxisFrame::new(InputTime::now())
                        .source(AxisSource::Wheel)
                        .value(axis, f64::from(clicks) * 15.0)
                        .v120(axis, clicks * 120);
                    pointer.axis(self, frame);
                    pointer.frame(self);
                }
            }
            SeatOp::Key(key, state) => {
                let mut codes = self.player_keys(&key)?;
                if state == KeyState::Released {
                    codes.reverse();
                }
                self.player_key(i, &codes, state);
            }
            SeatOp::TypeKey(key) => {
                let mut codes = self.player_keys(&key)?;
                self.player_key(i, &codes, KeyState::Pressed);
                codes.reverse();
                self.player_key(i, &codes, KeyState::Released);
            }
        }
        Ok(())
    }
}
