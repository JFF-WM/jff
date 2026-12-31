//! Collecting what a monitor shows: lock screen or frozen screenshot, or the overview, layers and
//! windows, front to back. Reads the compositor through [`Scene`], so it can run while the
//! renderer and the monitor are borrowed out of the backend.

use super::super::*;
use super::stats::NerdFrame;
use crate::primitives::layout::Rect;
use smithay::backend::renderer::element::Element;

/// Whether one of `elements` has an opaque region that covers the whole monitor (`size` pixels),
/// so that everything behind them is hidden. It asks what `OutputDamageTracker` asks to leave
/// hidden elements out of the draw, so the two agree: a translucent window, rounded corners
/// or a margin report no such region. This only saves collecting what the tracker would skip.
fn hides_everything(elements: &[JffElement], scale: Scale<f64>, size: (i32, i32)) -> bool {
    let screen = Rectangle::<i32, Physical>::from_size(Size::from(size));
    elements.iter().any(|element| {
        let at = element.geometry(scale);
        element.opaque_regions(scale).iter().any(|region| {
            let mut region = *region;
            region.loc += at.loc;
            region.contains_rect(screen)
        })
    })
}

/// What the scene is built from, read only.
#[derive(Clone, Copy)]
pub(super) struct Scene<'a> {
    pub desk: &'a Desk<Window>,
    pub config: &'a Config,
    pub session_lock: &'a crate::protocol::session_lock::SessionLock,
    /// The picture-in-picture surfaces, drawn above the windows.
    pub pips: &'a crate::protocol::xdg_pip::XdgPip,
    pub overlays: &'a crate::protocol::xdg_overlay::XdgOverlays,
    /// The window the user works in.
    pub focused: Option<&'a Window>,
    /// An area screenshot is open on this monitor.
    pub frozen: Option<&'a crate::feature::screenshot::ScreenshotUi>,
    pub overview: Option<&'a crate::feature::overview_mode::OverviewPlan>,
    /// The monitors a fullscreen window covers, and this monitor's rectangle.
    pub fullscreen: &'a [Rect],
    pub rect: Rect,
    pub origin: Point<i32, Logical>,
    pub scale: Scale<f64>,
    /// What the monitor shows, for the surfaces drawn.
    pub color: Option<crate::protocol::color_management::OutputColor>,
    /// A window goes to the plane as the client coded it, which only matches a PQ signal.
    pub hdr_pq: bool,
    pub locked: bool,
    pub zoomed: bool,
    /// Input method candidates are on screen.
    pub popups: bool,
    /// Toasts are on screen.
    pub toasts: bool,
    /// The damage view draws over everything.
    pub damage_view: bool,
    /// The strips of the containers shown as tabs.
    pub tabs: &'a crate::feature::tabs::TabStrips,
    /// The moment the frame reaches the screen, for animations.
    pub anim_now: std::time::Instant,
    /// Workspaces sliding along with the fingers on this monitor.
    pub slide: Option<crate::feature::workspaces::SlideView>,
    /// How far each tiled window is from its place while it glides there after a reflow.
    pub tile_anim: &'a crate::primitives::tile_anim::Tracker<crate::desk::WindowId>,
}

/// How the elements collected may go to the display.
pub(super) struct SceneFlags {
    /// A fullscreen window exactly the size of the monitor hides everything behind it. The
    /// frame then holds only that window (plus cursor and overlay layer), so DrmCompositor
    /// can show the client's buffer on the primary plane without a copy.
    pub direct_scanout: bool,
    /// A maximized window drawn flush that fills the monitor: its buffer may take the primary
    /// plane, but the frame is built as usual (toasts, panels and popups stay).
    pub flush_scanout: bool,
    /// An HDR output whose fullscreen window is tried on the primary plane this frame.
    pub hdr_scanout_try: Option<Tried>,
    /// A scaled window asks for `nearest` sampling: no plane may take it, they all filter
    /// linearly.
    pub software_scale: bool,
    /// A scaled window (`scale-resolution`, `nested-x`) covers the monitor and was left for the
    /// primary plane to scale, so the frame holds nothing else of it. When the plane does not
    /// take it, the compositor draws the frame (logged by `submit_plain`).
    pub plane_scaled: bool,
}

/// Put the scene of the monitor `lit` into `elements`, behind what is there already (cursor,
/// drag icons, input popups). What the stats overlay learns on the way goes into `nerd`.
pub(super) fn collect_scene_elements(
    renderer: &mut GlesRenderer,
    lit: &mut TtyOutput,
    closing: &mut Vec<crate::feature::window_anim::Ghost>,
    nerd: &mut NerdFrame,
    elements: &mut Vec<JffElement>,
    scene: Scene<'_>,
) -> SceneFlags {
    crate::zone!("frame: collect scene");
    let Scene {
        desk,
        config,
        session_lock,
        pips,
        overlays,
        focused,
        frozen,
        overview,
        fullscreen,
        rect,
        origin,
        scale,
        color,
        hdr_pq,
        locked,
        zoomed,
        popups,
        toasts,
        damage_view,
        tabs,
        anim_now,
        slide,
        tile_anim,
    } = scene;
    let hdr_space = lit.hdr.as_ref().map(|hdr| hdr.space);
    let mut direct_scanout = false;
    let mut flush_scanout = false;
    let mut software_scale = false;
    let mut plane_scaled_try = false;
    let mut hdr_scanout_try: Option<Tried> = None;
    // Blur is of the wallpaper alone unless `behind-windows` is set: a copy of the frame
    // is taken once the background layers are drawn, and the window blurs read that. Panels and
    // menus read it with `layers-wallpaper-only`.
    let blur_config = (!config.blur().off).then(|| config.blur());
    let wallpaper = blur_config
        .filter(|b| b.needs_wallpaper_copy())
        .map(|_| WallpaperSnapshot::for_output(&lit.output.name()));
    let snapshot = wallpaper.clone().filter(|_| !config.blur().behind_windows);
    let layer_snapshot = wallpaper
        .clone()
        .filter(|_| config.blur().layers_wallpaper_only);
    if locked {
        // locked: lock surface only, and what types into it
        elements.extend(crate::protocol::session_lock::lock_keyboard_elements(
            &mut *renderer,
            session_lock,
            &lit.output,
            scale,
        ));
        elements.extend(crate::protocol::session_lock::lock_surface_elements(
            &mut *renderer,
            session_lock,
            &lit.output,
            scale,
        ));
    } else if let Some(ui) = frozen {
        elements.extend(screenshot_elements(&mut *renderer, ui));
    } else {
        // the monitor showing the overview draws thumbnails instead of windows
        let overview_here = overview.filter(|plan| plan.output == lit.output);
        // a thumbnail dragged onto another monitor stays on top there
        if overview_here.is_none() {
            if let Some(plan) = overview {
                elements.extend(overview_drag_elements(
                    &mut *renderer,
                    plan,
                    origin,
                    rect,
                    blur_config,
                    snapshot.as_ref(),
                ));
            }
        }
        // With a fullscreen window on top only the overlay layer stays in front of it.
        // An HDR output composites into its own texture, so a window goes to the plane only
        // when `hdr_scanout::decide` says its buffer can reach the panel as it is.
        // Windows that slide are not where a plane could take them from.
        let covering = overview_here.is_none()
            && slide.is_none()
            && !tile_anim.active(anim_now)
            && fullscreen_covers(desk, rect);
        nerd.overview = overview_here.is_some();
        // A zoomed frame is drawn from a texture of its own, so a window can't go to the plane.
        // A scaled window (`scale-resolution`, `nested-x`) covers the monitor but its buffer is
        // not the size of it. The primary plane can scale it when its picture fills the
        // monitor and the window asks for `linear`, which is how a plane samples. A picture
        // with bars is composited, and may still take an overlay plane that scales it. The
        // atomic test decides, and a plane that cannot do it leaves the frame to the compositor.
        let scaled_view = if covering {
            cover_view(desk, rect)
        } else {
            None
        };
        let scaled_cover = scaled_view.is_some();
        // An overlay has to be composited over its window.
        let overlaid = fullscreen_surface(desk, rect).is_some_and(|s| overlays.covers(&s));
        let plane_scaled = scaled_view.is_some_and(|(view, display)| {
            view.filter == crate::primitives::view_scale::Filter::Linear && display == rect
        });
        direct_scanout = hdr_space.is_none()
            && covering
            && !overlaid
            && (!scaled_cover || plane_scaled)
            && !nerd.overlay
            && !damage_view
            && !zoomed;
        plane_scaled_try = direct_scanout && scaled_cover;
        // `ALLOW_PRIMARY_PLANE_SCANOUT` takes only a buffer in the swapchain's format, and
        // an opaque client buffer is exported as XRGB, which never matches the ARGB
        // swapchain. A maximized window that fills the monitor needs `_ANY` like a
        // fullscreen one, or it is never scanned out.
        let flush_cover = overview_here.is_none()
            && slide.is_none()
            && !tile_anim.active(anim_now)
            && flush_covers(desk, rect);
        flush_scanout = hdr_space.is_none()
            && !direct_scanout
            && flush_cover
            && !overlaid
            && !scaled_cover
            && !nerd.overlay
            && !damage_view
            && !zoomed;
        // The overlay's verdict counts a maximized window that fills the monitor too.
        nerd.covering = covering || flush_cover;
        if nerd.overlay && hdr_space.is_none() {
            // without the overlay the frame would be tried on the plane
            nerd.alt = Some(nerd.covering);
        }
        let mut scanout_blocked = None;
        // The light levels the connector should state: the client's while its buffer goes to the plane.
        let mut content = (None, None);
        if hdr_space.is_some() && hdr_pq && covering && !overlaid {
            if let Some(surface) = fullscreen_surface(desk, rect) {
                let (tag, buffer_format) = surface_scanout_facts(&surface);
                let current = lit.compositor.current_color_state();
                let facts = Facts {
                    covering,
                    over: if layers_shown(&lit.output, layers_above(fullscreen, rect, false)) {
                        Some(Over::Layer)
                    } else if popups {
                        Some(Over::Popup)
                    } else if !elements.is_empty() {
                        Some(Over::Cursor)
                    } else if toasts {
                        Some(Over::Toast)
                    } else if nerd.overlay {
                        Some(Over::StatsOverlay)
                    } else {
                        None
                    },
                    // A night light tint is drawn by the final pass, which the plane skips.
                    effects: !crate::render::effects::yuv::corrections(&surface).is_empty()
                        || !crate::render::effects::pixel_alpha::modes(&surface).is_empty()
                        || lit.night_gain != [1.0; 3]
                        || zoomed,
                    // Skipping these would make the picture jump when a popup comes and goes.
                    adjusted: lit
                        .hdr
                        .as_ref()
                        .is_some_and(|hdr| hdr.pass.changes_picture())
                        || tag.is_some_and(|tag| {
                            crate::protocol::window_sdr::of(&surface).changes(&tag)
                        }),
                    tag,
                    buffer_format,
                    swapchain_format: lit.compositor.format() as u32,
                    signalled: current == lit.compositor.pending_color_state()
                        && current == lit.color_target,
                };
                if nerd.overlay {
                    let without = Facts {
                        over: facts.over.filter(|over| *over != Over::StatsOverlay),
                        ..facts
                    };
                    nerd.alt = Some(hdr_scanout::decide(&without).is_ok());
                }
                let key = Tried {
                    surface: surface.id().protocol_id(),
                    format: buffer_format,
                    subsurfaces: surface_count(&surface),
                };
                match hdr_scanout::decide(&facts) {
                    Ok(()) => {
                        lit.hdr_scanout.reason = None;
                        if key.was_declined(lit.hdr_scanout.declined) {
                            scanout_blocked = Some(None);
                        } else {
                            hdr_scanout_try = Some(key);
                            content = facts
                                .tag
                                .map_or((None, None), |tag| (tag.max_cll, tag.max_fall));
                        }
                    }
                    // The levels are on their way to the connector, keep them until they land.
                    Err(Decline::SignalPending) => {
                        content = lit.hdr_content;
                        scanout_blocked = Some(Some(Decline::SignalPending));
                    }
                    Err(decline) => scanout_blocked = Some(Some(decline)),
                }
            }
        }
        if hdr_space.is_some() && !covering {
            lit.hdr_scanout = HdrScanout::default();
        }
        if content != lit.hdr_content {
            lit.hdr_content = content;
            if let Some(plan) = lit.hdr_plan {
                lit.color_target = hdr_color_state(&plan.with_content(content.0, content.1));
                lit.color_dirty = true;
                lit.queue_redraw();
            }
        }
        if let Some(reason) = scanout_blocked.flatten() {
            if nerd.window.is_some() {
                nerd.decline = Some(reason.to_string());
            }
            if lit.hdr_scanout.reason != Some(reason) {
                lit.hdr_scanout.reason = Some(reason);
                if reason.is_notable() {
                    tracing::info!(
                        "monitor {}: a PQ window is not scanned out while HDR: {reason}",
                        lit.output.name()
                    );
                } else {
                    tracing::debug!(
                        "monitor {}: no direct scanout while HDR: {reason}",
                        lit.output.name()
                    );
                }
            }
        }
        // Blur is opt-in, and never with a window going straight to the primary plane: the
        // blur needs the frame composited.
        let blur = (!direct_scanout && hdr_scanout_try.is_none() && !config.blur().off)
            .then(|| config.blur());
        if let Some(plan) = overview_here {
            elements.extend(overview_ripple_elements(&mut *renderer, plan));
        }
        let above = layers_above(fullscreen, rect, overview_here.is_some());
        elements.extend(layer_elements(
            &mut *renderer,
            &lit.output,
            above,
            blur,
            config.blur_layers(),
            config.popup_radius(),
            layer_snapshot.as_ref(),
        ));
        // picture-in-picture surfaces: above the windows, below the top and overlay layers
        if !(direct_scanout || hdr_scanout_try.is_some()) {
            elements.extend(crate::protocol::xdg_pip::pip_elements(
                &mut *renderer,
                pips,
                rect,
                origin,
                scale,
            ));
        }
        // popups of layers below the windows draw above them, except over a fullscreen
        // window: only the overlay layer is in front of that
        if !(direct_scanout || hdr_scanout_try.is_some()) {
            elements.extend(layer_popup_elements(
                &mut *renderer,
                &lit.output,
                &BELOW_WINDOWS,
                blur,
                config.blur_layers(),
                config.popup_radius(),
                layer_snapshot.as_ref(),
            ));
        }
        // Set when a window in front hides everything behind it, see `hides_everything`.
        let mut hidden_below = false;
        // The sampling a fullscreen window with a `scale-resolution` asks for in this frame.
        let mut view_filter = None;
        if let Some(plan) = overview_here {
            elements.extend(overview_elements(
                &mut *renderer,
                plan,
                origin,
                blur,
                snapshot.as_ref(),
            ));
        } else {
            let radius = config.radius();
            let popup_radius = config.popup_radius();
            let border = config.border();
            let animate = config.window_animations();
            let (open_time, close_time) = config.window_animation_times();
            let open_style = config.window_open_style();
            let now = anim_now;
            // windows that were just closed, fading out, are on top
            crate::feature::window_anim::ghost_elements(
                &mut *renderer,
                closing,
                desk.current_on(&lit.output.name()),
                origin,
                close_time,
                now,
                elements,
            );
            let mut backdrop =
                crate::feature::containers::Backdrop::of_focused(config, desk, focused);
            // A window whose opaque region covers the monitor hides the windows behind it
            // (and the wallpaper), which then need not be collected.
            let frame_px = crate::feature::outputs::frame_size(&lit.output);
            // While workspaces slide, the shown one and its neighbour, each moved sideways.
            let output_name = lit.output.name();
            let stack = crate::feature::workspaces::slide_stack(desk, slide, &output_name);
            for (entry, slid) in stack {
                // A tabbed container shows one window.
                if desk.inactive_tab(entry) {
                    continue;
                }
                let geo = entry.window.geometry();
                let drawn = crate::feature::containers::drawn_pos(desk, entry);
                // a reflow in progress: the window is still on its way to where the layout put it
                let glide = tile_anim.offset(entry.id, anim_now);
                let drawn = (drawn.0 + slid + glide.0, drawn.1 + glide.1);
                // what belongs to the window besides its own surfaces is placed from here
                let slid_origin = origin - Point::<i32, Logical>::from((slid + glide.0, glide.1));
                if let Some(backdrop) = backdrop.as_mut() {
                    if backdrop.hides(entry, drawn, (geo.size.w, geo.size.h)) {
                        continue;
                    }
                }
                let window_origin: Point<i32, Logical> = Point::from(drawn) - geo.loc;
                let bbox = entry.window.bbox();
                let area = (
                    window_origin.x + bbox.loc.x,
                    window_origin.y + bbox.loc.y,
                    bbox.size.w,
                    bbox.size.h,
                );
                // on another monitor
                if !layout::intersects(area, rect) {
                    continue;
                }
                let size = entry.window.geometry().size;
                let is_covering = (drawn.0, drawn.1, size.w, size.h) == rect;
                if entry.view_display(rect).is_none() {
                    overlays.elements(
                        &mut *renderer,
                        &entry.window,
                        Point::from(drawn) - origin,
                        scale,
                        entry.opacity,
                        elements,
                    );
                }
                let first_of_window = elements.len();
                // A fullscreen window with a `scale-resolution` draws at a render size of its
                // own, stretched to the monitor.
                let scaled = entry.view_display(rect);
                if let (Some(display), Some(view)) = (scaled, entry.view) {
                    view_filter = Some(view.filter);
                    let relative = |(x, y, w, h): (i32, i32, i32, i32)| {
                        Rectangle::<i32, Logical>::new(
                            (x - origin.x + slid, y - origin.y).into(),
                            (w, h).into(),
                        )
                    };
                    crate::render::effects::background_effect::view_window_elements(
                        &mut *renderer,
                        &entry.window,
                        relative(rect),
                        relative(display),
                        entry.opacity,
                        view.filter,
                        view.sharpness,
                        elements,
                    );
                } else {
                    // Popups and the window, each with its blur right behind it. A window tried on
                    // the primary plane is not converted: its buffer goes to the panel as it is.
                    window_elements(
                        &mut *renderer,
                        &entry.window,
                        window_origin - origin,
                        config.blur_for_window(
                            blur,
                            &crate::feature::overview_mode::app_id_of(&entry.window),
                        ),
                        snapshot.as_ref(),
                        radius,
                        popup_radius,
                        if hdr_scanout_try.is_some() && is_covering {
                            None
                        } else {
                            color
                        },
                        BorderPaint::of(border, &entry.window, focused),
                        (if animate {
                            crate::feature::window_anim::open_frame(
                                open_style,
                                entry.shown,
                                now,
                                open_time,
                            )
                        } else {
                            crate::feature::window_anim::OpenFrame::DONE
                        })
                        .with_opacity(entry.opacity)
                        .with_csd(entry.csd),
                        elements,
                    );
                }
                // The strip of a tabbed container goes right behind its shown window.
                if let Some(container) = entry.container {
                    // On the side, each tab has a picture of its window, in front of the strip.
                    crate::feature::tabs::thumb_elements_of(
                        &mut *renderer,
                        desk,
                        container,
                        slid_origin,
                        config.tabs().radius,
                        tabs.carried(),
                        elements,
                    );
                    tabs.elements(
                        &mut *renderer,
                        container,
                        slid_origin,
                        scale.x,
                        config.tabs().radius,
                        blur,
                        snapshot.as_ref(),
                        elements,
                    );
                }
                // nothing below the covering window goes in the frame
                if is_covering {
                    if direct_scanout || hdr_scanout_try.is_some() {
                        break;
                    }
                }
                if let Some(size) = frame_px {
                    if hides_everything(&elements[first_of_window..], scale, size) {
                        hidden_below = true;
                        break;
                    }
                }
            }
        }
        crate::render::effects::background_effect::set_view_filter(&mut *renderer, view_filter);
        // `nearest` is not what a plane does: the scaled picture stays in the frame.
        software_scale = view_filter
            .is_some_and(|filter| filter != crate::primitives::view_scale::Filter::Linear);
        // Wallpapers and desktop widgets are behind everything. With blur on they stay: a window
        // in front of the one that hides them may blur the copy of the wallpaper.
        if !(direct_scanout || hdr_scanout_try.is_some() || (hidden_below && blur.is_none())) {
            // The wallpaper copy sits between the bottom and background layers.
            elements.extend(below_windows_elements(
                &mut *renderer,
                &lit.output,
                blur,
                config.blur_layers(),
                wallpaper.as_ref().map(|s| (s, (rect.2, rect.3).into())),
                !(blur.is_some() && overview_here.is_some_and(|p| p.draws_bottom_layer())),
            ));
        }
    }
    SceneFlags {
        direct_scanout,
        flush_scanout,
        hdr_scanout_try,
        software_scale,
        plane_scaled: plane_scaled_try && direct_scanout,
    }
}
