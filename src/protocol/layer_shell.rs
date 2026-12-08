//! Layer-shell (`wlr-layer-shell`): panels, bars, launchers, wallpapers, notification popups.
//!
//! Layer surfaces belong to one monitor and live in that monitor's `LayerMap` (Smithay does the
//! anchoring, margins, and exclusive-zone arithmetic). Four layers, drawn back to front:
//!
//! `Background` and `Bottom` are behind every window (wallpapers, desktop widgets). `Top` and
//! `Overlay` are in front of every window (bars, launchers, notifications, lock screens).
//!
//! What this module adds on top of the map:
//!
//! The protocol handler (map, configure, unmap surfaces), drawing (`layer_elements`) and frame
//! callbacks, pointer hit-testing (`JffState::under`) so clicks and hover reach panels, keyboard
//! focus for surfaces that ask for it (launchers: `exclusive`, clickable bars: `on_demand`),
//! exclusive zones, so a maximized window stops at a panel instead of covering it, and popups of
//! layer surfaces (menus of a bar) are kept on the monitor.

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, LayerSurface,
    PopupKind, PopupManager, Window, WindowSurfaceType,
};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
    WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{PopupSurface, ToplevelCachedState};

use crate::config;
use crate::desk::Desk;
use crate::feature::outputs::output_rect;
use crate::primitives::alpha;
use crate::primitives::geom;
use crate::primitives::layout::{self, Rect};
use crate::render::effects::background_effect::{
    blur_bounds, popup_elements, render_for_surface_zoomed, visible_rect,
};
use crate::render::effects::framebuffer_effect::WallpaperSnapshot;
use crate::render::effects::gamut;
use crate::render::effects::rounded::Rounding;
use crate::render::effects::surface_alpha::window_multiplier;
use crate::render::elements::JffElement;
use crate::state::JffState;

/// Layers drawn (and hit-tested) in front of windows, topmost first.
pub const ABOVE_WINDOWS: [Layer; 2] = [Layer::Overlay, Layer::Top];
/// What stays in front of a fullscreen window: only the overlay layer (lock screens,
/// notifications that really must show). The top layer is covered.
pub const OVERLAY_ONLY: [Layer; 1] = [Layer::Overlay];

/// Whether the client acknowledged the Fullscreen state and committed it. This is the state
/// of the newest configure the client acked, not the pending one: a window that was only asked
/// to go fullscreen (`with_pending_state`) has not shown it yet.
fn fullscreen_committed(wl_surface: &WlSurface) -> bool {
    with_states(wl_surface, |states| {
        let mut cached = states.cached_state.get::<ToplevelCachedState>();
        cached
            .current()
            .last_acked
            .as_ref()
            .is_some_and(|configure| {
                configure
                    .state
                    .states
                    .contains(xdg_toplevel::State::Fullscreen)
            })
    })
}

/// Like [`fullscreen_committed`], and a maximized window counts too when `maximize-fill` draws it
/// flush (no border, square corners). Only for what may go to the primary plane.
fn flush_committed(wl_surface: &WlSurface) -> bool {
    let fill = crate::render::effects::rounded::maximize_fill();
    with_states(wl_surface, |states| {
        let mut cached = states.cached_state.get::<ToplevelCachedState>();
        cached
            .current()
            .last_acked
            .as_ref()
            .is_some_and(|configure| {
                let acked = &configure.state.states;
                acked.contains(xdg_toplevel::State::Fullscreen)
                    || (fill && acked.contains(xdg_toplevel::State::Maximized))
            })
    })
}

/// [`fullscreen_covers`] and [`flush_covers`]: the topmost window is exactly the monitor, opaque,
/// and `committed` says its acked state qualifies.
fn covers_with(desk: &Desk<Window>, rect: Rect, committed: fn(&WlSurface) -> bool) -> bool {
    let Some(entry) = desk.top_down().find(|entry| {
        let size = entry.window.geometry().size;
        layout::intersects((entry.pos.0, entry.pos.1, size.w, size.h), rect)
    }) else {
        return false;
    };
    let size = entry.window.geometry().size;
    if (entry.pos.0, entry.pos.1, size.w, size.h) != rect {
        return false;
    }
    alpha::is_opaque(window_multiplier(&entry.window))
        && entry.opacity >= 1.0
        && entry
            .window
            .toplevel()
            .is_some_and(|toplevel| committed(toplevel.wl_surface()))
}

/// Whether the topmost window on the monitor at `rect` is fullscreen *and* its committed
/// geometry is exactly the monitor. Only then does it hide everything behind it, so the render
/// path can leave those elements out and let `DrmCompositor` put the window's buffer straight on
/// the primary plane (direct scanout). Fullscreen is read from the acked and committed state,
/// not the pending one, so a window that was asked to go fullscreen but has not acked yet does
/// not count, whatever its size. A window that was asked and still has its old size doesn't
/// count either: the windows behind it are still visible. Neither does a window
/// its client faded (wp_alpha_modifier_v1) or a `window-rule` gave an `opacity`: what is behind
/// shows through, so the compositor has to blend it.
pub fn fullscreen_covers(desk: &Desk<Window>, rect: Rect) -> bool {
    covers_with(desk, rect, fullscreen_committed)
}

/// Whether a window that is drawn flush covers the monitor at `rect` exactly and opaquely: a
/// fullscreen one, or a maximized one with `maximize-fill` where no panel keeps room free. Its
/// buffer may go to the primary plane (see the SDR frame flags in `app/tty/render.rs`). Unlike
/// `fullscreen_covers` it says nothing about VRR, tearing, content type or HDR.
pub fn flush_covers(desk: &Desk<Window>, rect: Rect) -> bool {
    covers_with(desk, rect, flush_committed)
}

/// The surface of the fullscreen window covering the monitor at `rect` (see `fullscreen_covers`), `None` without one and for windows that are not xdg toplevels.
pub fn fullscreen_surface(desk: &Desk<Window>, rect: Rect) -> Option<WlSurface> {
    if !fullscreen_covers(desk, rect) {
        return None;
    }
    let entry = desk.top_down().find(|entry| {
        let size = entry.window.geometry().size;
        layout::intersects((entry.pos.0, entry.pos.1, size.w, size.h), rect)
    })?;
    entry
        .window
        .toplevel()
        .map(|toplevel| toplevel.wl_surface().clone())
}

/// What the fullscreen window covering the monitor at `rect` (see `fullscreen_covers`) says its
/// content is (wp_content_type_v1, or a `content-type` window rule). `None` without a covering
/// window, and for windows that never set a content type, like X11 ones, unless a rule says it
/// for them.
pub fn fullscreen_content(
    desk: &Desk<Window>,
    rect: Rect,
) -> Option<crate::protocol::content_type::Content> {
    if !fullscreen_covers(desk, rect) {
        return None;
    }
    let entry = desk.top_down().find(|entry| {
        let size = entry.window.geometry().size;
        layout::intersects((entry.pos.0, entry.pos.1, size.w, size.h), rect)
    })?;
    crate::protocol::content_type::content(entry.window.toplevel()?.wl_surface())
}

/// Whether the fullscreen window covering the monitor at `rect` (see `fullscreen_covers`) asked
/// to be shown with tearing (wp_tearing_control_v1). False without a covering window, and for
/// windows that never asked, like X11 ones. With `force` (`force-tearing`) any covering
/// fullscreen window counts, asked or not: games under Wine never ask.
pub fn fullscreen_wants_tearing(desk: &Desk<Window>, rect: Rect, force: bool) -> bool {
    if force {
        return fullscreen_covers(desk, rect);
    }
    fullscreen_surface(desk, rect)
        .is_some_and(|surface| crate::protocol::tearing_control::wants_tearing(&surface))
}

/// Layers to draw in front of the windows on the monitor at `rect`. With a fullscreen window on
/// top there (`fullscreen` is `JffState::fullscreen_rects`), only the overlay layer, so panels
/// don't cover the game. The overview always shows everything.
pub fn layers_above(fullscreen: &[Rect], rect: Rect, overview: bool) -> &'static [Layer] {
    if !overview && fullscreen.contains(&rect) {
        &OVERLAY_ONLY
    } else {
        &ABOVE_WINDOWS
    }
}

/// Layers drawn (and hit-tested) behind windows, topmost first.
pub const BELOW_WINDOWS: [Layer; 2] = [Layer::Bottom, Layer::Background];

/// What `layer-all hide` takes away: everything but the wallpaper, which is no panel and
/// reserves no room.
pub const HIDEABLE: [Layer; 3] = [Layer::Overlay, Layer::Top, Layer::Bottom];

/// A layer surface `layer-all hide` took out of its monitor's layer map. Out of the map it is not
/// drawn, not hit-tested, gets no keyboard and no frame callbacks, and Smithay leaves its
/// exclusive zone out when it arranges the monitor, so windows take the room it held. The client
/// is not told anything: its surface stays alive and keeps its state.
pub struct HiddenLayer {
    pub output: Output,
    pub layer: LayerSurface,
    /// Where it was on its monitor when it went, for `layer-all get`.
    pub geometry: Rectangle<i32, Logical>,
}

/// What's under a point: a window, or a layer surface (a panel, launcher, wallpaper). Each
/// carries the surface that gets the pointer and where that surface's origin is, in the shared
/// desktop space.
pub enum Under {
    Window(Window, WlSurface, Point<f64, Logical>),
    Layer(LayerSurface, WlSurface, Point<f64, Logical>),
}

/// What `JffState::hit_at` found at a point of the shared space.
pub struct Hit {
    /// What is there. Inside a view the positions it carries are in the view's output's space.
    pub under: Option<Under>,
    /// The view the point is in, `None` on the monitor itself.
    pub view: Option<crate::primitives::output_view::ViewMap>,
}

impl Hit {
    fn of(under: Option<Under>) -> Self {
        Self { under, view: None }
    }
}

/// [`JffState::layer_under`] over `outputs`, in the space they are placed in.
fn layer_under_on<'a>(
    outputs: impl IntoIterator<Item = &'a Output>,
    pos: Point<f64, Logical>,
    layers: &[Layer],
) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
    for output in outputs {
        let rect = output_rect(output);
        if !layout::contains(rect, (pos.x, pos.y)) {
            continue;
        }
        let origin: Point<i32, Logical> = (rect.0, rect.1).into();
        let local = pos - origin.to_f64();
        let map = layer_map_for_output(output);
        for layer in layers {
            for surface in map.layers_on(*layer).rev() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                let inside = local - geo.loc.to_f64();
                if let Some((wl_surface, loc)) =
                    surface.surface_under(inside, WindowSurfaceType::ALL)
                {
                    return Some((
                        surface.clone(),
                        wl_surface,
                        (loc + geo.loc + origin).to_f64(),
                    ));
                }
            }
        }
    }
    None
}

/// [`JffState::layer_popup_under`] over `outputs`.
fn layer_popup_under_on<'a>(
    outputs: impl IntoIterator<Item = &'a Output>,
    pos: Point<f64, Logical>,
    layers: &[Layer],
) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
    for output in outputs {
        let rect = output_rect(output);
        if !layout::contains(rect, (pos.x, pos.y)) {
            continue;
        }
        let origin: Point<i32, Logical> = (rect.0, rect.1).into();
        let local = pos - origin.to_f64();
        let map = layer_map_for_output(output);
        for layer in layers {
            for surface in map.layers_on(*layer).rev() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                let inside = local - geo.loc.to_f64();
                for (popup, popup_offset) in PopupManager::popups_for_surface(surface.wl_surface())
                {
                    let offset = popup_offset - popup.geometry().loc;
                    if let Some((wl_surface, loc)) = under_from_surface_tree(
                        popup.wl_surface(),
                        inside - offset.to_f64(),
                        (0, 0),
                        WindowSurfaceType::ALL,
                    ) {
                        return Some((
                            surface.clone(),
                            wl_surface,
                            (loc + offset + geo.loc + origin).to_f64(),
                        ));
                    }
                }
            }
        }
    }
    None
}

/// Whether the surface has a buffer attached, which is what "mapped" means for it.
pub(crate) fn is_mapped(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

/// Whether `output` has a mapped layer surface on one of `layers`.
pub fn layers_shown(output: &Output, layers: &[Layer]) -> bool {
    let map = layer_map_for_output(output);
    layers.iter().any(|layer| {
        map.layers_on(*layer)
            .any(|surface| is_mapped(surface.wl_surface()))
    })
}

/// Render elements of the layer surfaces of `output` on one of `layers`, front to back.
///
/// `blur`: `Some` draws the blurred background of surfaces that asked for one, right behind
/// them. Pass `None` for no blur (screenshots, blur off).
pub fn layer_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    layers: &[Layer],
    blur: Option<config::Blur>,
    layers_filter: &config::BlurLayers,
    popup_radius: i32,
) -> Vec<JffElement> {
    let scale = Scale::from(crate::render::effects::frame_scale::get());
    let map = layer_map_for_output(output);
    let mut out: Vec<JffElement> = Vec::new();
    for layer in layers {
        // Later surfaces of a layer are drawn on top of earlier ones.
        for surface in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            // Layer geometry is relative to the monitor, like the frame being drawn.
            let loc: Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
            // A layer on the ignore list (`blur { ignore-layer "…" }`) gets no blur at all, one
            // on the `only-layer` list gets it whole, whatever its layer.
            let listed = layers_filter.listed(surface.namespace());
            let blur = layers_filter.apply(blur, surface.namespace());
            // Popups in front, each with its blur right behind it.
            popup_elements(
                &mut *renderer,
                surface.wl_surface(),
                geo.loc,
                (0, 0).into(),
                blur,
                blur.is_some_and(|b| b.all_layers),
                popup_radius,
                &mut out,
            );
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut *renderer,
                    surface.wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
            gamut::wrap_surfaces(&mut *renderer, surface.wl_surface(), elements, &mut out);
            push_layer_blur(
                &mut *renderer,
                &mut out,
                surface.wl_surface(),
                surface.namespace(),
                geo,
                *layer,
                blur,
                listed,
                layers_filter.radius_for(surface.namespace()),
            );
        }
    }
    out
}

/// The blur behind a layer surface, pushed after (behind) its own elements. `radius` is the
/// corner radius (`blur { layer-radius }`) the blur is shaped with, 0 for square.
#[allow(clippy::too_many_arguments)]
fn push_layer_blur(
    renderer: &mut GlesRenderer,
    out: &mut Vec<JffElement>,
    surface: &WlSurface,
    namespace: &str,
    geo: Rectangle<i32, Logical>,
    layer: Layer,
    blur: Option<config::Blur>,
    listed: bool,
    radius: i32,
) {
    let Some(blur) = blur else {
        return;
    };
    // Without a region of its own, `all-layers` blurs panels and launchers whole. Not the
    // wallpaper or `bottom` widgets: nothing worth blurring is behind them, unless the
    // namespace is on the `only-layer` list.
    let on_blurred_layer = listed || matches!(layer, Layer::Top | Layer::Overlay);
    // A panel that spans the monitor but takes input only on its dock is blurred only where it
    // takes input (its input region), not across its whole width.
    let fallback = (blur.all_layers && on_blurred_layer)
        .then(|| visible_rect(surface, Rectangle::from_size(geo.size)));
    // The corners are cut from what is really blurred, so a dock that sent a blur region of its
    // own gets round corners on that, not on its whole surface.
    let bounds = blur_bounds(surface, geo.loc, fallback);
    tracing::trace!("layer blur of {namespace:?} on {layer:?}: radius {radius}, bounds {bounds:?}, surface {geo:?}");
    let mask = if radius > 0 {
        bounds.and_then(|bounds| Rounding::new(&mut *renderer, bounds, radius))
    } else {
        None
    };
    render_for_surface_zoomed(
        surface,
        geo.loc.to_f64(),
        1.0,
        fallback,
        1.0,
        blur,
        mask.as_ref(),
        &mut |element| {
            out.push(JffElement::from(element));
        },
    );
}

/// Like `layer_elements` but only the layer surfaces themselves, without their menus.
pub fn layer_body_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    layers: &[Layer],
    blur: Option<config::Blur>,
    layers_filter: &config::BlurLayers,
) -> Vec<JffElement> {
    let scale = Scale::from(crate::render::effects::frame_scale::get());
    let map = layer_map_for_output(output);
    let mut out: Vec<JffElement> = Vec::new();
    for layer in layers {
        for surface in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            let listed = layers_filter.listed(surface.namespace());
            let blur = layers_filter.apply(blur, surface.namespace());
            let loc: Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut *renderer,
                    surface.wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
            gamut::wrap_surfaces(&mut *renderer, surface.wl_surface(), elements, &mut out);
            push_layer_blur(
                &mut *renderer,
                &mut out,
                surface.wl_surface(),
                surface.namespace(),
                geo,
                *layer,
                blur,
                listed,
                layers_filter.radius_for(surface.namespace()),
            );
        }
    }
    out
}

/// The layers behind the windows, front to back, with the wallpaper copy (`snapshot`, the
/// output size) between the `bottom` layer and the `background` one. The copy is taken once
/// the background layers are drawn, so it holds the wallpaper alone: a panel on the bottom
/// layer would otherwise be baked into it and show up blurred behind everything that blurs it.
///
/// `bottom`: `false` leaves the bottom layer out, for the overview, which draws it itself in
/// front of its blur. Drawn twice, the panel's elements share their ids, and a copy behind the
/// blur shows through it.
pub fn below_windows_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    blur: Option<config::Blur>,
    layers_filter: &config::BlurLayers,
    snapshot: Option<(&WallpaperSnapshot, Size<i32, Logical>)>,
    bottom: bool,
) -> Vec<JffElement> {
    let mut out = if bottom {
        layer_body_elements(
            &mut *renderer,
            output,
            &[Layer::Bottom],
            blur,
            layers_filter,
        )
    } else {
        Vec::new()
    };
    if let Some((snapshot, size)) = snapshot {
        out.push(JffElement::from(snapshot.element(size)));
    }
    out.extend(layer_body_elements(
        &mut *renderer,
        output,
        &[Layer::Background],
        blur,
        layers_filter,
    ));
    out
}

/// Only the menus (popovers) of the layer surfaces on `layers`, their blur shaped with
/// `popup_radius` (the config's `popup-radius`). A menu belongs in front of
/// everything, even when its panel sits behind the windows or the overview.
pub fn layer_popup_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    layers: &[Layer],
    blur: Option<config::Blur>,
    layers_filter: &config::BlurLayers,
    popup_radius: i32,
) -> Vec<JffElement> {
    let map = layer_map_for_output(output);
    let mut out: Vec<JffElement> = Vec::new();
    for layer in layers {
        for surface in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            let blur = layers_filter.apply(blur, surface.namespace());
            popup_elements(
                &mut *renderer,
                surface.wl_surface(),
                geo.loc,
                (0, 0).into(),
                blur,
                blur.is_some_and(|b| b.all_layers),
                popup_radius,
                &mut out,
            );
        }
    }
    out
}

impl WlrLayerShellHandler for JffState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        // The client may name a monitor, else the surface goes where the pointer is.
        let output = wl_output
            .as_ref()
            .and_then(Output::from_resource)
            .filter(|output| self.outputs.contains(output))
            .or_else(|| {
                // A view in front of the monitor under the pointer takes its panels.
                let at = self.seat.get_pointer()?.current_location();
                self.view_hit(at).map(|view| view.output)
            })
            .or_else(|| self.output_at_pointer());
        let Some(output) = output else {
            tracing::warn!("no monitor for the new layer surface {namespace:?}, closing it");
            surface.send_close();
            return;
        };
        tracing::info!(
            "new layer surface {namespace:?} on {layer:?} of {}",
            output.name()
        );

        let result =
            layer_map_for_output(&output).map_layer(&LayerSurface::new(surface.clone(), namespace));
        if let Err(err) = result {
            tracing::warn!("could not map the layer surface: {err:?}");
            surface.send_close();
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        // A hidden one is in no map: forget it here.
        self.hidden_layers
            .retain(|hidden| hidden.layer.layer_surface() != &surface);
        let found = self.layer_outputs().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|layer| layer.layer_surface() == &surface)
                .cloned();
            layer.map(|layer| (output.clone(), layer))
        });
        if let Some((output, layer)) = found {
            let zone_before = layer_map_for_output(&output).non_exclusive_zone();
            let zone_after = {
                let mut map = layer_map_for_output(&output);
                map.unmap_layer(&layer);
                map.non_exclusive_zone()
            };
            // A panel that goes away gives its space back.
            if zone_before != zone_after {
                if self.is_view_output(&output.name()) {
                    self.relayout_views();
                } else {
                    self.relayout_outputs();
                }
            }
        }

        // A launcher that closes hands the keyboard back to the windows.
        self.update_keyboard_focus();
    }

    // The client attached a menu to one of its layer surfaces.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_layer_popup(&PopupKind::Xdg(popup.clone()));
        // Placed inside the monitor now, so the first configure can go out.
        if !popup.is_initial_configure_sent() {
            if let Err(err) = popup.send_configure() {
                tracing::warn!("popup of a layer surface not configured: {err:?}");
            }
        }
    }
}

impl JffState {
    /// The monitor under the pointer, or the closest one.
    pub fn output_at_pointer(&self) -> Option<Output> {
        let rect = self.rect_at_pointer();
        self.output_for_rect(rect)
            .or_else(|| self.outputs.first().cloned())
    }

    /// The monitor (or output of a view) that covers exactly `rect`.
    pub(crate) fn output_for_rect(&self, rect: Rect) -> Option<Output> {
        self.outputs
            .iter()
            .chain(self.output_views.iter().map(|view| &view.output))
            .find(|output| output_rect(output) == rect)
            .cloned()
    }

    /// The part of the monitor at `rect` that panels haven't reserved for themselves: what a
    /// maximized window may use. With `maximize-fill` (the default) that is all of it, so the
    /// window meets the panels, or the monitor's edges where there are none. Without it the
    /// area is shrunk by the `gaps` setting (or the border width, if that is more) on every
    /// side. Fullscreen windows don't call this, they cover the whole monitor.
    pub fn usable_rect(&self, rect: Rect) -> Rect {
        geom::inset_rect(self.panel_free_rect(rect), self.config.maximized_inset())
    }

    /// The part of the monitor at `rect` that panels haven't reserved, before any gap.
    pub fn panel_free_rect(&self, rect: Rect) -> Rect {
        let Some(output) = self.output_for_rect(rect) else {
            return rect;
        };
        let zone = layer_map_for_output(&output).non_exclusive_zone();
        // A map nobody arranged yet has an empty zone: nothing is reserved.
        if zone.size.w <= 0 || zone.size.h <= 0 {
            return rect;
        }
        (
            rect.0 + zone.loc.x,
            rect.1 + zone.loc.y,
            zone.size.w.min(rect.2),
            zone.size.h.min(rect.3),
        )
    }

    /// `layer-all hide`: take every mapped panel, bar, launcher and notification surface (see
    /// [`HIDEABLE`]) out of its monitor's layer map and keep it aside until
    /// [`JffState::unhide_all_layers`]. The room their exclusive zones held goes to the windows at
    /// once. Layers that are not mapped (a launcher that hid itself) are left alone, and layers
    /// already put aside stay where they are, so a second call only takes what mapped since.
    /// Returns how many were put aside now. Refused while the session is locked.
    pub fn hide_all_layers(&mut self) -> Result<usize, String> {
        if self.session_locked() {
            return Err("the session is locked".to_string());
        }
        let mut found: Vec<(Output, LayerSurface)> = Vec::new();
        for output in &self.outputs {
            let map = layer_map_for_output(output);
            found.extend(
                map.layers()
                    .filter(|layer| {
                        HIDEABLE.contains(&layer.layer()) && is_mapped(layer.wl_surface())
                    })
                    .map(|layer| (output.clone(), layer.clone())),
            );
        }
        if found.is_empty() {
            return Ok(0);
        }
        // Their menus go first: popups are found through the layer maps.
        self.dismiss_popups();
        let zones = self.layer_zones();
        for (output, layer) in &found {
            let geometry = {
                let mut map = layer_map_for_output(output);
                let geometry = map.layer_geometry(layer).unwrap_or_default();
                map.unmap_layer(layer);
                geometry
            };
            self.hidden_layers.push(HiddenLayer {
                output: output.clone(),
                layer: layer.clone(),
                geometry,
            });
        }
        self.layers_rearranged(&zones);
        Ok(found.len())
    }

    /// `layer-all unhide`: map the layers `layer-all hide` put aside again, in the order they
    /// were taken, and take their room back from the windows. Only those: a layer that was not
    /// mapped when `hide` ran is not touched. One whose client went away is dropped, one whose
    /// monitor went away is told to close. Returns how many came back.
    pub fn unhide_all_layers(&mut self) -> usize {
        if self.hidden_layers.is_empty() {
            return 0;
        }
        let zones = self.layer_zones();
        let mut restored = 0;
        for hidden in std::mem::take(&mut self.hidden_layers) {
            if !hidden.layer.alive() {
                continue;
            }
            if !self.outputs.contains(&hidden.output) {
                hidden.layer.layer_surface().send_close();
                continue;
            }
            let result = layer_map_for_output(&hidden.output).map_layer(&hidden.layer);
            match result {
                Ok(()) => restored += 1,
                Err(err) => {
                    tracing::warn!("could not map the hidden layer surface again: {err:?}");
                    hidden.layer.layer_surface().send_close();
                }
            }
        }
        self.layers_rearranged(&zones);
        restored
    }

    /// The part of each monitor the panels left free, in the order of `outputs`.
    fn layer_zones(&self) -> Vec<Rectangle<i32, Logical>> {
        self.layer_outputs()
            .map(|output| layer_map_for_output(output).non_exclusive_zone())
            .collect()
    }

    /// The monitors and the outputs of the views: every output that has a layer map.
    fn layer_outputs(&self) -> impl Iterator<Item = &Output> {
        self.outputs
            .iter()
            .chain(self.output_views.iter().map(|view| &view.output))
    }

    /// Layers came or went: windows take the room that changed, the keyboard and the pointer
    /// are worked out again from what is mapped now, and everything is drawn anew.
    fn layers_rearranged(&mut self, zones_before: &[Rectangle<i32, Logical>]) {
        if self.layer_zones() != zones_before {
            self.relayout_outputs();
            self.relayout_views();
        }
        self.update_keyboard_focus();
        self.refresh_pointer_focus();
        self.queue_redraw_all();
    }

    /// Place the layer surfaces of every monitor again (after a mode or position change).
    pub fn arrange_layers(&self) {
        for output in self.layer_outputs() {
            layer_map_for_output(output).arrange();
        }
    }

    /// A layer surface (and the part of it) under `pos`, looking only at `layers`.
    pub fn layer_under(
        &self,
        pos: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        layer_under_on(&self.outputs, pos, layers)
    }

    /// Like `layer_under` but only menus of layer surfaces count.
    pub fn layer_popup_under(
        &self,
        pos: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        layer_popup_under_on(&self.outputs, pos, layers)
    }

    /// The monitors whose topmost window is fullscreen.
    pub fn fullscreen_rects(&self) -> Vec<Rect> {
        self.fullscreen_rects_in(self.output_rects())
    }

    /// The areas of `rects` whose topmost window is fullscreen.
    fn fullscreen_rects_in(&self, rects: Vec<Rect>) -> Vec<Rect> {
        rects
            .into_iter()
            .filter(|rect| {
                self.desk
                    .top_down()
                    .find(|entry| {
                        let size = entry.window.geometry().size;
                        layout::intersects((entry.pos.0, entry.pos.1, size.w, size.h), *rect)
                    })
                    .and_then(|entry| entry.window.toplevel())
                    .is_some_and(|toplevel| {
                        toplevel.with_pending_state(|state| {
                            state.states.contains(xdg_toplevel::State::Fullscreen)
                        })
                    })
            })
            .collect()
    }

    /// What's at `pos`, front to back: overlay and top layers, windows, bottom and background
    /// layers. An output view is in front of the windows: where it is drawn, what is in it
    /// answers, in the space of its output (see [`Hit`]).
    pub fn hit_at(&self, pos: Point<f64, Logical>) -> Hit {
        // Layers a fullscreen window covers can't take the pointer either, nor those a view
        // covers with one in its output.
        let mut fullscreen = self.fullscreen_rects();
        fullscreen.extend(self.nested_cover_rects());
        let above: &[Layer] = match fullscreen
            .iter()
            .find(|rect| layout::contains(**rect, (pos.x, pos.y)))
        {
            Some(rect) => layers_above(&fullscreen, *rect, false),
            None => &ABOVE_WINDOWS,
        };
        let as_layer = |(layer, surface, loc)| Some(Under::Layer(layer, surface, loc));
        if let Some(found) = self.layer_under(pos, above) {
            return Hit::of(as_layer(found));
        }
        // Menus of panels behind the windows are still in front of them.
        if let Some(found) = self.layer_popup_under(pos, &BELOW_WINDOWS) {
            return Hit::of(as_layer(found));
        }
        // A view is a window: it is in front of the windows below it in the stack and behind
        // the ones above it. Its backdrop is opaque, so what it does not hold is nothing, not
        // the windows of the monitor behind it.
        let window_hit = self.surface_under(pos);
        if let Some(view) = self.view_hit(pos) {
            let covered_by_window = window_hit.as_ref().is_some_and(|(window, _, _)| {
                crate::feature::output_views::window_rank(&self.desk, window) < view.rank
            });
            if !covered_by_window {
                let at = view.map.to_view((pos.x, pos.y)).into();
                return Hit {
                    under: self.under_output(&view.output, at),
                    view: Some(view.map),
                };
            }
        }
        if let Some((window, surface, loc)) = window_hit {
            return Hit::of(Some(Under::Window(window, surface, loc)));
        }
        Hit::of(self.layer_under(pos, &BELOW_WINDOWS).and_then(as_layer))
    }

    /// What's at `pos` of the shared space, without the view it may be in.
    pub fn under(&self, pos: Point<f64, Logical>) -> Option<Under> {
        self.hit_at(pos).under
    }

    /// [`JffState::hit_at`] for the point `at` of the space of `output` (an output view's): its
    /// layers, windows and menus, with the same fullscreen rule as a monitor.
    fn under_output(&self, output: &Output, at: Point<f64, Logical>) -> Option<Under> {
        let area = output_rect(output);
        let fullscreen = self.fullscreen_rects_in(vec![area]);
        let above = layers_above(&fullscreen, area, false);
        let as_layer = |(layer, surface, loc)| Some(Under::Layer(layer, surface, loc));
        if let Some(found) = layer_under_on([output], at, above) {
            return as_layer(found);
        }
        if let Some(found) = layer_popup_under_on([output], at, &BELOW_WINDOWS) {
            return as_layer(found);
        }
        if let Some((window, surface, loc)) = self.surface_under(at) {
            return Some(Under::Window(window, surface, loc));
        }
        layer_under_on([output], at, &BELOW_WINDOWS).and_then(as_layer)
    }

    /// The surface that should get the pointer at `pos`, and where its origin is. Inside an
    /// output view the origin is made up so that the pointer minus it is the position in the
    /// surface (see `ViewMap::surface_origin`).
    pub fn pointer_focus_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        // Locked session: only the screen locker can be reached.
        if self.session_locked() {
            return self.lock_surface_under(pos);
        }
        // A frozen app gets no pointer, no clicks and no touches. They would wait in its
        // connection and be handled all at once when it is thawed, which crashes it (see
        // `is_frozen`). A click on it still focuses and raises it (`under` is not filtered),
        // it just does not arrive.
        let hit = self.hit_at(pos);
        let (surface, loc) = hit.under.and_then(|under| match under {
            Under::Window(window, surface, loc) => (!self.is_window_frozen(&window)
                && !self.is_frozen(&surface))
            .then_some((surface, loc)),
            Under::Layer(_, surface, loc) => (!self.is_frozen(&surface)).then_some((surface, loc)),
        })?;
        Some(match hit.view {
            Some(map) => {
                let origin = map.surface_origin((pos.x, pos.y), (loc.x, loc.y));
                (surface, origin.into())
            }
            None => (surface, loc),
        })
    }

    /// A mapped layer surface on top of the windows that wants every key (a launcher), if any.
    pub fn exclusive_layer_surface(&self) -> Option<WlSurface> {
        let fullscreen = self.fullscreen_rects();
        for output in &self.outputs {
            let map = layer_map_for_output(output);
            // Layers a fullscreen window covers can't take the keyboard, as they can't take the
            // pointer (`under`).
            let above = layers_above(
                &fullscreen,
                crate::feature::outputs::output_rect(output),
                false,
            );
            for &layer in above {
                let found = map.layers_on(layer).rev().find(|surface| {
                    surface.cached_state().keyboard_interactivity
                        == KeyboardInteractivity::Exclusive
                        && is_mapped(surface.wl_surface())
                });
                if let Some(surface) = found {
                    return Some(surface.wl_surface().clone());
                }
            }
        }
        None
    }

    /// Whether `surface` is a layer surface that a fullscreen window covers: on the top layer of
    /// a monitor whose topmost window is fullscreen.
    pub fn layer_covered_by_fullscreen(&self, surface: &WlSurface) -> bool {
        let fullscreen = self.fullscreen_rects();
        self.outputs.iter().any(|output| {
            let above = layers_above(
                &fullscreen,
                crate::feature::outputs::output_rect(output),
                false,
            );
            layer_map_for_output(output).layers().any(|layer| {
                layer.wl_surface() == surface
                    && ABOVE_WINDOWS.contains(&layer.layer())
                    && !above.contains(&layer.layer())
            })
        })
    }

    /// A click landed on a layer surface: give it the keyboard if it takes keys.
    pub fn click_layer(&mut self, layer: &LayerSurface) {
        let wants_keys = layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None;
        if wants_keys {
            self.focus_layer_on_demand(layer.wl_surface());
        }
    }

    /// A commit on `root` (the root of a surface tree). Returns whether it's a layer surface.
    ///
    /// Arranges the monitor's layers (which also answers clients that changed their size or
    /// anchors), sends the initial configure, and applies the keyboard and exclusive-zone side
    /// effects.
    pub fn layer_commit(&mut self, root: &WlSurface) -> bool {
        let Some(output) = self
            .layer_outputs()
            .find(|output| {
                layer_map_for_output(output)
                    .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned()
        else {
            return false;
        };

        // Arrange before the first configure, so it respects the size the client asked for.
        let (layer, zone_changed) = {
            let mut map = layer_map_for_output(&output);
            let before = map.non_exclusive_zone();
            map.arrange();
            let after = map.non_exclusive_zone();
            let layer = map
                .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                .cloned();
            (layer, before != after)
        };
        let Some(layer) = layer else {
            return true;
        };

        let configured = with_states(root, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .map(|data| data.lock().unwrap().initial_configure_sent)
                .unwrap_or(true)
        });
        if !configured {
            layer.layer_surface().send_configure();
        }

        // A launcher that asks for every key gets it, one that hid itself (a null commit) hands
        // it back. Either way the keyboard focus is worked out again from what's mapped now.
        self.update_keyboard_focus();

        // A panel that appeared, moved, or resized changes the room maximized windows have.
        if zone_changed {
            if self.is_view_output(&output.name()) {
                self.relayout_views();
            } else {
                self.relayout_outputs();
            }
        }
        true
    }

    /// Keep a popup of a layer surface on its monitor, like windows' popups. No-op for popups
    /// that don't belong to a layer surface.
    pub fn unconstrain_layer_popup(&self, popup: &PopupKind) {
        let PopupKind::Xdg(xdg) = popup else {
            return;
        };
        let Ok(root) = find_popup_root_surface(popup) else {
            return;
        };
        for output in &self.outputs {
            let map = layer_map_for_output(output);
            let Some(layer) = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL) else {
                continue;
            };
            let Some(geo) = map.layer_geometry(layer) else {
                return;
            };

            // The positioner works relative to its parent, so express the monitor in those
            // terms. Popups of the layers behind windows stay out of the panels' space.
            let rect = output_rect(output);
            let mut target = Rectangle::<i32, Logical>::from_size((rect.2, rect.3).into());
            if matches!(layer.layer(), Layer::Background | Layer::Bottom) {
                target = map.non_exclusive_zone();
            }
            target.loc -= geo.loc;
            target.loc -= get_popup_toplevel_coords(popup);

            xdg.with_pending_state(|state| {
                state.geometry = state.positioner.get_unconstrained_geometry(target);
            });
            return;
        }
    }
}
