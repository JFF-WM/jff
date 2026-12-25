//! Blur placement for surfaces, recomputed every frame.
//!
//! A surface gets a blurred background when its client sent a non-empty blur region
//! (`ext_background_effect_v1`, see `protocol/background_effect.rs`) and blur is enabled in
//! config. The blur covers exactly that region. Each such surface keeps one
//! [`BackgroundEffect`] in its user data, so element identity and the change counter live as
//! long as the surface.

use std::sync::{Arc, Mutex};

use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{AsRenderElements, Element, Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::{CommitCounter, RendererSurfaceStateUserData};
use smithay::backend::renderer::{Renderer, TextureFilter};
use smithay::desktop::{PopupManager, Window};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::compositor::{
    with_states, with_surface_tree_downward, SurfaceAttributes, SurfaceData, TraversalAction,
};

use super::blur::BlurOptions;
use super::border::{border_element, BorderPaint};
use super::framebuffer_effect::{FramebufferEffect, FramebufferEffectElement, WallpaperSnapshot};
use super::rounded::{is_flush, is_fullscreen, Rounding};
use super::surface_alpha::multiplier_of;
use super::upscale::{UpscaleMode, UpscaleParams};
use super::{gamut, yuv};
use crate::config;
use crate::feature::window_anim::OpenFrame;
use crate::primitives::alpha;
use crate::primitives::region::{popover_body, region_to_non_overlapping_rects, TransformedRegion};
use crate::primitives::view_scale::Filter;
use crate::protocol::background_effect::get_cached_blur_region;
use crate::protocol::color_management::OutputColor;
use crate::protocol::color_representation::AlphaMode;
use crate::render::elements::JffElement;
use crate::render::private::{self, Place};

#[derive(Debug)]
pub struct RenderParams {
    /// Visible surface rectangle, in frame coordinates.
    pub geometry: Rectangle<f64, Logical>,
    /// Blurred parts of `geometry`, in the same coordinates with the region offset applied.
    pub subregion: TransformedRegion,
    /// Rounded corners of the window this blur sits behind: the blur is painted through the
    /// same mask as the window, so it doesn't show square around round corners.
    pub mask: Option<Rounding>,
    /// How strongly the blur shows: the multiplier its surface's client set, so the blur fades
    /// with the window instead of staying solid behind a see-through one.
    pub alpha: f32,
}

#[derive(Debug)]
struct BackgroundEffect {
    framebuffer: FramebufferEffect,
    options: Option<BlurOptions>,
    /// Strength of the last frame's blur.
    alpha: f32,
    /// Shape of the last frame's rounded mask (`Rounding::shape`), `None` for square.
    mask: Option<(Rectangle<i32, Physical>, i32)>,
}

impl BackgroundEffect {
    fn damage(&mut self) {
        self.framebuffer.damage();
    }

    fn set_options(&mut self, options: BlurOptions) {
        if self.options != Some(options) {
            self.options = Some(options);
            self.damage();
        }
    }

    /// A new strength changes what is painted without anything behind it moving, so it has to
    /// be repainted by hand.
    fn set_alpha(&mut self, alpha: f32) {
        if self.alpha != alpha {
            self.alpha = alpha;
            self.damage();
        }
    }

    /// Same for the rounded corners: a new radius (a config reload) or a new rectangle moves
    /// no pixel behind the blur, so without this the old corners would stay on screen.
    fn set_mask(&mut self, mask: Option<(Rectangle<i32, Physical>, i32)>) {
        if self.mask != mask {
            self.mask = mask;
            self.damage();
        }
    }
}

struct SurfaceBackgroundEffect(Mutex<BackgroundEffect>);

impl SurfaceBackgroundEffect {
    fn get(states: &SurfaceData) -> &Self {
        states.data_map.get_or_insert(|| {
            SurfaceBackgroundEffect(Mutex::new(BackgroundEffect {
                framebuffer: FramebufferEffect::new(),
                options: None,
                alpha: 1.0,
                mask: None,
            }))
        })
    }
}

/// Repaint the blur of the surface owning `states`. Called when its blur region changes.
pub fn damage_surface(states: &SurfaceData) {
    if let Some(effect) = states.data_map.get::<SurfaceBackgroundEffect>() {
        effect.0.lock().unwrap().damage();
    }
}

fn surface_view_geo(states: &SurfaceData) -> Option<Rectangle<i32, Logical>> {
    let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
    let view = data.lock().unwrap().view()?;
    Some(Rectangle::new(view.offset, view.dst))
}

/// The part of a popup's `geometry` (surface coordinates) that the client really draws. GTK
/// popovers reserve a transparent margin for their shadow, so the geometry can be bigger than
/// the visible popover, and blurring it all shows a rectangle behind the rounded corners. GTK
/// leaves that margin out of the input region, so when the input region is smaller than the
/// geometry it is the better guess. A client with no input region (the whole surface) or one
/// that covers the geometry keeps the geometry.
pub fn visible_rect(
    surface: &WlSurface,
    geometry: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    input_rect(surface, geometry, |rects| {
        rects.iter().copied().reduce(|a, b| a.merge(b))
    })
}

/// [`visible_rect`] for a popup, without its arrow: that has a shape of its own, and the blur
/// would show on both sides of it.
fn popup_rect(surface: &WlSurface, geometry: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    input_rect(surface, geometry, popover_body)
}

/// What `pick` makes of the input region of `surface`, inside `geometry`.
fn input_rect(
    surface: &WlSurface,
    geometry: Rectangle<i32, Logical>,
    pick: impl Fn(&[Rectangle<i32, Logical>]) -> Option<Rectangle<i32, Logical>>,
) -> Rectangle<i32, Logical> {
    let input = with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceAttributes>()
            .current()
            .input_region
            .clone()
    });
    let Some(input) = input else {
        return geometry;
    };
    let mut rects = Vec::new();
    region_to_non_overlapping_rects(&input, &mut rects);
    pick(&rects)
        .and_then(|picked| picked.intersection(geometry))
        .unwrap_or(geometry)
}

/// The rectangle a layer surface's blur covers, in frame coordinates: the bounds of the
/// client's blur region on the surface, or `fallback_geo` (surface coordinates) when it sent
/// none. This is what `layer-radius` rounds. `None` when nothing is blurred (an empty region,
/// no buffer).
pub fn blur_bounds(
    surface: &WlSurface,
    surface_loc: Point<i32, Logical>,
    fallback_geo: Option<Rectangle<i32, Logical>>,
) -> Option<Rectangle<i32, Logical>> {
    with_states(surface, |states| match get_cached_blur_region(states) {
        Some(rects) => {
            let view = surface_view_geo(states)?;
            // Only what is on the surface: the region may reach past it.
            let surface = Rectangle::from_size(view.size);
            let bounds = rects
                .iter()
                .filter_map(|rect| rect.intersection(surface))
                .reduce(|a, b| a.merge(b))?;
            Some(Rectangle::new(
                bounds.loc + view.loc + surface_loc,
                bounds.size,
            ))
        }
        None => fallback_geo.map(|geo| Rectangle::new(geo.loc + surface_loc, geo.size)),
    })
}

/// Push the blur element for `surface`, if it should have one.
///
/// * Non-empty client region: blur exactly that region.
/// * Empty client region: no blur.
/// * No region and `fallback_geo` set: blur that rectangle (only passed when
///   `all-windows` / `all-layers` asks for it).
///
/// The element goes *after* the surface's own elements in the front-to-back list: the list is
/// drawn from the end and the blur samples the frame at draw time, so it must be drawn right
/// before the surface, directly behind it.
pub fn render_for_surface(
    surface: &WlSurface,
    surface_loc: Point<f64, Logical>,
    fallback_geo: Option<Rectangle<i32, Logical>>,
    scale: f64,
    blur: config::Blur,
    push: &mut dyn FnMut(FramebufferEffectElement),
) {
    render_for_surface_zoomed(
        surface,
        surface_loc,
        1.0,
        fallback_geo,
        scale,
        blur,
        None,
        push,
    );
}

/// [`render_for_surface`] for a surface drawn shrunk (overview thumbnail).
///
/// `zoom` scales the surface around its own origin (1.0 = real size), `surface_loc` is where
/// that origin lands in the frame. Blur area and the client region are scaled by `zoom` too,
/// so the blur covers the shrunk window. `mask`: the window's rounded corners (made for the
/// same zoom), the blur is shaped by it.
pub fn render_for_surface_zoomed(
    surface: &WlSurface,
    surface_loc: Point<f64, Logical>,
    zoom: f64,
    fallback_geo: Option<Rectangle<i32, Logical>>,
    scale: f64,
    blur: config::Blur,
    mask: Option<&Rounding>,
    push: &mut dyn FnMut(FramebufferEffectElement),
) {
    render_for_surface_faded(
        surface,
        surface_loc,
        zoom,
        fallback_geo,
        scale,
        blur,
        mask,
        1.0,
        push,
    );
}

/// Like [`render_for_surface_zoomed`], with the blur faded by `fade` (0 to 1) on top of the client's own multiplier.
pub fn render_for_surface_faded(
    surface: &WlSurface,
    surface_loc: Point<f64, Logical>,
    zoom: f64,
    fallback_geo: Option<Rectangle<i32, Logical>>,
    scale: f64,
    blur: config::Blur,
    mask: Option<&Rounding>,
    fade: f32,
    push: &mut dyn FnMut(FramebufferEffectElement),
) {
    if blur.off {
        return;
    }
    let options = BlurOptions::from(blur);

    with_states(surface, |states| {
        // Read the region before locking the effect: the commit hook takes the locks in the
        // opposite order.
        let client_region = get_cached_blur_region(states);

        let Some(view) = surface_view_geo(states) else {
            return;
        };

        // A client can fade its surface (wp_alpha_modifier_v1): the blur fades with it, and a
        // surface nobody can see blurs nothing.
        let alpha = multiplier_of(states) * fade;
        if alpha::is_invisible(alpha) {
            return;
        }

        let (rects, area) = match client_region {
            Some(rects) if rects.is_empty() => return,
            Some(rects) => {
                let view = view.to_f64();
                let area = Rectangle::new(
                    view.loc.upscale(Scale::from(zoom)) + surface_loc,
                    view.size.upscale(Scale::from(zoom)),
                );
                (rects, area)
            }
            None => {
                let Some(geo) = fallback_geo else {
                    return;
                };
                let geo_f = geo.to_f64();
                let area = Rectangle::new(
                    geo_f.loc.upscale(Scale::from(zoom)) + surface_loc,
                    geo_f.size.upscale(Scale::from(zoom)),
                );
                (Arc::new(vec![Rectangle::from_size(geo.size)]), area)
            }
        };

        let effect = SurfaceBackgroundEffect::get(states);
        let mut effect = effect.0.lock().unwrap();
        effect.set_options(options);
        effect.set_alpha(alpha);
        effect.set_mask(mask.map(Rounding::shape));

        let subregion = TransformedRegion {
            rects,
            // Region rectangles are in the client's unscaled coordinates.
            scale: Scale::from(zoom),
            offset: area.loc,
        };
        let geometry = area.to_physical_precise_round(scale).to_logical(scale);

        push(effect.framebuffer.render(
            RenderParams {
                geometry,
                subregion,
                mask: mask.cloned(),
                alpha,
            },
            options,
        ));
    });
}

/// Elements of the popups of `parent`, each followed in the list (= drawn right behind it) by
/// its blur.
///
/// `parent_loc` is the parent surface's origin in the frame, `parent_geo_loc` is its geometry
/// offset inside the surface (popups are placed relative to parent geometry, layer surfaces
/// pass zero). A popup blurs the live frame, so what sits behind it is the parent window, or the
/// wallpaper copy in `snapshot`. `blur_whole`: also blur popups that sent no region. `radius`: corner radius
/// of the popups (0 = square), their blur is shaped by it so it doesn't show square behind a
/// rounded popover. The mask is the popup's geometry, a client shadow around it is not blurred
/// differently.
pub fn popup_elements(
    renderer: &mut GlesRenderer,
    parent: &WlSurface,
    parent_loc: Point<i32, Logical>,
    parent_geo_loc: Point<i32, Logical>,
    blur: Option<config::Blur>,
    blur_whole: bool,
    radius: i32,
    snapshot: Option<&WallpaperSnapshot>,
    out: &mut Vec<JffElement>,
) {
    let scale = Scale::from(super::frame_scale::get());
    for (popup, popup_offset) in PopupManager::popups_for_surface(parent) {
        let origin = parent_loc + parent_geo_loc + popup_offset - popup.geometry().loc;
        // Only the popover itself, not the transparent margin around it nor its arrow.
        let visible = popup_rect(popup.wl_surface(), popup.geometry());
        let popup_geo = Rectangle::new(origin + visible.loc, visible.size);
        let loc: Point<i32, Physical> = origin.to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                popup.wl_surface(),
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            );
        gamut::wrap_surfaces(&mut *renderer, popup.wl_surface(), elements, out);
        if let Some(blur) = blur {
            let mask = Rounding::new(&mut *renderer, popup_geo, radius);
            render_for_surface_zoomed(
                popup.wl_surface(),
                origin.to_f64(),
                1.0,
                blur_whole.then_some(visible),
                1.0,
                blur,
                mask.as_ref(),
                &mut |element| out.push(JffElement::from(element.with_wallpaper_source(snapshot))),
            );
        }
    }
}

/// Elements of a window: its popups, then the window itself, each followed (= drawn right
/// behind it) by its blur.
///
/// `surface_loc` is the window surface origin in the frame. `snapshot`: the window blurs a
/// wallpaper copy instead of the live frame (see `WallpaperSnapshot`). `radius` is the corner
/// radius in pixels (0 = square), fullscreen windows are never rounded. `popup_radius` is the
/// same for the blur behind the window's popups.
/// `border` is the outline around the window (see `border`), `None` for none. `alpha` is the
/// look of the window while it opens (`OpenFrame::DONE` once it has). The client's own
/// multiplier (wp_alpha_modifier_v1) is applied by Smithay on top of it, per surface.
///
/// `color` is what the monitor shows (`None` when it is not color managed): surfaces a client
/// tagged with other colors are converted to it, and so are those with no tag when the monitor
/// asks for it (`convert-srgb`). That holds for the popups, and for a window that is opening
/// (drawn scaled) too.
pub fn window_elements(
    renderer: &mut GlesRenderer,
    window: &Window,
    surface_loc: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    radius: i32,
    popup_radius: i32,
    color: Option<OutputColor>,
    border: Option<BorderPaint>,
    open: OpenFrame,
    out: &mut Vec<JffElement>,
) {
    crate::zone!("window_elements");
    // Popups and the scaled picture of a window that is opening convert their surfaces to this.
    let _color = gamut::enter(color);
    // The blur keeps the strength of the opening, only the window itself gets the rule's opacity.
    let blur_alpha = open.alpha;
    let alpha = open.alpha * open.opacity;
    // A window that is still opening has no outline (it would show at full strength behind a
    // half-transparent or moving window). Its blur fades in with it, see `open.alpha`.
    let border = if open.settled() { border } else { None };
    let scale = Scale::from(super::frame_scale::get());
    let loc: Point<i32, Physical> = surface_loc.to_physical_precise_round(scale);
    let geo = window.geometry();
    if private::hides_window(window) {
        let rect = Rectangle::new(surface_loc + geo.loc, geo.size);
        out.extend(private::black_box(window, rect, Place::Desk));
        return;
    }
    if open.scale != 1.0 || open.dy != 0 {
        scaled_window(
            renderer,
            window,
            surface_loc,
            blur,
            snapshot,
            radius,
            open,
            out,
        );
        return;
    }
    let toplevel = window.toplevel();

    // A fullscreen window covers the monitor with square corners, and stays eligible for
    // direct scanout.
    let rounding = if is_flush(window) {
        None
    } else {
        Rounding::new(
            renderer,
            Rectangle::new(surface_loc + geo.loc, geo.size),
            radius,
        )
    };

    // The outline goes last in the list: drawn behind the window and its blur.
    let ring = border_element(
        renderer,
        window,
        Rectangle::new(surface_loc + geo.loc, geo.size),
        radius,
        border,
    );

    // Surfaces that declared a YUV matrix or range the driver doesn't use (a video in a
    // subsurface, say) are drawn through the shader too, even on a square or fullscreen window.
    // Surfaces with straight or optical alpha are converted to premultiplied by the shader.
    // Both come from one walk of the tree.
    let (fixes, alpha_modes) = toplevel
        .map(|toplevel| yuv::color_fixes(toplevel.wl_surface()))
        .unwrap_or_default();
    // Surfaces a client tagged with colors other than the monitor's are converted to them. A
    // fullscreen window may be left alone, to keep it eligible for direct scanout.
    let conversions = match (toplevel, color) {
        (Some(toplevel), Some(color))
            if !(color.fullscreen_passthrough && is_fullscreen(window)) =>
        {
            gamut::note_content_light(toplevel.wl_surface());
            gamut::conversions(toplevel.wl_surface(), &color)
        }
        _ => Vec::new(),
    };
    let fixing = !fixes.is_empty() || !conversions.is_empty() || !alpha_modes.is_empty();

    // Without blur, rounding and color fixes (or for an X11 window) there's nothing to
    // interleave.
    let (Some(toplevel), true) = (
        toplevel,
        blur.is_some() || rounding.is_some() || fixing || open.csd.is_some(),
    ) else {
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            window.render_elements(&mut *renderer, loc, scale, alpha);
        out.extend(surfaces.into_iter().map(JffElement::from));
        out.extend(ring.map(JffElement::Border));
        return;
    };
    // Popups of a window that is still opening get no blur.
    let popup_blur = blur.filter(|_| open.settled());
    popup_elements(
        renderer,
        toplevel.wl_surface(),
        surface_loc,
        geo.loc,
        popup_blur,
        popup_blur.is_some_and(|b| b.all_windows),
        popup_radius,
        snapshot.filter(|_| popup_blur.is_some_and(|b| b.layers_wallpaper_only)),
        out,
    );
    // The blur of `csd-blur` goes in front of the titlebar the client draws, a surface of its own
    // just above the window.
    if let Some(csd) = open.csd.filter(|csd| csd.blur) {
        let base = blur.filter(|blur| !blur.off).unwrap_or(config::Blur {
            off: false,
            ..config::Blur::default()
        });
        let bars = titlebar_surfaces(toplevel.wl_surface(), csd.height);
        for (surface, at, area) in bars {
            render_for_surface_faded(
                &surface,
                (surface_loc + at).to_f64(),
                1.0,
                Some(area),
                1.0,
                base,
                None,
                blur_alpha,
                &mut |element| out.push(JffElement::from(element.with_wallpaper_source(snapshot))),
            );
        }
    }
    let mut surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        render_elements_from_surface_tree(
            &mut *renderer,
            toplevel.wl_surface(),
            loc,
            scale,
            alpha,
            Kind::Unspecified,
        );
    // The titlebar the client draws is a surface just above the window: it takes `csd-opacity`.
    if let Some(csd) = open.csd.filter(|csd| csd.opacity.is_some()) {
        let bars: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                toplevel.wl_surface(),
                loc,
                scale,
                open.alpha * csd.opacity.unwrap_or(1.0),
                Kind::Unspecified,
            );
        let top = loc.y;
        let height = (f64::from(csd.height) * scale.y).round() as i32;
        let in_strip = |element: &WaylandSurfaceRenderElement<GlesRenderer>| {
            let area = element.geometry(scale);
            area.size.w > 0
                && area.size.h > 0
                && area.loc.y + area.size.h <= top + 2
                && area.loc.y >= top - height - 2
        };
        surfaces = surfaces
            .into_iter()
            .zip(bars)
            .map(|(body, bar)| if in_strip(&bar) { bar } else { body })
            .collect();
    }
    // Popups above stay square: only the window's own surfaces go through the mask.
    let passthrough = if fixing && rounding.is_none() {
        Rounding::passthrough(renderer)
    } else {
        None
    };
    out.extend(surfaces.into_iter().map(|element| {
        let fix = fixes
            .iter()
            .find(|(id, _)| id == element.id())
            .map(|(_, fix)| *fix);
        let conversion = conversions
            .iter()
            .find(|(id, _)| id == element.id())
            .map(|(_, conversion)| *conversion);
        let alpha_mode = super::pixel_alpha::find(&alpha_modes, element.id());
        // A surface with nothing to fix or convert, on a square window, is drawn as it is.
        match rounding.as_ref().or(passthrough.as_ref()) {
            Some(mask)
                if rounding.is_some()
                    || fix.is_some()
                    || conversion.is_some()
                    || alpha_mode != AlphaMode::default() =>
            {
                let mut mask = mask.clone().with_alpha_mode(alpha_mode);
                if let Some(fix) = fix {
                    mask = mask.with_correction(fix);
                }
                if let Some(conversion) = conversion {
                    mask = mask.with_conversion(conversion);
                }
                mask.wrap(element)
            }
            _ => JffElement::from(element),
        }
    }));
    if let Some(blur) = blur {
        render_for_surface_faded(
            toplevel.wl_surface(),
            surface_loc.to_f64(),
            1.0,
            blur.all_windows.then_some(geo),
            1.0,
            blur,
            rounding.as_ref(),
            blur_alpha,
            &mut |element| out.push(JffElement::from(element.with_wallpaper_source(snapshot))),
        );
    }
    out.extend(ring.map(JffElement::Border));
}

thread_local! {
    /// The id of the black the bars around a scaled window are drawn with, the same every
    /// frame so the damage tracker sees nothing change while nothing does.
    static VIEW_BACKDROP: Id = Id::new();
    /// The id of the FSR 1 or CAS pass over a scaled window, the same every frame so its
    /// textures stay.
    static VIEW_UPSCALE: Id = Id::new();
}

/// The surfaces of `root`'s tree that lie just above its origin and are no taller than `height`:
/// the titlebar a client draws itself (not its shadows), each with where it sits relative to the
/// root and its size, in logical pixels.
pub fn titlebar_surfaces(
    root: &WlSurface,
    height: i32,
) -> Vec<(WlSurface, Point<i32, Logical>, Rectangle<i32, Logical>)> {
    let low = -height - 2;
    let high = 2;
    let mut bars = Vec::new();
    with_surface_tree_downward(
        root,
        Point::<i32, Logical>::from((0, 0)),
        |_, states, at| {
            let view = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().unwrap().view());
            match view {
                Some(view) => TraversalAction::DoChildren(*at + view.offset),
                None => TraversalAction::SkipChildren,
            }
        },
        |surface, states, at| {
            let view = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().unwrap().view());
            if let Some(view) = view {
                if at.y + view.dst.h <= high && at.y >= low && view.dst.w > 0 {
                    bars.push((surface.clone(), *at, Rectangle::from_size(view.dst)));
                }
            }
        },
        |_, _, _| true,
    );
    bars
}

/// A fullscreen window with a `scale-resolution` (see [`crate::primitives::view_scale`]): the
/// picture it drew at its render size, stretched to `display`, with black on the rest of
/// `area`, the monitor. Both are relative to the output's origin, in logical pixels. A window
/// that has not committed a buffer yet draws nothing, and not the bars either.
///
/// Drawn like the overview draws a thumbnail: no blur, rounded corners or border, which a
/// fullscreen window has none of anyway. Its popups are not drawn.
pub fn view_window_elements(
    renderer: &mut GlesRenderer,
    window: &Window,
    area: Rectangle<i32, Logical>,
    display: Rectangle<i32, Logical>,
    alpha: f32,
    filter: Filter,
    sharpness: Option<u8>,
    out: &mut Vec<JffElement>,
) {
    let geo = window.geometry();
    if geo.size.w <= 0 || geo.size.h <= 0 {
        return;
    }
    if private::hides_window(window) {
        out.extend(private::black_box(window, area, Place::Desk));
        return;
    }
    // FSR 1 and CAS are a pass over the frame, in front of the picture (the list goes from
    // the front to the back), and only where the picture is made bigger than it was drawn.
    if filter.is_shader() && display.size != geo.size {
        let mode = if filter == Filter::Cas {
            UpscaleMode::Cas
        } else {
            UpscaleMode::Fsr1
        };
        out.push(JffElement::from(FramebufferEffectElement::for_upscale(
            VIEW_UPSCALE.with(Id::clone),
            display,
            UpscaleParams {
                mode,
                input: (geo.size.w as f32, geo.size.h as f32),
                sharpness,
                crop: None,
            },
        )));
    }
    let scale = Scale::from(super::frame_scale::get());
    // The geometry's top left at the origin, as `scaled_window` does, then moved to its slot.
    let from: Point<i32, Physical> =
        Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_physical_precise_round(scale);
    let slot: Point<i32, Physical> = display.loc.to_physical_precise_round(scale);
    // What the window drew, to what the monitor shows: one factor for each side, since a
    // `stretch` does not keep the shape.
    let ratio = Scale::from((
        f64::from(display.size.w) / f64::from(geo.size.w),
        f64::from(display.size.h) / f64::from(geo.size.h),
    ));
    // Not drawn at the monitor's size, so never on the primary plane: the colors of its
    // surfaces are converted like those of any other window.
    let conversions = window
        .toplevel()
        .map(|toplevel| gamut::tree_conversions(toplevel.wl_surface()))
        .unwrap_or_default();
    let alpha_modes = window
        .toplevel()
        .map(|toplevel| super::pixel_alpha::modes(toplevel.wl_surface()))
        .unwrap_or_default();
    let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        window.render_elements(&mut *renderer, from, scale, alpha);
    for surface in surfaces {
        let conversion = gamut::find(&conversions, surface.id());
        let alpha_mode = super::pixel_alpha::find(&alpha_modes, surface.id());
        let stretched = RescaleRenderElement::from_element(
            surface,
            Point::<i32, Physical>::from((0, 0)),
            ratio,
        );
        let placed = RelocateRenderElement::from_element(stretched, slot, Relocate::Relative);
        out.push(
            match gamut::masked(&mut *renderer, None, conversion, alpha_mode) {
                Some(mask) => mask.wrap_thumb(placed),
                None => JffElement::Thumb(placed),
            },
        );
    }
    // The bars: opaque black behind the picture, over the whole monitor. None when the
    // picture fills it (or, with `fill`, reaches past it): there are no bars, and a picture
    // that is exactly the monitor is then the last element, which lets the primary plane
    // scale it.
    let covers = display.loc.x <= area.loc.x
        && display.loc.y <= area.loc.y
        && display.loc.x + display.size.w >= area.loc.x + area.size.w
        && display.loc.y + display.size.h >= area.loc.y + area.size.h;
    if covers {
        return;
    }
    let backdrop: Rectangle<i32, Physical> = area.to_physical_precise_round(scale);
    out.push(JffElement::Solid(SolidColorRenderElement::new(
        VIEW_BACKDROP.with(Id::clone),
        backdrop,
        CommitCounter::default(),
        [0.0, 0.0, 0.0, 1.0],
        Kind::Unspecified,
    )));
}

/// Whether the last [`set_view_filter`] asked for `nearest`, so it is put back once no window
/// asks for it any more.
static VIEW_NEAREST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How what is drawn bigger than it was made is sampled in the frame that is being built:
/// `Some(Nearest)` when a scaled window asks for it, linear otherwise. The renderer keeps the
/// setting between frames, so the call that comes after the last window asking for `nearest`
/// puts it back. Costs nothing while no window has a `scale-resolution`.
pub fn set_view_filter(renderer: &mut GlesRenderer, wanted: Option<Filter>) {
    // FSR 1 reads the texels of the window out of a nearest stretch of it.
    let nearest = matches!(wanted, Some(Filter::Nearest | Filter::Fsr1));
    let was = VIEW_NEAREST.swap(nearest, std::sync::atomic::Ordering::Relaxed);
    if nearest || was {
        let filter = if nearest {
            TextureFilter::Nearest
        } else {
            TextureFilter::Linear
        };
        if let Err(err) = renderer.upscale_filter(filter) {
            tracing::warn!("cannot set the upscale filter: {err:?}");
        }
    }
}

/// A window that is growing or sliding in, drawn like an overview thumbnail: at the origin,
/// scaled around its geometry's top-left, then moved so it stays centered. No popups.
fn scaled_window(
    renderer: &mut GlesRenderer,
    window: &Window,
    surface_loc: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    radius: i32,
    open: OpenFrame,
    out: &mut Vec<JffElement>,
) {
    let scale = Scale::from(super::frame_scale::get());
    let geo = window.geometry();
    let from: Point<i32, Physical> =
        Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_physical_precise_round(scale);
    let size = (
        f64::from(geo.size.w) * open.scale,
        f64::from(geo.size.h) * open.scale,
    );
    let place: Point<i32, Logical> = (
        surface_loc.x + geo.loc.x + ((f64::from(geo.size.w) - size.0) / 2.0).round() as i32,
        surface_loc.y
            + geo.loc.y
            + ((f64::from(geo.size.h) - size.1) / 2.0).round() as i32
            + open.dy,
    )
        .into();
    let slot: Point<i32, Physical> = place.to_physical_precise_round(scale);
    let rounding = if is_flush(window) {
        None
    } else {
        Rounding::new(
            renderer,
            Rectangle::new(place, (size.0.round() as i32, size.1.round() as i32).into()),
            (f64::from(radius) * open.scale).round() as i32,
        )
    };
    // The colors of its surfaces are converted while it grows, like once it has settled.
    let passthrough = gamut::active().is_some_and(|color| color.fullscreen_passthrough);
    let conversions = match window.toplevel() {
        Some(toplevel) if !(passthrough && is_fullscreen(window)) => {
            gamut::tree_conversions(toplevel.wl_surface())
        }
        _ => Vec::new(),
    };
    let alpha_modes = window
        .toplevel()
        .map(|toplevel| super::pixel_alpha::modes(toplevel.wl_surface()))
        .unwrap_or_default();
    let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        window.render_elements(&mut *renderer, from, scale, open.alpha * open.opacity);
    for surface in surfaces {
        let conversion = gamut::find(&conversions, surface.id());
        let alpha_mode = super::pixel_alpha::find(&alpha_modes, surface.id());
        let shrunk = RescaleRenderElement::from_element(
            surface,
            Point::<i32, Physical>::from((0, 0)),
            open.scale,
        );
        let placed = RelocateRenderElement::from_element(shrunk, slot, Relocate::Relative);
        out.push(
            match gamut::masked(&mut *renderer, rounding.as_ref(), conversion, alpha_mode) {
                Some(mask) => mask.wrap_thumb(placed),
                None => JffElement::Thumb(placed),
            },
        );
    }
    // The blur follows the shrunk window and fades in with it, right behind it in the list.
    if let (Some(blur), Some(toplevel)) = (blur, window.toplevel()) {
        let origin = Point::<f64, Logical>::from((
            f64::from(place.x) - f64::from(geo.loc.x) * open.scale,
            f64::from(place.y) - f64::from(geo.loc.y) * open.scale,
        ));
        render_for_surface_faded(
            toplevel.wl_surface(),
            origin,
            open.scale,
            blur.all_windows.then_some(geo),
            1.0,
            blur,
            rounding.as_ref(),
            open.alpha,
            &mut |element| out.push(JffElement::from(element.with_wallpaper_source(snapshot))),
        );
    }
}
