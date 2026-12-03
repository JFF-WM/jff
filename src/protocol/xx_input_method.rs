//! xx-input-method-v2: an input method (fcitx5, ibus, an on-screen keyboard) that speaks
//! the experimental xx protocol instead of `zwp_input_method_v2`.
//!
//! Apps still use `zwp_text_input_v3`, so this always runs in text_input_v3 mode: the
//! commit serial is just the number of `done` events sent. Smithay owns the text input
//! side and calls the `ExternalInputMethod` hook registered here, whatever the input
//! method sends back goes to the focused text input.
//!
//! One input method per seat, like the zwp one. A second gets `unavailable`.
//! Sandboxed clients can't bind it.
//!
//! `perform_action` and `move_cursor` are ignored, since `zwp_text_input_v3` can't
//! carry them.
//!
//! Popups get their first configure right away instead of after the first commit, and are
//! drawn once the client acks one. The configure geometry ignores the monitor edges (we only
//! know the monitor at render time). The drawn position applies the positioner's flip and
//! slide against the monitor with the cursor, every frame.

use std::sync::{Arc, Mutex};

use smithay::desktop::Window;
use smithay::input::Seat;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ChangeCause as ZChangeCause, ContentHint as ZContentHint, ContentPurpose as ZContentPurpose,
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::{get_role, give_role};
use smithay::wayland::input_method::{ExternalInputMethod, InputMethodHandle, InputMethodSeat};
use smithay::wayland::text_input::{TextInputHandle, TextInputSeat};
use wayland_protocols_experimental::input_method::v1::server::xx_input_method_manager_v2::{
    self, XxInputMethodManagerV2,
};
use wayland_protocols_experimental::input_method::v1::server::xx_input_method_v1::{
    self, XxInputMethodV1,
};
use wayland_protocols_experimental::input_method::v1::server::xx_input_popup_positioner_v1::{
    self, XxInputPopupPositionerV1,
};
use wayland_protocols_experimental::input_method::v1::server::xx_input_popup_surface_v2::{
    self, XxInputPopupSurfaceV2,
};
use wayland_protocols_experimental::text_input::v3::server::xx_text_input_v3 as xx_ti;

use super::text_input::surface_rect;
use crate::desk::Desk;
use crate::feature::outputs::output_rect;
use crate::state::JffState;

/// The role of the popup surfaces.
const POPUP_ROLE: &str = "xx_input_popup_surface_v2";

/// The global, and the input method that currently owns the seat.
pub struct XxInputMethod {
    /// Only has to stay alive: it owns the global.
    #[allow(dead_code)]
    global: GlobalId,
    /// The input method that got the seat, until it goes away.
    pub(super) current: Option<Arc<Shared>>,
}

impl XxInputMethod {
    /// Create the global.
    pub fn new(display: &DisplayHandle) -> Self {
        // Whatever version the bindings were generated with.
        let version = <XxInputMethodManagerV2 as Resource>::interface().version;
        Self {
            global: display.create_global::<JffState, XxInputMethodManagerV2, ()>(version, ()),
            current: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Placement rules
// ---------------------------------------------------------------------------------------------

const ADJUST_SLIDE_X: u32 = 1;
const ADJUST_SLIDE_Y: u32 = 2;
const ADJUST_FLIP_X: u32 = 4;
const ADJUST_FLIP_Y: u32 = 8;

/// What a positioner asked for.
#[derive(Clone, Copy, Debug, Default)]
struct Rules {
    size: (i32, i32),
    /// Horizontal and vertical component of the anchor: -1 start edge, 0 centre, 1 end edge.
    anchor: (i8, i8),
    /// Same for the gravity.
    gravity: (i8, i8),
    adjust: u32,
    offset: (i32, i32),
}

/// `anchor` and `gravity` enum values (they share the numbering) as (horizontal, vertical).
fn edges(value: u32) -> (i8, i8) {
    match value {
        1 => (0, -1),
        2 => (0, 1),
        3 => (-1, 0),
        4 => (1, 0),
        5 => (-1, -1),
        6 => (-1, 1),
        7 => (1, -1),
        8 => (1, 1),
        _ => (0, 0),
    }
}

fn place_axis(low: i32, len: i32, anchor: i8, size: i32, gravity: i8, offset: i32) -> i32 {
    let point = match anchor {
        -1 => low,
        1 => low + len,
        _ => low + len / 2,
    };
    let start = match gravity {
        -1 => point - size,
        1 => point,
        _ => point - size / 2,
    };
    start + offset
}

/// Where the top-left of a popup goes for an anchor rectangle, kept inside `bounds` as far as the
/// rules allow (flip first, then slide, resizing is not done, the popup keeps its size).
fn place(
    rules: &Rules,
    anchor: Rectangle<i32, Logical>,
    bounds: Option<(i32, i32, i32, i32)>,
) -> Point<i32, Logical> {
    let (w, h) = rules.size;
    let mut x = place_axis(
        anchor.loc.x,
        anchor.size.w,
        rules.anchor.0,
        w,
        rules.gravity.0,
        rules.offset.0,
    );
    let mut y = place_axis(
        anchor.loc.y,
        anchor.size.h,
        rules.anchor.1,
        h,
        rules.gravity.1,
        rules.offset.1,
    );
    let Some((bx, by, bw, bh)) = bounds else {
        return (x, y).into();
    };
    if rules.adjust & ADJUST_FLIP_X != 0 && (x < bx || x + w > bx + bw) {
        let flipped = place_axis(
            anchor.loc.x,
            anchor.size.w,
            -rules.anchor.0,
            w,
            -rules.gravity.0,
            rules.offset.0,
        );
        if flipped >= bx && flipped + w <= bx + bw {
            x = flipped;
        }
    }
    if rules.adjust & ADJUST_FLIP_Y != 0 && (y < by || y + h > by + bh) {
        let flipped = place_axis(
            anchor.loc.y,
            anchor.size.h,
            -rules.anchor.1,
            h,
            -rules.gravity.1,
            rules.offset.1,
        );
        if flipped >= by && flipped + h <= by + bh {
            y = flipped;
        }
    }
    if rules.adjust & ADJUST_SLIDE_X != 0 {
        if x + w > bx + bw {
            x = bx + bw - w;
        }
        if x < bx {
            x = bx;
        }
    }
    if rules.adjust & ADJUST_SLIDE_Y != 0 {
        if y + h > by + bh {
            y = by + bh - h;
        }
        if y < by {
            y = by;
        }
    }
    (x, y).into()
}

// ---------------------------------------------------------------------------------------------
// Input method state
// ---------------------------------------------------------------------------------------------

/// A candidate window the input method made.
struct Popup {
    resource: XxInputPopupSurfaceV2,
    surface: WlSurface,
    rules: Rules,
    /// Serial of the last configure sequence sent.
    serial: u32,
    /// Serial of the last configure sequence the client acknowledged, 0 for none yet.
    acked: u32,
    /// Token of a `reposition` that the next configure sequence answers.
    token: Option<u32>,
}

#[derive(Default)]
pub(super) struct Inner {
    object: Option<XxInputMethodV1>,
    /// False for an input method that arrived second: nothing is sent to it.
    pub(super) available: bool,
    /// The number of `done` events sent, what `commit` serials are compared to.
    serial: u32,
    /// Between `activate` and `deactivate`.
    pub(super) active: bool,
    /// The surface of the text input that activated it.
    parent: Option<WlSurface>,
    /// The text cursor, in the coordinates of `parent`.
    cursor: Rectangle<i32, Logical>,
    popups: Vec<Popup>,
    /// The keyboard it bound with xx-keyboard-filter-v1, if any.
    pub(super) filter: Option<super::xx_keyboard_filter::Filter>,
}

impl Inner {
    fn done(&mut self) {
        if let Some(object) = &self.object {
            object.done();
        }
        self.serial += 1;
    }

    /// Start a configure sequence on `popup`. The caller ends it with `done`.
    fn configure(popup: &mut Popup, cursor: Rectangle<i32, Logical>) {
        // The anchor is described relative to the popup, which does not depend on where on the
        // screen the cursor is: unconstrained placement around an anchor at the origin.
        let origin = Rectangle::new((0, 0).into(), cursor.size);
        let pos = place(&popup.rules, origin, None);
        popup.serial += 1;
        popup.resource.start_configure(
            popup.rules.size.0.max(0) as u32,
            popup.rules.size.1.max(0) as u32,
            -pos.x,
            -pos.y,
            cursor.size.w.max(0) as u32,
            cursor.size.h.max(0) as u32,
            popup.serial,
        );
        if let Some(token) = popup.token.take() {
            popup.resource.repositioned(token);
        }
    }
}

/// Shared between the resource's dispatch and the hook Smithay calls.
#[derive(Default)]
pub(super) struct Shared {
    pub(super) inner: Mutex<Inner>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("xx_input_method::Shared")
            .finish_non_exhaustive()
    }
}

/// What Smithay's text input side calls.
#[derive(Debug)]
struct Sink(Arc<Shared>);

impl ExternalInputMethod for Sink {
    fn activate(&self, surface: &WlSurface) {
        let mut inner = self.0.inner.lock().unwrap();
        if !inner.available {
            return;
        }
        // `activate` resets the state and destroys the popups of the previous activation.
        inner.active = true;
        inner.parent = Some(surface.clone());
        inner.cursor = Rectangle::default();
        inner.popups.clear();
        if let Some(object) = &inner.object {
            object.activate();
        }
    }

    fn deactivate(&self) {
        let mut inner = self.0.inner.lock().unwrap();
        if !inner.available || !inner.active {
            return;
        }
        inner.active = false;
        inner.parent = None;
        inner.popups.clear();
        if let Some(filter) = inner.filter.as_mut() {
            filter.deactivate();
        }
        if let Some(object) = &inner.object {
            object.deactivate();
        }
        inner.done();
    }

    fn surrounding_text(&self, text: String, cursor: u32, anchor: u32) {
        let inner = self.0.inner.lock().unwrap();
        if inner.active {
            if let Some(object) = &inner.object {
                object.surrounding_text(text, cursor, anchor);
            }
        }
    }

    fn text_change_cause(&self, cause: ZChangeCause) {
        let inner = self.0.inner.lock().unwrap();
        if inner.active {
            if let Some(object) = &inner.object {
                let cause = xx_ti::ChangeCause::try_from(u32::from(cause))
                    .unwrap_or(xx_ti::ChangeCause::Other);
                object.text_change_cause(cause);
            }
        }
    }

    fn content_type(&self, hint: ZContentHint, purpose: ZContentPurpose) {
        let inner = self.0.inner.lock().unwrap();
        if inner.active {
            if let Some(object) = &inner.object {
                let hint = xx_ti::ContentHint::from_bits_truncate(hint.bits());
                let purpose = xx_ti::ContentPurpose::try_from(u32::from(purpose))
                    .unwrap_or(xx_ti::ContentPurpose::Normal);
                object.content_type(hint, purpose);
            }
        }
    }

    fn cursor_rectangle(&self, rect: Rectangle<i32, Logical>) {
        let mut inner = self.0.inner.lock().unwrap();
        if !inner.active {
            return;
        }
        inner.cursor = rect;
        // A configure sequence for every popup, the `done` of this commit ends it.
        for popup in &mut inner.popups {
            Inner::configure(popup, rect);
        }
    }

    fn done(&self) {
        let mut inner = self.0.inner.lock().unwrap();
        if inner.available && inner.active {
            inner.done();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------------------------

/// User data of an `xx_input_method_v1`.
pub struct ImData {
    shared: Arc<Shared>,
    text_input: Option<TextInputHandle>,
    handle: Option<InputMethodHandle>,
    /// What was registered on the seat, when this one got it.
    sink: Mutex<Option<Arc<dyn ExternalInputMethod>>>,
}

impl ImData {
    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

/// User data of an `xx_input_popup_positioner_v1`.
pub struct PositionerData(Mutex<Rules>);

/// User data of an `xx_input_popup_surface_v2`. `None` for the popup of an inert input method.
pub struct PopupData(Option<Arc<Shared>>);

impl GlobalDispatch<XxInputMethodManagerV2, ()> for JffState {
    // Sandboxed apps must not become an input method.
    fn can_view(client: Client, _: &()) -> bool {
        !crate::state::is_sandboxed(&client)
    }

    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XxInputMethodManagerV2>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<XxInputMethodManagerV2, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        _resource: &XxInputMethodManagerV2,
        request: xx_input_method_manager_v2::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        match request {
            xx_input_method_manager_v2::Request::GetInputMethod { seat, input_method } => {
                let handles = Seat::<JffState>::from_resource(&seat)
                    .map(|seat| (seat.text_input().clone(), seat.input_method().clone()));
                let shared = Arc::new(Shared::default());
                let object = data_init.init(
                    input_method,
                    ImData {
                        shared: shared.clone(),
                        text_input: handles.as_ref().map(|(text_input, _)| text_input.clone()),
                        handle: handles.as_ref().map(|(_, handle)| handle.clone()),
                        sink: Mutex::new(None),
                    },
                );
                shared.inner.lock().unwrap().object = Some(object.clone());

                // One input method per seat, `zwp_input_method_v2` ones included.
                let sink: Arc<dyn ExternalInputMethod> = Arc::new(Sink(shared.clone()));
                let owns_seat = handles
                    .as_ref()
                    .is_some_and(|(_, handle)| handle.set_external(sink.clone()));
                if !owns_seat {
                    object.unavailable();
                    return;
                }
                shared.inner.lock().unwrap().available = true;
                if let Some(data) = object.data::<ImData>() {
                    *data.sink.lock().unwrap() = Some(sink);
                }
                state.text_input.xx_input_method.current = Some(shared);
                // A text input that is already focused has to learn there is an input method now.
                if let Some((text_input, _)) = handles {
                    text_input.enter();
                }
            }
            xx_input_method_manager_v2::Request::GetPositioner { id } => {
                data_init.init(id, PositionerData(Mutex::new(Rules::default())));
            }
            // The input methods it made stay valid.
            _ => {}
        }
    }
}

impl Dispatch<XxInputMethodV1, ImData> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        resource: &XxInputMethodV1,
        request: xx_input_method_v1::Request,
        data: &ImData,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use xx_input_method_v1::Request;

        let (available, active, serial) = {
            let inner = data.shared.inner.lock().unwrap();
            (inner.available, inner.active, inner.serial)
        };

        // An inert input method drives nothing, but a new id must always get an object.
        if !available {
            if let Request::GetInputPopupSurface { id, .. } = request {
                data_init.init(id, PopupData(None));
            }
            return;
        }

        match request {
            Request::CommitString { text } => {
                if let Some(text_input) = &data.text_input {
                    text_input.with_active_text_input(|ti, _surface| {
                        ti.commit_string(Some(text.clone()));
                    });
                }
            }
            Request::SetPreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                if let Some(text_input) = &data.text_input {
                    text_input.with_active_text_input(|ti, _surface| {
                        ti.preedit_string(Some(text.clone()), cursor_begin, cursor_end);
                    });
                }
            }
            Request::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                if let Some(text_input) = &data.text_input {
                    text_input.with_active_text_input(|ti, _surface| {
                        ti.delete_surrounding_text(before_length, after_length);
                    });
                }
            }
            Request::Commit {
                serial: client_serial,
            } => {
                // A commit based on an outdated state is applied as normal by the protocol, but
                // zwp_text_input_v3 has no such thing: it is discarded.
                if let Some(text_input) = &data.text_input {
                    text_input.done(client_serial != serial);
                }
            }
            Request::GetInputPopupSurface {
                id,
                surface,
                positioner,
            } => {
                let popup = data_init.init(id, PopupData(Some(data.shared.clone())));
                if give_role(&surface, POPUP_ROLE).is_err()
                    && get_role(&surface) != Some(POPUP_ROLE)
                {
                    resource.post_error(
                        xx_input_method_v1::Error::SurfaceHasRole,
                        "surface already has a role",
                    );
                    return;
                }
                if !active {
                    resource.post_error(
                        xx_input_method_v1::Error::Inactive,
                        "input method is not active",
                    );
                    return;
                }
                let rules = positioner
                    .data::<PositionerData>()
                    .map(|data| *data.0.lock().unwrap())
                    .unwrap_or_default();
                if rules.size.0 <= 0 || rules.size.1 <= 0 {
                    positioner.post_error(
                        xx_input_popup_positioner_v1::Error::InvalidInput,
                        "positioner has no size",
                    );
                    return;
                }
                let mut inner = data.shared.inner.lock().unwrap();
                let cursor = inner.cursor;
                let mut popup = Popup {
                    resource: popup,
                    surface,
                    rules,
                    serial: 0,
                    acked: 0,
                    token: None,
                };
                // The first configure sequence, the popup is shown after the client replies.
                Inner::configure(&mut popup, cursor);
                inner.popups.push(popup);
                inner.done();
            }
            // `zwp_text_input_v3` has nothing that carries these.
            Request::PerformAction { .. } | Request::MoveCursor { .. } => {}
            // The object goes away in `destroyed`.
            _ => {}
        }
    }

    // Also runs when the client goes away without destroying it.
    fn destroyed(
        state: &mut JffState,
        _client: ClientId,
        _resource: &XxInputMethodV1,
        data: &ImData,
    ) {
        let sink = data.sink.lock().unwrap().take();
        let Some(sink) = sink else {
            return;
        };
        if let Some(handle) = &data.handle {
            handle.clear_external(&sink);
        }
        let pending = {
            let mut inner = data.shared.inner.lock().unwrap();
            inner.available = false;
            inner.active = false;
            inner.parent = None;
            inner.popups.clear();
            // `false`: the client may be going away, no `leave` can be sent to it.
            super::xx_keyboard_filter::release(&mut inner, false)
        };
        state.xx_keyboard_filter_forward_all(pending);
        state.sync_key_repeat();
        if state
            .text_input
            .xx_input_method
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &data.shared))
        {
            state.text_input.xx_input_method.current = None;
        }
        // Same as a `zwp_input_method_v2` leaving: the text inputs are told to leave.
        if let Some(text_input) = &data.text_input {
            text_input.leave();
        }
    }
}

impl Dispatch<XxInputPopupPositionerV1, PositionerData> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        resource: &XxInputPopupPositionerV1,
        request: xx_input_popup_positioner_v1::Request,
        data: &PositionerData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        use xx_input_popup_positioner_v1::Request;
        let mut rules = data.0.lock().unwrap();
        match request {
            Request::SetSize { width, height } => {
                if width == 0 || height == 0 {
                    resource.post_error(
                        xx_input_popup_positioner_v1::Error::InvalidInput,
                        "size must not be zero",
                    );
                    return;
                }
                rules.size = (
                    width.min(i32::MAX as u32) as i32,
                    height.min(i32::MAX as u32) as i32,
                );
            }
            Request::SetAnchor { anchor } => rules.anchor = edges(u32::from(anchor)),
            Request::SetGravity { gravity } => rules.gravity = edges(u32::from(gravity)),
            Request::SetConstraintAdjustment {
                constraint_adjustment,
            } => {
                rules.adjust = u32::from(constraint_adjustment);
            }
            Request::SetOffset { x, y } => rules.offset = (x, y),
            // Placement is recomputed every frame, so every popup is reactive.
            _ => {}
        }
    }
}

impl Dispatch<XxInputPopupSurfaceV2, PopupData> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        resource: &XxInputPopupSurfaceV2,
        request: xx_input_popup_surface_v2::Request,
        data: &PopupData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        use xx_input_popup_surface_v2::Request;
        let Some(shared) = &data.0 else {
            return;
        };
        let mut inner = shared.inner.lock().unwrap();
        let cursor = inner.cursor;
        match request {
            Request::AckConfigure { serial } => {
                let Some(popup) = inner.popups.iter_mut().find(|p| p.resource == *resource) else {
                    return;
                };
                if serial == 0 || serial > popup.serial || serial <= popup.acked {
                    resource.post_error(
                        xx_input_popup_surface_v2::Error::InvalidSerial,
                        "serial was never issued or already acknowledged",
                    );
                    return;
                }
                popup.acked = serial;
            }
            Request::Reposition { positioner, token } => {
                let Some(popup) = inner.popups.iter_mut().find(|p| p.resource == *resource) else {
                    return;
                };
                if let Some(rules) = positioner
                    .data::<PositionerData>()
                    .map(|d| *d.0.lock().unwrap())
                {
                    if rules.size.0 > 0 && rules.size.1 > 0 {
                        popup.rules = rules;
                    }
                }
                popup.token = Some(token);
                Inner::configure(popup, cursor);
                inner.done();
            }
            Request::Destroy => {
                inner.popups.retain(|p| p.resource != *resource);
            }
            _ => {}
        }
    }

    fn destroyed(
        _state: &mut JffState,
        _client: ClientId,
        resource: &XxInputPopupSurfaceV2,
        data: &PopupData,
    ) {
        if let Some(shared) = &data.0 {
            shared
                .inner
                .lock()
                .unwrap()
                .popups
                .retain(|p| p.resource != *resource);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

/// The text cursor of the active input-method session, in desktop coordinates.
pub fn caret(
    xx: &XxInputMethod,
    desk: &Desk<Window>,
    outputs: &[Output],
) -> Option<Rectangle<i32, Logical>> {
    let shared = xx.current.as_ref()?;
    let inner = shared.inner.lock().unwrap();
    if !inner.active {
        return None;
    }
    let parent_rect = surface_rect(desk, outputs, inner.parent.as_ref()?)?;
    Some(Rectangle::new(
        parent_rect.loc + inner.cursor.loc,
        inner.cursor.size,
    ))
}

/// The popups of the input method, and where their top-left goes, in desktop coordinates. Only
/// popups the client acknowledged a configure sequence of are included.
pub fn place_popups(
    xx: &XxInputMethod,
    desk: &Desk<Window>,
    outputs: &[Output],
) -> Vec<(WlSurface, Point<i32, Logical>)> {
    let Some(shared) = &xx.current else {
        return Vec::new();
    };
    let inner = shared.inner.lock().unwrap();
    if !inner.active {
        return Vec::new();
    }
    let Some(parent) = inner.parent.as_ref() else {
        return Vec::new();
    };
    let Some(parent_rect) = surface_rect(desk, outputs, parent) else {
        return Vec::new();
    };
    // The cursor rect is in the parent surface's coordinates.
    let anchor = Rectangle::new(parent_rect.loc + inner.cursor.loc, inner.cursor.size);
    let bounds = outputs.iter().map(output_rect).find(|rect| {
        crate::primitives::layout::contains(*rect, (anchor.loc.x as f64, anchor.loc.y as f64))
    });
    inner
        .popups
        .iter()
        .filter(|popup| popup.acked > 0 && popup.surface.is_alive())
        .map(|popup| (popup.surface.clone(), place(&popup.rules, anchor, bounds)))
        .collect()
}
