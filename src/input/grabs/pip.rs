//! Interactive move and resize of a picture-in-picture surface (xx-pip-v1): the pointer grab
//! that runs while the user drags it, or one of its edges or corners.
//!
//! The client asks for it with `xx_pip_v1.move` or `resize`. A move shifts the pip by however
//! far the pointer travels. A resize asks the client for a new size through `configure_size`
//! and `xdg_surface.configure` (see `JffState::pip_resize_to`), and the position follows each
//! commit so the opposite edges stay put.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::input::SeatHandler;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};

use super::r#move::dragged_pos;
use crate::primitives::geom::{Edges, Pos};
use crate::state::JffState;

pub struct PipGrab {
    start_data: GrabStartData<JffState>,
    surface: WlSurface,
    /// `None` moves the pip, `Some` resizes it by these edges.
    edges: Option<Edges>,
    /// Where the pip was when the drag began.
    initial_pos: Pos,
}

impl PipGrab {
    pub fn new(
        start_data: GrabStartData<JffState>,
        surface: WlSurface,
        edges: Option<Edges>,
        initial_pos: Pos,
    ) -> Self {
        Self {
            start_data,
            surface,
            edges,
            initial_pos,
        }
    }
}

impl PointerGrab<JffState> for PipGrab {
    fn motion(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        _focus: Option<(<JffState as SeatHandler>::PointerFocus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // The dragged client must not see the pointer move while we own it.
        handle.motion(data, None, event);

        // Unmapped or destroyed while it was dragged.
        if !data.xdg_pip.is_mapped(&self.surface) {
            handle.unset_grab(self, data, event.serial, event.time, true);
            return;
        }
        let start = self.start_data.location;
        match self.edges {
            None => {
                let pos = dragged_pos(self.initial_pos, start, event.location);
                data.pip_drag_to(&self.surface, pos, event.location);
            }
            Some(_) => {
                let delta = (
                    (event.location.x - start.x).round() as i32,
                    (event.location.y - start.y).round() as i32,
                );
                data.pip_resize_to(&self.surface, delta);
            }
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
        // The drag ends when the button that started it is let go.
        if !handle.current_pressed().contains(&self.start_data.button) {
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
        data.xdg_pip.end_resize(&self.surface);
    }
}
