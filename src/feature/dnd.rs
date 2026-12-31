//! Drag-and-drop between clients, and the drag icon that follows the pointer.
//!
//! Smithay hands us the drag through `WaylandDndGrabHandler::dnd_requested`. We take the
//! pointer (or, for a drag that started with a finger, the touch) with a `DnDGrab`, draw the
//! icon the client attached, drop it when the drag ends.

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::input::dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source};
use smithay::input::pointer::{CursorIcon, CursorImageStatus, Focus};
use smithay::input::Seat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{IsAlive, Logical, Physical, Point, Scale, Serial};
use smithay::wayland::selection::data_device::WaylandDndGrabHandler;

use crate::render::elements::JffElement;
use crate::state::JffState;

impl WaylandDndGrabHandler for JffState {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        if seat != self.seat {
            source.cancel();
            return;
        }
        // A finger also presses the seat pointer, with the serial of its `wl_touch.down`
        // (`input/touch.rs`), and that is asked first. That pointer is on no surface, a drag with
        // it has nowhere to drop.
        let type_ = match seat.get_touch() {
            Some(touch) if touch.has_grab(serial) => GrabType::Touch,
            _ => type_,
        };
        match type_ {
            GrabType::Pointer => {
                let Some(pointer) = seat.get_pointer() else {
                    source.cancel();
                    return;
                };
                // Needs a held button, or it's not a real drag.
                let Some(start_data) = pointer.grab_start_data() else {
                    source.cancel();
                    return;
                };
                // Who started it, for the toplevel drag (xdg-toplevel-drag) the source may have.
                let client = start_data
                    .focus
                    .as_ref()
                    .and_then(|(surface, _)| surface.client());
                self.dnd_icon = icon;
                // Nobody else sets the cursor during a drag, so this sticks.
                self.cursor
                    .set_status(CursorImageStatus::Named(CursorIcon::Grabbing));

                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                // Keep: the grab does the data-device focus itself.
                pointer.set_grab(self, grab, serial, Focus::Keep);
                self.toplevel_drag_started(client.as_ref());
            }
            GrabType::Touch => {
                let Some(touch) = seat.get_touch() else {
                    source.cancel();
                    return;
                };
                // Needs a finger down, or it's not a real drag.
                let Some(start_data) = touch.grab_start_data() else {
                    source.cancel();
                    return;
                };
                let client = start_data
                    .focus
                    .as_ref()
                    .and_then(|(surface, _)| surface.client());
                self.dnd_icon = icon;
                // The icon follows the seat pointer, which the primary finger drives
                // (`input/touch.rs`). The cursor itself stays hidden while a finger is used.
                self.cursor
                    .set_status(CursorImageStatus::Named(CursorIcon::Grabbing));

                let grab = DnDGrab::new_touch(&self.display_handle, start_data, source, seat);
                touch.set_grab(self, grab, serial);
                self.toplevel_drag_started(client.as_ref());
            }
        }
    }
}

impl DndGrabHandler for JffState {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        location: Point<f64, Logical>,
    ) {
        self.toplevel_drag_ended(location);
        self.dnd_icon = None;
        self.cursor.set_status(CursorImageStatus::default_named());
    }
}

/// The icon the client attached to the drag, drawn with its corner at `loc`. Empty when there
/// is no icon or it's gone.
///
/// Free function: the renderers borrow the backend inside `JffState`, so callers pass the one
/// field they need.
pub fn icon_elements(
    icon: Option<&WlSurface>,
    renderer: &mut GlesRenderer,
    loc: Point<i32, Physical>,
    scale: Scale<f64>,
) -> Vec<JffElement> {
    match icon.filter(|icon| icon.alive()) {
        Some(icon) => {
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut *renderer,
                    icon,
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
            let mut out = Vec::new();
            crate::render::effects::gamut::wrap_surfaces(renderer, icon, elements, &mut out);
            out
        }
        None => Vec::new(),
    }
}
