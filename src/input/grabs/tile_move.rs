//! Interactive move of a window of a tiling container: the pointer grab that runs while one is
//! carried to another place.
//!
//! The window keeps its place in the tree until it is put down. While it goes, a small live
//! picture of it hangs from the pointer (`feature::containers::tile_carry_elements`), so the user can see
//! what they carry.
//! Where the pointer is then decides (see `JffState::finish_tile_move`): over another window of
//! a container it goes there, at the edge of the monitor or off every container it leaves its
//! container. Two ways to end it: letting go of the button that started the drag (a titlebar or
//! `drag-modifier` drag), or, when a key binding picked the window up (`container-drag`), the
//! next click: left puts it down, right cancels. A grab that carries a whole container
//! (`container-grab`) or the whole group of a tab ends in `JffState::finish_whole_move`.

use smithay::backend::input::ButtonState;
use smithay::desktop::Window;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::input::SeatHandler;
use smithay::utils::{IsAlive, Logical, Point};

use super::GrabSpace;
use crate::input::BTN_LEFT;
use crate::state::JffState;

/// How far the pointer has to go from where the button went down before a drag counts as one,
/// so a click that wobbles carries nothing.
const DRAG_START: f64 = 4.0;

/// How a tile move ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileMoveEnd {
    /// When the button that began the drag is let go. A drag that never moved puts nothing
    /// down.
    Release,
    /// On the next click: left puts the window down, any other button cancels.
    Click,
}

pub struct TileMoveGrab {
    start_data: GrabStartData<JffState>,
    window: Window,
    end: TileMoveEnd,
    /// Where the pointer was last, in the space of the window.
    last: Point<f64, Logical>,
    moved: bool,
    cancelled: bool,
    /// Taken by its tab, see [`JffState::finish_tile_move`].
    tab: bool,
    space: GrabSpace,
}

impl TileMoveGrab {
    pub fn new(
        start_data: GrabStartData<JffState>,
        window: Window,
        end: TileMoveEnd,
        tab: bool,
    ) -> Self {
        Self {
            last: start_data.location,
            start_data,
            window,
            end,
            moved: false,
            cancelled: false,
            tab,
            space: GrabSpace::default(),
        }
    }

    /// Work in the space of the window's output (a view's).
    pub fn with_space(mut self, space: GrabSpace) -> Self {
        self.last = space.point(self.last);
        self.space = space;
        self
    }
}

impl PointerGrab<JffState> for TileMoveGrab {
    fn motion(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        _focus: Option<(<JffState as SeatHandler>::PointerFocus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // The carried client must not see the pointer move while we own it.
        handle.motion(data, None, event);
        self.last = self.space.point(event.location);
        // The distance is the one the user moved the pointer, not the one in the output.
        let (dx, dy) = (
            event.location.x - self.start_data.location.x,
            event.location.y - self.start_data.location.y,
        );
        self.moved |= dx.hypot(dy) > DRAG_START;
        // Once it is really carried, show where it would go.
        if self.moved {
            data.update_tile_drop(self.last);
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        _focus: Option<(<JffState as SeatHandler>::PointerFocus, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, None, event);
    }

    fn button(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        let done = match self.end {
            // The press of a tab drag never went through the seat, so the button is not in
            // `current_pressed`: its release is what ends the grab.
            TileMoveEnd::Release => {
                event.state == ButtonState::Released && event.button == self.start_data.button
            }
            TileMoveEnd::Click => {
                let pressed = event.state == ButtonState::Pressed;
                self.cancelled = pressed && event.button != BTN_LEFT;
                pressed
            }
        };
        if done {
            // The click that puts the window down has no release for the client to see.
            if self.end == TileMoveEnd::Click {
                data.swallowed_buttons.insert(event.button);
            }
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut JffState, handle: &mut PointerInnerHandle<'_, JffState>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }
    fn gesture_swipe_update(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }
    fn gesture_swipe_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }
    fn gesture_pinch_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }
    fn gesture_pinch_update(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }
    fn gesture_pinch_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }
    fn gesture_hold_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }
    fn gesture_hold_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &GrabStartData<JffState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut JffState) {
        // Whatever ends the grab, the picture goes with it.
        let whole = data.tile_carry.as_ref().is_some_and(|carry| carry.whole);
        data.tile_carry = None;
        let carried = self.moved || self.end == TileMoveEnd::Click;
        if carried && !self.cancelled {
            if whole {
                data.finish_whole_move(&self.window, self.last, self.tab);
            } else {
                data.finish_tile_move(&self.window, self.last, self.tab);
            }
        }
        // The press of a tab did not show it (so the shown tab can take a tab dropped on it):
        // a click shows it, and so does a drag that put it nowhere.
        if self.tab && !self.cancelled && self.window.alive() {
            data.focus_window(&self.window);
        }
    }
}
