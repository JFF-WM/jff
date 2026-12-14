//! Picture-in-picture windows (xx-pip-v1: `xx_pip_shell_v1`, `xx_pip_v1`, what browsers speak),
//! an `xdg_surface` role.
//!
//! A pip is always on top of the windows, on every workspace, and never has the keyboard. It
//! first shows at the bottom right of the monitor the pointer is on and may be moved and resized
//! by the user (`xx_pip_v1.move` and `resize`). Its size is at most half of the monitor.
//!
//! Stock Smithay posts a protocol error for `ack_configure` and `set_window_geometry` on an
//! `xdg_surface` that is neither a toplevel nor a popup, so jff runs on a Smithay that asks the
//! compositor first (`XdgShellHandler::is_extension_role`, `ack_extension_configure`).
//!
//! Every pip goes through the states of [`Phase`]: `Pending` after `get_pip`, `Configuring`
//! once its first configure is sent, `Acked` when the client answered it, `Mapped` with the
//! first buffer. A commit without a buffer unmaps it and it is `Pending` again.
//!
//! The position of a pip is in the shared desktop space and is that of its window geometry
//! (`xdg_surface.set_window_geometry`, the whole surface when none was set).

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::utils::{bbox_from_surface_tree, under_from_surface_tree};
use smithay::desktop::WindowSurfaceType;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_surface::XdgSurface;
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::utils::{Logical, Physical, Point, Scale, Serial, SERIAL_COUNTER};
use smithay::wayland::compositor::{give_role, with_states, BufferAssignment, SurfaceAttributes};
use smithay::wayland::shell::xdg::{SurfaceCachedState, XdgSurfaceUserData};

use super::layer_shell::is_mapped;
use super::xx_pip_bindings::server::xx_pip_shell_v1::{self, XxPipShellV1};
use super::xx_pip_bindings::server::xx_pip_v1::{self, XxPipV1};
use crate::feature::outputs::output_rect;
use crate::primitives::geom::{self, Edges, Pos, Size};
use crate::primitives::layout::{self, Rect};
use crate::primitives::pip;
use crate::render::effects::gamut;
use crate::render::elements::JffElement;
use crate::state::JffState;

/// The role of the `wl_surface` of an xx-pip-v1 pip.
pub const XX_PIP_ROLE: &str = "xx_pip_v1";

/// Whether `role` is the role of a pip.
pub fn is_pip_role(role: &str) -> bool {
    role == XX_PIP_ROLE
}

/// Configures that were sent and not answered yet are remembered up to this many.
const MAX_IN_FLIGHT: usize = 16;

/// Where a pip is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// After `get_pip`, waiting for the first commit without a buffer.
    Pending,
    /// The first configure (with this serial) is sent, waiting for the `ack_configure`.
    Configuring(Serial),
    /// Acknowledged, a buffer may be attached.
    Acked,
    /// Has a buffer and is on screen.
    Mapped,
}

/// A resize of the user under way. The position follows each commit (`anchored_pos`).
#[derive(Clone, Copy, Debug)]
pub struct PipResize {
    pub edges: Edges,
    pub initial_pos: Pos,
    pub initial_size: Size,
    /// The size the client was last asked for.
    pub requested: Size,
}

/// The protocol object of a pip.
pub enum PipObject {
    Xx(XxPipV1),
}

impl PipObject {
    fn configure_bounds(&self, width: i32, height: i32) {
        match self {
            Self::Xx(object) => object.configure_bounds(width, height),
        }
    }

    fn configure_size(&self, width: i32, height: i32) {
        match self {
            Self::Xx(object) => object.configure_size(width, height),
        }
    }

    fn invalid_origin(&self, message: &str) {
        match self {
            Self::Xx(object) => object.post_error(xx_pip_v1::Error::InvalidOrigin, message),
        }
    }

    fn invalid_resize_edge(&self, message: &str) {
        match self {
            Self::Xx(object) => object.post_error(xx_pip_v1::Error::InvalidResizeEdge, message),
        }
    }
}

/// One pip object.
#[allow(dead_code)]
pub struct Pip {
    pub surface: WlSurface,
    resource: PipObject,
    xdg: XdgSurface,
    phase: Phase,
    /// Serials of configures the client has not answered yet.
    in_flight: Vec<Serial>,
    app_id: Option<String>,
    origin: Option<Weak<WlSurface>>,
    origin_rect: Option<(i32, i32, i32, i32)>,
    /// Top left of the window geometry in the desktop space.
    pos: Pos,
    /// Size of the window geometry.
    size: Size,
    /// Where the window geometry starts inside the surface.
    geo_loc: Pos,
    /// The monitor the pip is on: its bounds come from it.
    area: Rect,
    resize: Option<PipResize>,
    /// The size last suggested for a buffer that came before the bounds were known.
    size_hint: Option<Size>,
}

impl Pip {
    pub fn is_mapped(&self) -> bool {
        self.phase == Phase::Mapped
    }

    /// What the pip covers in the desktop space.
    pub fn rect(&self) -> Rect {
        (self.pos.0, self.pos.1, self.size.0, self.size.1)
    }

    /// Where the origin of the surface is in the desktop space.
    pub fn draw_origin(&self) -> Pos {
        (self.pos.0 - self.geo_loc.0, self.pos.1 - self.geo_loc.1)
    }

    /// Send `configure_size` (and `configure_bounds` when given), then `xdg_surface.configure`.
    fn send_configure(&mut self, bounds: Option<Size>, size: Size) -> Serial {
        if let Some(bounds) = bounds {
            self.resource.configure_bounds(bounds.0, bounds.1);
        }
        self.resource.configure_size(size.0, size.1);
        let serial = SERIAL_COUNTER.next_serial();
        self.xdg.configure(serial.into());
        self.in_flight.push(serial);
        if self.in_flight.len() > MAX_IN_FLIGHT {
            self.in_flight.remove(0);
        }
        serial
    }

    /// Back to the state right after `get_pip`.
    fn reset(&mut self) {
        self.phase = Phase::Pending;
        self.in_flight.clear();
        self.app_id = None;
        self.origin = None;
        self.origin_rect = None;
        self.resize = None;
        self.size_hint = None;
    }
}

/// The `xx_pip_shell_v1` global and every pip, bottom to top.
pub struct XdgPip {
    _xx_global: GlobalId,
    pips: Vec<Pip>,
}

/// Why a pip could not be made on an `xdg_surface`.
enum SetupError {
    /// The `wl_surface` has another role.
    Role,
    /// The `wl_surface` has a buffer attached or committed.
    AlreadyConstructed,
}

impl XdgPip {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            _xx_global: display.create_global::<JffState, XxPipShellV1, ()>(1, ()),
            pips: Vec::new(),
        }
    }

    /// Make a pip of `object` on `xdg_surface`, giving its `wl_surface` the `role` of the protocol.
    fn add(
        &mut self,
        object: PipObject,
        xdg_surface: XdgSurface,
        surface: WlSurface,
        role: &'static str,
    ) -> Result<(), SetupError> {
        if give_role(&surface, role).is_err() {
            return Err(SetupError::Role);
        }
        if has_buffer(&surface) {
            return Err(SetupError::AlreadyConstructed);
        }
        if let Some(data) = xdg_surface.data::<XdgSurfaceUserData>() {
            data.set_has_active_role(true);
        }
        self.pips.push(Pip {
            surface,
            resource: object,
            xdg: xdg_surface,
            phase: Phase::Pending,
            in_flight: Vec::new(),
            app_id: None,
            origin: None,
            origin_rect: None,
            pos: (0, 0),
            size: (0, 0),
            geo_loc: (0, 0),
            area: (0, 0, 0, 0),
            resize: None,
            size_hint: None,
        });
        Ok(())
    }

    fn index_of(&self, surface: &WlSurface) -> Option<usize> {
        self.pips.iter().position(|pip| pip.surface == *surface)
    }

    pub fn find(&self, surface: &WlSurface) -> Option<&Pip> {
        self.pips.iter().find(|pip| pip.surface == *surface)
    }

    pub fn find_mut(&mut self, surface: &WlSurface) -> Option<&mut Pip> {
        self.pips.iter_mut().find(|pip| pip.surface == *surface)
    }

    /// Whether `surface` is the surface of a pip.
    pub fn is_pip(&self, surface: &WlSurface) -> bool {
        self.index_of(surface).is_some()
    }

    pub fn is_mapped(&self, surface: &WlSurface) -> bool {
        self.find(surface).is_some_and(Pip::is_mapped)
    }

    /// Whether any pip is on screen.
    pub fn any_mapped(&self) -> bool {
        self.pips.iter().any(Pip::is_mapped)
    }

    /// The surfaces of the pips on screen that touch `rect`.
    pub fn surfaces_on(&self, rect: Rect) -> Vec<WlSurface> {
        self.pips
            .iter()
            .filter(|pip| pip.is_mapped() && layout::intersects(pip.rect(), rect))
            .map(|pip| pip.surface.clone())
            .collect()
    }

    /// The client answered the configure with `serial`. False when jff sent none like it.
    pub fn ack(&mut self, surface: &WlSurface, serial: Serial) -> bool {
        let Some(pip) = self.find_mut(surface) else {
            return false;
        };
        let Some(at) = pip.in_flight.iter().position(|sent| *sent == serial) else {
            tracing::debug!("pip: ack of {serial:?} matches no configure in flight");
            return false;
        };
        tracing::debug!("pip: ack of {serial:?} in {:?}", pip.phase);
        pip.in_flight.drain(..=at);
        if pip.phase == Phase::Configuring(serial) {
            pip.phase = Phase::Acked;
        }
        true
    }

    /// The user let go of a resize.
    pub fn end_resize(&mut self, surface: &WlSurface) {
        if let Some(pip) = self.find_mut(surface) {
            pip.resize = None;
        }
    }
}

/// What the edges of a resize request ask for.
enum EdgeRequest {
    /// `none`: nothing to resize.
    None,
    Edges(Edges),
    /// A value the protocol does not have.
    Invalid,
}

/// The edges of a resize an xx-pip-v1 client asked for.
fn xx_edges(edges: WEnum<xx_pip_v1::ResizeEdge>) -> EdgeRequest {
    use xx_pip_v1::ResizeEdge as E;
    match edges {
        WEnum::Value(E::None) => EdgeRequest::None,
        WEnum::Value(edge) => EdgeRequest::Edges(Edges {
            left: matches!(edge, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edge, E::Right | E::TopRight | E::BottomRight),
            top: matches!(edge, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edge, E::Bottom | E::BottomLeft | E::BottomRight),
        }),
        WEnum::Unknown(_) => EdgeRequest::Invalid,
    }
}

/// Whether the client attached a buffer: one is shown, or one is waiting for the commit.
fn has_buffer(surface: &WlSurface) -> bool {
    is_mapped(surface)
        || with_states(surface, |states| {
            matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            )
        })
}

/// Where the window geometry starts in the surface and how big it is, as committed. A surface
/// with no `set_window_geometry` is its whole self.
fn committed_geometry(surface: &WlSurface) -> (Pos, Size) {
    let geometry = with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
    });
    let (loc, size) = match geometry {
        Some(geo) => ((geo.loc.x, geo.loc.y), (geo.size.w, geo.size.h)),
        None => {
            let bbox = bbox_from_surface_tree(surface, (0, 0));
            ((bbox.loc.x, bbox.loc.y), (bbox.size.w, bbox.size.h))
        }
    };
    (loc, (size.0.max(1), size.1.max(1)))
}

/// What the pip data of a pip object points at.
pub struct PipData {
    /// `None` for an object made on an `xdg_surface` that is not Smithay's: it does nothing.
    surface: Option<WlSurface>,
}

/// A request of a pip object.
enum PipRequest {
    SetAppId(String),
    SetOrigin(WlSurface),
    SetOriginRect(i32, i32, i32, i32),
    Move(u32),
    Resize(u32, EdgeRequest),
}

/// The `wl_surface` of an `xdg_surface` of this shell, `None` for one that is not.
fn xdg_surface_root(xdg_surface: &XdgSurface) -> Option<WlSurface> {
    xdg_surface
        .data::<XdgSurfaceUserData>()
        .map(|data| data.wl_surface().clone())
}

/// Handle a request of the pip object `object` of `surface`.
fn pip_request(state: &mut JffState, object: &PipObject, surface: &WlSurface, request: PipRequest) {
    match request {
        PipRequest::SetAppId(app_id) => {
            if let Some(pip) = state.xdg_pip.find_mut(surface) {
                pip.app_id = Some(app_id);
            }
        }
        PipRequest::SetOrigin(origin) => {
            if origin == *surface {
                object.invalid_origin("the origin is the pip surface itself");
                return;
            }
            if let Some(pip) = state.xdg_pip.find_mut(surface) {
                pip.origin = Some(origin.downgrade());
            }
        }
        PipRequest::SetOriginRect(x, y, width, height) => {
            if let Some(pip) = state.xdg_pip.find_mut(surface) {
                pip.origin_rect = Some((x, y, width, height));
            }
        }
        PipRequest::Move(serial) => {
            state.pip_start_grab(surface, Serial::from(serial), None);
        }
        PipRequest::Resize(serial, edges) => match edges {
            EdgeRequest::None => {}
            EdgeRequest::Edges(edges) => {
                state.pip_start_grab(surface, Serial::from(serial), Some(edges));
            }
            EdgeRequest::Invalid => object.invalid_resize_edge("invalid resize edge"),
        },
    }
}

/// A pip object was destroyed: the pip is gone.
fn pip_destroyed(state: &mut JffState, data: &PipData) {
    let Some(at) = data
        .surface
        .as_ref()
        .and_then(|surface| state.xdg_pip.index_of(surface))
    else {
        return;
    };
    let pip = state.xdg_pip.pips.remove(at);
    // The `xdg_surface` may be gone already (the client disconnected).
    if let Some(xdg) = pip.xdg.data::<XdgSurfaceUserData>() {
        xdg.set_has_active_role(false);
    }
    state.queue_redraw_all();
}

impl GlobalDispatch<XxPipShellV1, ()> for JffState {
    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        client: &Client,
        resource: New<XxPipShellV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        tracing::info!("xx-pip: manager bound by {:?}", client.id());
        data_init.init(resource, ());
    }
}

impl Dispatch<XxPipShellV1, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &XxPipShellV1,
        request: xx_pip_shell_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        match request {
            xx_pip_shell_v1::Request::GetPip { id, xdg_surface } => {
                let Some(surface) = xdg_surface_root(&xdg_surface) else {
                    // Not a surface of this shell: nothing to build on, the object stays inert.
                    data_init.init(id, PipData { surface: None });
                    return;
                };
                let object = data_init.init(
                    id,
                    PipData {
                        surface: Some(surface.clone()),
                    },
                );
                let added =
                    state
                        .xdg_pip
                        .add(PipObject::Xx(object), xdg_surface, surface, XX_PIP_ROLE);
                match added {
                    Ok(()) => {}
                    Err(SetupError::Role) => resource.post_error(
                        xx_pip_shell_v1::Error::Role,
                        "the wl_surface already has another role",
                    ),
                    Err(SetupError::AlreadyConstructed) => resource.post_error(
                        xx_pip_shell_v1::Error::AlreadyConstructed,
                        "the wl_surface has a buffer attached or committed",
                    ),
                }
            }
            xx_pip_shell_v1::Request::Destroy => {}
        }
    }
}

impl Dispatch<XxPipV1, PipData> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &XxPipV1,
        request: xx_pip_v1::Request,
        data: &PipData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        let Some(surface) = &data.surface else {
            return;
        };
        let request = match request {
            xx_pip_v1::Request::Destroy => return,
            xx_pip_v1::Request::SetAppId { app_id } => PipRequest::SetAppId(app_id),
            xx_pip_v1::Request::SetOrigin { origin } => PipRequest::SetOrigin(origin),
            xx_pip_v1::Request::SetOriginRect {
                x,
                y,
                width,
                height,
            } => PipRequest::SetOriginRect(x, y, width as i32, height as i32),
            xx_pip_v1::Request::Move { seat: _, serial } => PipRequest::Move(serial),
            xx_pip_v1::Request::Resize {
                seat: _,
                serial,
                edges,
            } => PipRequest::Resize(serial, xx_edges(edges)),
        };
        pip_request(state, &PipObject::Xx(resource.clone()), surface, request);
    }

    fn destroyed(state: &mut JffState, _client: ClientId, _resource: &XxPipV1, data: &PipData) {
        pip_destroyed(state, data);
    }
}

impl JffState {
    /// A commit of the surface tree rooted at `root`, which is a pip: move it along its states.
    pub fn pip_commit(&mut self, root: &WlSurface) {
        let Some(at) = self.xdg_pip.index_of(root) else {
            return;
        };
        let buffer = is_mapped(root);
        let phase = self.xdg_pip.pips[at].phase;
        // A browser's xx-pip-v1 pip may commit its first buffer before it has read the configure,
        // even with its very first commit: for it a buffer is taken as the answer to the first
        // configure, which is sent first when it was not yet, and the ack that follows is still
        // accepted.
        tracing::debug!("pip: commit in {phase:?}, buffer {buffer}");
        match phase {
            Phase::Pending if buffer => {
                self.pip_first_commit(at);
                if matches!(self.xdg_pip.pips[at].phase, Phase::Configuring(_)) {
                    self.pip_map(at);
                }
            }
            Phase::Configuring(_) if buffer => self.pip_map(at),
            Phase::Pending => self.pip_first_commit(at),
            Phase::Configuring(_) => {}
            Phase::Acked if buffer => self.pip_map(at),
            Phase::Acked => {}
            Phase::Mapped if buffer => self.pip_mapped_commit(at),
            Phase::Mapped => self.pip_unmap(at),
        }
    }

    /// The first commit asks to show the pip: an xx-pip-v1 pip has no input serial to give.
    fn pip_first_commit(&mut self, at: usize) {
        let area = self.rect_at_pointer();
        let bounds = pip::bounds((area.2, area.3));
        let pip = &mut self.xdg_pip.pips[at];
        pip.area = area;
        let serial = pip.send_configure(Some(bounds), (0, 0));
        pip.phase = Phase::Configuring(serial);
    }

    /// The first buffer after the ack: the pip shows at the bottom right of its monitor.
    fn pip_map(&mut self, at: usize) {
        let surface = self.xdg_pip.pips[at].surface.clone();
        let (geo_loc, size) = committed_geometry(&surface);
        let area = self.xdg_pip.pips[at].area;
        let bounds = pip::bounds((area.2, area.3));
        if geom::overflows(size, bounds) {
            // Firefox ignores the bounds and commits once: map it, and suggest a size that fits.
            let pip = &mut self.xdg_pip.pips[at];
            let fitted = pip::fit_to_bounds(size, bounds);
            tracing::warn!(
                "pip: surface {size:?} is over the bounds {bounds:?}, suggesting {fitted:?}"
            );
            if pip.size_hint != Some(fitted) {
                pip.size_hint = Some(fitted);
                pip.send_configure(None, fitted);
            }
        }
        let pos = pip::keep_inside(pip::start_pos(area, size, pip::MARGIN), size, area, 0);
        let pip = &mut self.xdg_pip.pips[at];
        pip.geo_loc = geo_loc;
        pip.size = size;
        pip.pos = pos;
        pip.phase = Phase::Mapped;
        if let Some(output) = self.outputs.iter().find(|o| output_rect(o) == area) {
            output.enter(&surface);
        }
        self.queue_redraw_all();
    }

    /// A subsurface of the pip drew a new size: Firefox resizes its video there, not on the root.
    pub fn pip_tree_commit(&mut self, root: &WlSurface) {
        let Some(at) = self.xdg_pip.index_of(root) else {
            return;
        };
        if !self.xdg_pip.pips[at].is_mapped() {
            return;
        }
        let (geo_loc, size) = committed_geometry(root);
        let pip = &self.xdg_pip.pips[at];
        if pip.size != size || pip.geo_loc != geo_loc {
            self.pip_mapped_commit(at);
        }
    }

    /// A commit of a pip that is on screen: its size may have changed.
    fn pip_mapped_commit(&mut self, at: usize) {
        let surface = self.xdg_pip.pips[at].surface.clone();
        let (geo_loc, size) = committed_geometry(&surface);
        let pip = &mut self.xdg_pip.pips[at];
        let before = pip.size;
        pip.geo_loc = geo_loc;
        pip.size = size;
        if let Some(resize) = pip.resize {
            pip.pos =
                geom::anchored_pos(resize.initial_pos, resize.initial_size, size, resize.edges);
        } else if size != before {
            pip.pos = pip::keep_inside(pip.pos, size, pip.area, 0);
        }
        self.queue_redraw_all();
    }

    /// A null buffer: the pip is gone from the screen and as it was after `get_pip`.
    fn pip_unmap(&mut self, at: usize) {
        self.xdg_pip.pips[at].reset();
        self.queue_redraw_all();
    }

    /// The user began to move (`edges` is `None`) or resize the pip of `surface`.
    pub fn pip_start_grab(&mut self, surface: &WlSurface, serial: Serial, edges: Option<Edges>) {
        if !self.xdg_pip.is_mapped(surface) {
            return;
        }
        let Some(start_data) = self.interactive_start_for(surface, serial) else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(pip) = self.xdg_pip.find_mut(surface) else {
            return;
        };
        let (pos, size) = (pip.pos, pip.size);
        pip.resize = edges.map(|edges| PipResize {
            edges,
            initial_pos: pos,
            initial_size: size,
            requested: size,
        });
        let grab = crate::input::grabs::pip::PipGrab::new(start_data, surface.clone(), edges, pos);
        pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
        // A finger that started this belongs to the grab now, not to the client.
        self.touch_taken_by_grab(serial);
    }

    /// The pip of `surface` is dragged to `wanted`, with the pointer at `pointer`. It stays on
    /// a monitor, and takes the bounds of the one the pointer is on.
    pub fn pip_drag_to(&mut self, surface: &WlSurface, wanted: Pos, pointer: Point<f64, Logical>) {
        let under = self
            .output_rects()
            .into_iter()
            .find(|rect| layout::contains(*rect, (pointer.x, pointer.y)));
        let Some(pip) = self.xdg_pip.find_mut(surface) else {
            return;
        };
        if let Some(area) = under.filter(|area| *area != pip.area) {
            pip.area = area;
            let size = pip.size;
            pip.send_configure(Some(pip::bounds((area.2, area.3))), size);
        }
        pip.pos = pip::keep_inside(wanted, pip.size, pip.area, 0);
        self.queue_redraw_all();
    }

    /// The pointer of a resize is `delta` away from where it began: ask the client for the
    /// size that makes, when it is a new one.
    pub fn pip_resize_to(&mut self, surface: &WlSurface, delta: (i32, i32)) {
        let Some(pip) = self.xdg_pip.find_mut(surface) else {
            return;
        };
        let Some(mut resize) = pip.resize else {
            return;
        };
        let bounds = pip::bounds((pip.area.2, pip.area.3));
        let (_, size) = pip::resized(
            resize.initial_pos,
            resize.initial_size,
            delta,
            resize.edges,
            bounds,
        );
        if size == resize.requested {
            return;
        }
        resize.requested = size;
        pip.resize = Some(resize);
        pip.send_configure(None, size);
    }

    /// What is on top of a pip at `pos`: the surface that gets the pointer and where its origin
    /// is, in the desktop space.
    pub fn pip_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        for pip in self.xdg_pip.pips.iter().rev().filter(|pip| pip.is_mapped()) {
            if !layout::contains(pip.rect(), (pos.x, pos.y)) {
                continue;
            }
            let (x, y) = pip.draw_origin();
            let origin: Point<i32, Logical> = (x, y).into();
            let local = pos - origin.to_f64();
            if let Some((surface, loc)) =
                under_from_surface_tree(&pip.surface, local, (0, 0), WindowSurfaceType::ALL)
            {
                return Some((surface, (loc + origin).to_f64()));
            }
        }
        None
    }
}

/// Render elements of the pips that touch the monitor `rect` (placed at `origin`), front to
/// back.
pub fn pip_elements(
    renderer: &mut GlesRenderer,
    pips: &XdgPip,
    rect: Rect,
    origin: Point<i32, Logical>,
    scale: Scale<f64>,
) -> Vec<JffElement> {
    let mut out: Vec<JffElement> = Vec::new();
    for pip in pips.pips.iter().rev().filter(|pip| pip.is_mapped()) {
        if !layout::intersects(pip.rect(), rect) {
            continue;
        }
        let (x, y) = pip.draw_origin();
        let at: Point<i32, Logical> = (x - origin.x, y - origin.y).into();
        let loc: Point<i32, Physical> = at.to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                &pip.surface,
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            );
        gamut::wrap_surfaces(&mut *renderer, &pip.surface, elements, &mut out);
    }
    out
}
