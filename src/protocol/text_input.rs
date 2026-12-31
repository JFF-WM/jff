//! `zwp_text_input_manager_v3` and `zwp_input_method_manager_v2` (and `xx_input_method_manager_v2`,
//! in `xx_input_method.rs`, on the same seat hook): how an on-screen keyboard or
//! input method (fcitx5, ibus, ...) types into a window, and how a window tells it where the
//! text cursor is.
//!
//! Smithay does the protocols: text input focus follows keyboard focus on its own, and the
//! input method's keyboard grab is installed on the seat's keyboard when it asks for one. This
//! file says two things. Any client may be an input method (the protocol lets one own the seat
//! at a time, a second is told it's unavailable). And an input method may show a popup
//! (`zwp_input_popup_surface_v2`) next to the text cursor, it's placed just below the cursor
//! rect the window reported, moved above when it would leave the monitor, and drawn in front of
//! windows, panels, and the overview, behind the cursor and any drag icon.

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::{layer_map_for_output, Window, WindowSurfaceType};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ContentHint, ContentPurpose,
};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::input_method::{InputMethodHandler, InputMethodManagerState, PopupSurface};
use smithay::wayland::text_input::{TextInputActivation, TextInputManagerState};

use crate::desk::Desk;
use crate::feature::outputs::output_rect;
use crate::primitives::layout::Rect;
use crate::render::elements::JffElement;
use crate::state::JffState;

/// Everything the two protocols need to keep between requests.
pub struct TextInput {
    /// Only has to stay alive: they own the globals.
    #[allow(dead_code)]
    text_input_manager: TextInputManagerState,
    #[allow(dead_code)]
    input_method_manager: InputMethodManagerState,
    /// Candidate windows input methods have open, oldest first.
    popups: Vec<PopupSurface>,
    /// `xx_input_method_manager_v2`, the input method that talks the xx protocol.
    pub xx_input_method: crate::protocol::xx_input_method::XxInputMethod,
    /// `xx_keyboard_filter_manager_v1`, only has to stay alive: it owns the global.
    #[allow(dead_code)]
    xx_keyboard_filter: GlobalId,
}

impl TextInput {
    /// Create the protocol globals.
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            text_input_manager: TextInputManagerState::new::<JffState>(display),
            input_method_manager: InputMethodManagerState::new::<JffState, _>(display, |client| {
                !crate::state::is_sandboxed(client)
            }),
            popups: Vec::new(),
            xx_input_method: crate::protocol::xx_input_method::XxInputMethod::new(display),
            xx_keyboard_filter: crate::protocol::xx_keyboard_filter::create_global(display),
        }
    }

    /// The candidate windows that are still there.
    pub fn popups(&self) -> &[PopupSurface] {
        &self.popups
    }
}

fn is_toplevel_of(window: &Window, surface: &WlSurface) -> bool {
    window
        .toplevel()
        .map(|t| t.wl_surface() == surface)
        .unwrap_or(false)
}

/// Where `surface`'s origin is (a window, or a layer surface like a launcher), in desktop
/// coordinates, plus its size.
pub(crate) fn surface_rect(
    desk: &Desk<Window>,
    outputs: &[Output],
    surface: &WlSurface,
) -> Option<Rectangle<i32, Logical>> {
    if let Some(entry) = desk.find_by(|w| is_toplevel_of(w, surface)) {
        // `pos` is where the window's geometry starts, the surface starts `geometry.loc` before.
        let geo = entry.window.geometry();
        let origin: Point<i32, Logical> = Point::from(entry.pos) - geo.loc;
        return Some(Rectangle::new(origin, geo.size));
    }
    for output in outputs {
        let map = layer_map_for_output(output);
        let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) else {
            continue;
        };
        let geo = map.layer_geometry(layer)?;
        let rect = output_rect(output);
        let origin: Point<i32, Logical> = Point::from((rect.0, rect.1)) + geo.loc;
        return Some(Rectangle::new(origin, geo.size));
    }
    None
}

// Live suggestions must not read a password: a field that says so is remembered while it is on.
impl TextInputActivation for JffState {
    fn activated(&mut self, content_type: Option<(ContentHint, ContentPurpose)>) {
        self.osk.when.field_on();
        self.osk.terminal =
            content_type.is_some_and(|(_, purpose)| purpose == ContentPurpose::Terminal);
        self.key_glue.sensitive = content_type.is_some_and(|(hint, purpose)| {
            hint.contains(ContentHint::SensitiveData)
                || matches!(purpose, ContentPurpose::Password | ContentPurpose::Pin)
        });
    }

    fn deactivated(&mut self) {
        self.key_glue.sensitive = false;
    }
}

impl InputMethodHandler for JffState {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.text_input.popups.retain(|p| p.alive());
        self.text_input.popups.push(surface);
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        self.text_input.popups.retain(|p| *p != surface);
    }

    // The next frame places it again from the new cursor rect, nothing to keep.
    fn popup_repositioned(&mut self, _surface: PopupSurface) {}

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        surface_rect(&self.desk, &self.outputs, parent).unwrap_or_default()
    }
}

/// A candidate window and where its top-left goes, in desktop coordinates.
pub struct PlacedPopup {
    surface: WlSurface,
    pos: Point<i32, Logical>,
}

/// Where the text cursor of the focused text field is, in desktop coordinates, as far as the
/// compositor was told: by the active `xx_input_method_v1` session, or by a `zwp_input_method_v2`
/// candidate popup. `None` when no input method is running: `zwp_text_input_v3`'s
/// `set_cursor_rectangle` reaches the compositor only through one of those.
pub fn caret_rect(
    text_input: &TextInput,
    desk: &Desk<Window>,
    outputs: &[Output],
) -> Option<Rectangle<i32, Logical>> {
    if let Some(rect) =
        crate::protocol::xx_input_method::caret(&text_input.xx_input_method, desk, outputs)
    {
        return Some(rect);
    }
    text_input
        .popups()
        .iter()
        .filter(|popup| popup.alive())
        .find_map(|popup| {
            let parent = popup.get_parent()?;
            let parent_rect = surface_rect(desk, outputs, &parent.surface)?;
            let cursor = popup.text_input_rectangle();
            Some(Rectangle::new(parent_rect.loc + cursor.loc, cursor.size))
        })
}

/// Work out where candidate windows go. Free function over the fields it needs, so it can run
/// while the renderer borrows another part of the state.
pub fn place_input_popups(
    text_input: &TextInput,
    desk: &Desk<Window>,
    outputs: &[Output],
) -> Vec<PlacedPopup> {
    let mut placed = Vec::new();
    for popup in text_input.popups() {
        if !popup.alive() {
            continue;
        }
        let Some(parent) = popup.get_parent() else {
            continue;
        };
        let Some(parent_rect) = surface_rect(desk, outputs, &parent.surface) else {
            continue;
        };
        // The cursor rect is in the parent surface's coordinates.
        let cursor = popup.text_input_rectangle();
        let cursor_loc = parent_rect.loc + cursor.loc;
        let size = smithay::desktop::utils::bbox_from_surface_tree(popup.wl_surface(), (0, 0)).size;
        // Below the text cursor, above it when it wouldn't fit on the monitor.
        let mut pos = cursor_loc + Point::from((0, cursor.size.h));
        if let Some(output) = outputs.iter().find(|o| {
            let r = output_rect(o);
            crate::primitives::layout::contains(r, (cursor_loc.x as f64, cursor_loc.y as f64))
        }) {
            let (x, y, w, h) = output_rect(output);
            if pos.y + size.h > y + h {
                pos.y = cursor_loc.y - size.h;
            }
            pos.x = pos.x.min(x + w - size.w).max(x);
            pos.y = pos.y.max(y);
        }
        placed.push(PlacedPopup {
            surface: popup.wl_surface().clone(),
            pos,
        });
    }
    // The popups of an `xx_input_method_v1`, placed by their positioner.
    placed.extend(
        crate::protocol::xx_input_method::place_popups(&text_input.xx_input_method, desk, outputs)
            .into_iter()
            .map(|(surface, pos)| PlacedPopup { surface, pos }),
    );
    placed
}

/// The desktop area a placed candidate window covers.
fn popup_area(popup: &PlacedPopup) -> Rect {
    let size = smithay::desktop::utils::bbox_from_surface_tree(&popup.surface, (0, 0)).size;
    (popup.pos.x, popup.pos.y, size.w, size.h)
}

/// The surfaces of the candidate windows that are drawn on the monitor at `rect`.
pub fn input_popup_surfaces(placed: &[PlacedPopup], rect: Rect) -> Vec<WlSurface> {
    placed
        .iter()
        .filter(|popup| crate::primitives::layout::intersects(popup_area(popup), rect))
        .map(|popup| popup.surface.clone())
        .collect()
}

/// Render elements of the candidate windows on the monitor at `rect`, front to back.
pub fn input_popup_elements(
    renderer: &mut GlesRenderer,
    placed: &[PlacedPopup],
    rect: Rect,
    scale: Scale<f64>,
) -> Vec<JffElement> {
    let origin: Point<i32, Logical> = (rect.0, rect.1).into();
    let mut out = Vec::new();
    for popup in placed.iter().rev() {
        if !crate::primitives::layout::intersects(popup_area(popup), rect) {
            continue;
        }
        let loc: Point<i32, Physical> = (popup.pos - origin).to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                &popup.surface,
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            );
        crate::render::effects::gamut::wrap_surfaces(
            &mut *renderer,
            &popup.surface,
            elements,
            &mut out,
        );
    }
    out
}
