//! The seat has one pointer, and a game streamed to a phone (on a virtual monitor) needs it as
//! much as the person at the PC. Each has a place of their own: whoever uses their mouse gets the
//! pointer back where they left it. A game over there cannot hold the PC's mouse.

use smithay::backend::input::ButtonState;
use smithay::utils::{Logical, Point};

use crate::feature::outputs::output_rect;
use crate::primitives::layout::{self, Rect};
use crate::state::JffState;

/// The mouse jfremote makes for its phones.
const PLAYER_DEVICE: &str = "jfremote mouse";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerUser {
    /// A mouse or touchpad of the PC.
    Desk,
    /// jfremote's mouse, and what comes in over IPC.
    Player,
}

#[derive(Default)]
pub struct SharedPointer {
    /// Where the mouse of the PC was when the player took the pointer.
    desk: Option<Point<f64, Logical>>,
    /// Where the player is on a virtual monitor, `None` when nobody plays there.
    player: Option<Point<f64, Logical>>,
    /// The buttons that are down (evdev codes), and who pressed the first.
    pressed: Vec<u32>,
    pressed_by: Option<PointerUser>,
}

impl SharedPointer {
    /// Note a button, whoever it is from.
    pub(crate) fn button(&mut self, button: u32, state: ButtonState) {
        self.pressed.retain(|&held| held != button);
        if state == ButtonState::Pressed {
            self.pressed.push(button);
        }
    }
}

impl JffState {
    /// Whether the PC and a virtual monitor have separate places for the pointer now.
    pub(crate) fn pointer_is_shared(&self) -> bool {
        !self.transient_outputs.outputs.is_empty()
            && !self.config.pointer_on_transient_outputs()
            && self
                .outputs
                .iter()
                .any(|o| !self.transient_outputs.contains(o))
    }

    pub(crate) fn pointer_user(device: &str) -> PointerUser {
        if device == PLAYER_DEVICE {
            PointerUser::Player
        } else {
            PointerUser::Desk
        }
    }

    /// The area of the virtual monitor `at` is on.
    pub(crate) fn transient_rect_at(&self, at: Point<f64, Logical>) -> Option<Rect> {
        self.outputs
            .iter()
            .filter(|o| self.transient_outputs.contains(o))
            .map(output_rect)
            .find(|&(x, y, w, h)| {
                (f64::from(x)..f64::from(x + w)).contains(&at.x)
                    && (f64::from(y)..f64::from(y + h)).contains(&at.y)
            })
    }

    /// Whether the other one holds a button: a drag is not torn away from them.
    fn pointer_held_by_other(&self, user: PointerUser) -> bool {
        self.shared_pointer.pressed_by != Some(user) && !self.shared_pointer.pressed.is_empty()
    }

    /// `user` is about to use the pointer: bring it to their place. `false` when the other one
    /// holds a button, the event is dropped then.
    pub(crate) fn take_pointer(&mut self, user: PointerUser) -> bool {
        if !self.pointer_is_shared() {
            return true;
        }
        let at = self.pointer().current_location();
        let away = self.transient_rect_at(at).is_some();
        let to = match user {
            PointerUser::Desk if away => {
                let real: Vec<Rect> = self
                    .outputs
                    .iter()
                    .filter(|o| !self.transient_outputs.contains(o))
                    .map(output_rect)
                    .collect();
                let to = self.shared_pointer.desk.unwrap_or(at);
                layout::clamp_to_rects((to.x, to.y), &real)
            }
            PointerUser::Player if !away => {
                let place = self.shared_pointer.player;
                match place.filter(|&p| self.transient_rect_at(p).is_some()) {
                    Some(to) => (to.x, to.y),
                    // Nobody plays: the phone is a mouse for the desktop.
                    None => return true,
                }
            }
            _ => return true,
        };
        if self.pointer_held_by_other(user) {
            return false;
        }
        self.release_pointer_constraints();
        self.move_cursor(to);
        if user == PointerUser::Desk {
            self.shared_pointer.player = Some(at);
        }
        self.sync_pointer_constraint();
        true
    }

    /// [`JffState::take_pointer`] for a button.
    pub(crate) fn take_pointer_button(&mut self, user: PointerUser, state: ButtonState) -> bool {
        if !self.take_pointer(user) {
            return false;
        }
        if state == ButtonState::Pressed && self.shared_pointer.pressed.is_empty() {
            self.shared_pointer.pressed_by = Some(user);
        }
        true
    }

    /// `move-cursor`: not onto a virtual monitor while the mouse of the PC holds a button.
    /// Returns where the pointer ended up.
    pub(crate) fn move_cursor_injected(&mut self, pos: (f64, f64)) -> (i32, i32) {
        if self.pointer_is_shared() && self.pointer_held_by_other(PointerUser::Player) {
            let from = self.pointer().current_location();
            if self.transient_rect_at(from).is_none()
                && self.transient_rect_at(pos.into()).is_some()
            {
                return (from.x.round() as i32, from.y.round() as i32);
            }
        }
        self.move_cursor(pos)
    }

    /// The pointer is put at `to`, by a command or by a window it goes along with. On its way to
    /// a virtual monitor it leaves the place of the PC's mouse behind.
    pub(crate) fn note_pointer_place(&mut self, to: Point<f64, Logical>) {
        if !self.pointer_is_shared() {
            return;
        }
        let from = self.pointer().current_location();
        let was_away = self.transient_rect_at(from).is_some();
        if self.transient_rect_at(to).is_some() {
            if !was_away {
                self.shared_pointer.desk = Some(from);
            }
            self.shared_pointer.player = Some(to);
        } else if was_away {
            self.shared_pointer.player = None;
        }
    }
}
