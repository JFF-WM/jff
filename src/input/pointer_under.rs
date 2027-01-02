//! Apps hear what the pointer is on also when it is not the pointer that moved: a window opened
//! under it, the one in front closed. Without it the next click is lost.

use smithay::input::pointer::PointerHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::pointer_constraints::with_pointer_constraint;

use crate::state::JffState;

/// Where the pointer was at the last look, the surface under it and its origin.
pub type PointerUnder = (
    Point<f64, Logical>,
    Option<(WlSurface, Point<f64, Logical>)>,
);

impl JffState {
    /// Once per loop turn and before a click goes out.
    pub(crate) fn settle_pointer_focus(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // These own the pointer: what is under it is not told.
        if pointer.is_grabbed()
            || self.overview.is_some()
            || self.screenshot.is_some()
            || self.holds_pointer(&pointer)
        {
            return;
        }
        let at = pointer.current_location();
        let under = self.pointer_focus_under(at);
        let told = pointer.current_focus();
        let moved_under_it = self
            .pointer_under
            .as_ref()
            .is_some_and(|(was_at, was)| *was_at == at && *was != under);
        let wrong = told.as_ref() != under.as_ref().map(|(surface, _)| surface);
        self.pointer_under = Some((at, under));
        if wrong || moved_under_it {
            self.refresh_pointer_focus();
        }
    }

    /// Whether the app with the pointer locked or confined it.
    fn holds_pointer(&self, pointer: &PointerHandle<Self>) -> bool {
        pointer.current_focus().is_some_and(|surface| {
            with_pointer_constraint(&surface, pointer, |constraint| {
                constraint.is_some_and(|constraint| constraint.is_active())
            })
        })
    }
}
