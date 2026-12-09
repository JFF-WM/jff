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
    /// The strips of the containers shown as tabs.
    pub tabs: &'a crate::feature::tabs::TabStrips,
    /// The moment the frame reaches the screen, for animations.
    pub anim_now: std::time::Instant,
    /// The output views, and the outputs of those drawn on this monitor (`shown_views`).
    pub views: &'a crate::feature::output_views::OutputViews,
    pub hosted: &'a [Output],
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
    /// What covers the monitor is a window in the output of a view that fills the monitor 1:1
    /// (`OutputViews::filling`), not a window of the monitor itself.
    pub nested: bool,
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
    let Scene {
        desk,
        config,
        session_lock,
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
        tabs,
        anim_now,
        views,
        hosted,
    } = scene;
    let hdr_space = lit.hdr.as_ref().map(|hdr| hdr.space);
    let mut direct_scanout = false;
    let mut flush_scanout = false;
    let mut hdr_scanout_try: Option<Tried> = None;
    let mut nested = false;
    // Blur is of the wallpaper alone unless `behind-windows` is set: a copy of the frame
    // is taken once the background layers are drawn, and the window blurs read that.
    let blur_config = (!config.blur().off).then(|| config.blur());
    let snapshot = blur_config
        .filter(|b| !b.behind_windows)
        .map(|_| WallpaperSnapshot::for_output(&lit.output.name()));
    if locked {
        // locked: lock surface only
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
        // A view that shows its output 1:1 over the whole monitor, with a window that fills
        // that output, is a cover too: the view is in front of every window of the monitor and
        // opaque, so what the monitor shows is that window. Whether it reaches the plane is
        // decided below (SDR only, an HDR frame is composited), the panels it hides are not.
        let nested_kind = if overview_here.is_none() && !fullscreen_covers(desk, rect) {
            views
                .filling(hosted, rect, scale.x)
                .map(|view| (view, crate::feature::outputs::output_rect(&view.output)))
                .and_then(|(view, area)| {
                    if fullscreen_covers(desk, area) {
                        Some((view, true))
                    } else if flush_covers(desk, area) {
                        Some((view, false))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let nested_view = nested_kind.map(|(view, _)| view);
        let nested_fullscreen = nested_kind.is_some_and(|(_, fullscreen)| fullscreen);
        nested = nested_view.is_some();
        let covering =
            overview_here.is_none() && (fullscreen_covers(desk, rect) || nested_fullscreen);
        nerd.overview = overview_here.is_some();
        // A zoomed frame is drawn from a texture of its own, so a window can't go to the plane.
        direct_scanout = hdr_space.is_none() && covering && !nerd.overlay && !zoomed;
        // `ALLOW_PRIMARY_PLANE_SCANOUT` takes only a buffer in the swapchain's format, and
        // an opaque client buffer is exported as XRGB, which never matches the ARGB
        // swapchain. A maximized window that fills the monitor needs `_ANY` like a
        // fullscreen one, or it is never scanned out.
        let flush_cover = overview_here.is_none()
            && (flush_covers(desk, rect) || (nested_view.is_some() && !nested_fullscreen));
        flush_scanout =
            hdr_space.is_none() && !direct_scanout && flush_cover && !nerd.overlay && !zoomed;
        // The overlay's verdict counts a maximized window that fills the monitor too.
        nerd.covering = covering || flush_cover;
        if nerd.overlay && hdr_space.is_none() {
            // without the overlay the frame would be tried on the plane
            nerd.alt = Some(nerd.covering);
        }
        let mut scanout_blocked = None;
        // The light levels the connector should state: the client's while its buffer goes to the plane.
        let mut content = (None, None);
        if hdr_space.is_some() && hdr_pq && covering {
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
        let with_nested: Vec<Rect>;
        let fullscreen_here: &[Rect] = if nested_fullscreen {
            with_nested = fullscreen.iter().copied().chain([rect]).collect();
            &with_nested
        } else {
            fullscreen
        };
        let above = layers_above(fullscreen_here, rect, overview_here.is_some());
        elements.extend(layer_elements(
            &mut *renderer,
            &lit.output,
            above,
            blur,
            config.blur_layers(),
            config.popup_radius(),
        ));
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
            ));
        }
        // Set when a window in front hides everything behind it, see `hides_everything`.
        let mut hidden_below = false;
        if let Some(plan) = overview_here {
            // The output views of the monitor are thumbnails of their outputs in the grid.
            let view_frame = crate::feature::output_views::render::ViewFrame {
                desk,
                config,
                focused,
                host: rect,
                scale,
                color,
                now: anim_now,
                animate: false,
            };
            elements.extend(overview_elements(
                &mut *renderer,
                plan,
                origin,
                blur,
                snapshot.as_ref(),
                Some((views, &view_frame)),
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
            // Output views are windows: each one is drawn in the stack where its topmost window
            // is (`view_rank`), in front of the windows below it and behind those above it.
            // Under a fullscreen window that covers the monitor (`hosted` is empty then) there
            // are none, so that window can be scanned out. A view that fills the monitor 1:1 and
            // holds a covering window is drawn alone, as that window and the overlay layer in
            // front of it: the same thing, one level in.
            let view_frame = crate::feature::output_views::render::ViewFrame {
                desk,
                config,
                focused,
                host: rect,
                scale,
                color,
                now,
                animate: true,
            };
            let mut pending: Vec<(i64, &crate::feature::output_views::OutputView)> = Vec::new();
            if nested_view.is_some() || !covering {
                pending = crate::feature::output_views::stacked(
                    desk,
                    views.iter().filter(|view| hosted.contains(&view.output)),
                );
            }
            let mut backdrop =
                crate::feature::containers::Backdrop::of_focused(config, desk, focused);
            // A window whose opaque region covers the monitor hides the windows behind it
            // (and the wallpaper), which then need not be collected.
            let frame_px = crate::feature::outputs::frame_size(&lit.output);
            for entry in desk.top_down() {
                // The view in front hides every window of the monitor.
                if nested_view.is_some() {
                    break;
                }
                // The views above this window in the stack go first.
                if !pending.is_empty() {
                    let entry_rank = desk
                        .all_top_down()
                        .position(|other| std::ptr::eq(other, entry))
                        .map_or(i64::MAX, |i| 2 * i as i64);
                    while pending.first().is_some_and(|(rank, _)| *rank < entry_rank) {
                        let (_, view) = pending.remove(0);
                        crate::feature::output_views::render::view_elements(
                            &mut *renderer,
                            view,
                            &view_frame,
                            false,
                            elements,
                        );
                    }
                }
                // A tabbed container shows one window.
                if desk.inactive_tab(entry) {
                    continue;
                }
                let geo = entry.window.geometry();
                let drawn = crate::feature::containers::drawn_pos(desk, entry);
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
                let first_of_window = elements.len();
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
                    .with_opacity(entry.opacity),
                    elements,
                );
                // The strip of a tabbed container goes right behind its shown window.
                if let Some(container) = entry.container {
                    // On the side, each tab has a picture of its window, in front of the strip.
                    crate::feature::tabs::thumb_elements_of(
                        &mut *renderer,
                        desk,
                        container,
                        origin,
                        config.tabs().radius,
                        tabs.carried(),
                        elements,
                    );
                    tabs.elements(&mut *renderer, container, origin, scale.x, elements);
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

            // The views below every window that was drawn, unless a window in front hid them.
            // The view in front of everything is drawn as the cover when it holds one.
            if !hidden_below {
                for (_, view) in std::mem::take(&mut pending) {
                    let cover =
                        nested_fullscreen && nested_view.is_some_and(|nested| nested.id == view.id);
                    crate::feature::output_views::render::view_elements(
                        &mut *renderer,
                        view,
                        &view_frame,
                        cover,
                        elements,
                    );
                    // Nothing behind the cover is in the frame.
                    if nested_view.is_some_and(|nested| nested.id == view.id) {
                        break;
                    }
                }
            }
        }
        // Wallpapers and desktop widgets are behind everything. With blur on they stay: a window
        // in front of the one that hides them may blur the copy of the wallpaper.
        if !(direct_scanout
            || hdr_scanout_try.is_some()
            || ((hidden_below || nested_view.is_some()) && blur.is_none()))
        {
            // The wallpaper copy sits between the bottom and background layers.
            elements.extend(below_windows_elements(
                &mut *renderer,
                &lit.output,
                blur,
                config.blur_layers(),
                snapshot.as_ref().map(|s| (s, (rect.2, rect.3).into())),
                !(blur.is_some() && overview_here.is_some_and(|p| p.draws_bottom_layer())),
            ));
        }
    }
    SceneFlags {
        direct_scanout,
        flush_scanout,
        hdr_scanout_try,
        nested,
    }
}
