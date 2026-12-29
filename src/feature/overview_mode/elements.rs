//! Render elements of the overview: thumbnails, badges, the workspace wall, the backdrop.

use super::*;
use crate::render::private::{self, Place};

/// Push the app icon badge of thumbnail `index`: at the bottom centre of it, scaled with it. Call
/// before the thumbnail's own elements, which come after what is in front of them.
pub(super) fn badge_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    index: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (Some(Some(buffer)), Some((_, thumb))) = (plan.badges.get(index), plan.thumbs.get(index))
    else {
        return;
    };
    let carried = plan.badge_carry.is_some_and(|(n, _)| n == index);
    let buffer = match (&plan.carry_badge, carried) {
        (Some(own), true) => own,
        _ => buffer,
    };
    let Some((x, y, full, _)) = overview::badge_rect(thumb.rect()) else {
        return;
    };
    // While carried the icon shrinks (to `CARRY_ICON_SCALE`) and moves to the centre.
    let mix = plan
        .badge_carry
        .filter(|(n, _)| *n == index)
        .map_or(0.0, |(_, mix)| mix);
    let side = ((f64::from(full) * (1.0 - (1.0 - CARRY_ICON_SCALE) * mix)).round() as i32).max(1);
    let x = x + (full - side) / 2;
    let centre = thumb.pos.1 + (thumb.size.1 - side) / 2;
    let y = y + (full - side) / 2;
    // With a title below it the icon sits higher, to make room for the text.
    let title = plan.title.as_ref().filter(|(n, ..)| *n == index);
    let y = match title {
        Some((_, _, (_, height))) => {
            thumb.pos.1 + thumb.size.1 - TITLE_BOTTOM_GAP - height - TITLE_ICON_GAP - side
                + (full - side) / 2
        }
        None => y,
    };
    let y = y + (f64::from(centre - y) * mix).round() as i32;
    // The picture has a shadow margin around the badge, scaled by the same factor.
    let margin = (f64::from(search_ui::BADGE_MARGIN) * f64::from(side)
        / f64::from(search_ui::BADGE_BODY))
    .round() as i32;
    // The picture is drawn at its own size and shrunk or grown by a rescale element: a scaled
    // memory element has its damage in picture pixels, so only the top-left part got redrawn.
    let corner = Point::<i32, Physical>::from((x - margin - origin.x, y - margin - origin.y));
    let zoom = f64::from(side + 2 * margin) / f64::from(search_ui::BADGE_PICTURE);
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        corner.to_f64(),
        buffer,
        Some(plan.badge_alpha),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::ScaledMemory(
            RescaleRenderElement::from_element(element, corner, zoom),
        )),
        Err(err) => tracing::warn!("error drawing an app icon in the overview: {err:?}"),
    }
    // The title of the selected thumbnail: centred below the icon, near the bottom edge.
    if let Some((_, title, (width, height))) = title {
        let at: Point<f64, Physical> = (
            f64::from(thumb.pos.0 + (thumb.size.0 - width) / 2 - origin.x),
            f64::from(thumb.pos.1 + thumb.size.1 - TITLE_BOTTOM_GAP - height - origin.y),
        )
            .into();
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            at,
            title,
            Some(plan.badge_alpha),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::Memory(element)),
            Err(err) => tracing::warn!("error drawing a title in the overview: {err:?}"),
        }
    }
}

/// Push the close button of thumbnail `index` if it is the selected one: in the top right corner
/// of it. Call before the thumbnail's own elements, like `badge_elements`.
pub(super) fn close_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    index: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (Some((n, buffer)), Some((_, thumb))) = (&plan.close, plan.thumbs.get(index)) else {
        return;
    };
    if *n != index {
        return;
    }
    let Some((x, y, side, _)) = overview::close_rect(thumb.rect()) else {
        return;
    };
    let margin = search_ui::close_margin(side);
    let corner = Point::<i32, Physical>::from((x - margin - origin.x, y - margin - origin.y));
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        corner.to_f64(),
        buffer,
        Some(plan.badge_alpha),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::Memory(element)),
        Err(err) => tracing::warn!("error drawing a close button in the overview: {err:?}"),
    }
}

/// Push the urgent badge of thumbnail `index` if its window asked for attention: in the top left
/// corner of it. Call before the thumbnail's own elements, like `badge_elements`.
pub(super) fn urgent_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    index: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (Some((_, buffer)), Some((_, thumb))) = (
        plan.urgent.iter().find(|(n, _)| *n == index),
        plan.thumbs.get(index),
    ) else {
        return;
    };
    let Some((x, y, side, _)) = overview::urgent_rect(thumb.rect()) else {
        return;
    };
    let margin = search_ui::close_margin(side);
    let corner = Point::<i32, Physical>::from((x - margin - origin.x, y - margin - origin.y));
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        corner.to_f64(),
        buffer,
        Some(plan.badge_alpha),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::Memory(element)),
        Err(err) => tracing::warn!("error drawing an urgent badge in the overview: {err:?}"),
    }
}

/// Push the render elements for one thumbnail, placed relative to `origin`.
pub(crate) fn thumb_elements(
    renderer: &mut GlesRenderer,
    window: &Window,
    thumb: &Thumb,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    radius: i32,
    out: &mut Vec<JffElement>,
    snapshot: Option<&WallpaperSnapshot>,
) {
    thumb_elements_faded(
        renderer, window, thumb, origin, blur, radius, 1.0, out, snapshot,
    );
}

/// [`thumb_elements`] drawn at `alpha` (1.0 is the thumbnail as it is), for a window that fades
/// in and out with the overview. Its blur fades with it.
pub(crate) fn thumb_elements_faded(
    renderer: &mut GlesRenderer,
    window: &Window,
    thumb: &Thumb,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    radius: i32,
    alpha: f32,
    out: &mut Vec<JffElement>,
    snapshot: Option<&WallpaperSnapshot>,
) {
    // The thumbnail's corners shrink with it: its rectangle on screen and the radius times the
    // scale. Fullscreen windows are square, as they are live.
    let rounding = if is_flush(window) {
        None
    } else {
        thumb_rounding(
            renderer,
            thumb.rect(),
            origin,
            (f64::from(radius) * thumb.scale).round() as i32,
        )
    };
    thumb_elements_masked(
        renderer, window, thumb, origin, blur, rounding, alpha, out, snapshot,
    );
}

/// A mask that keeps what is in `rect`, with corners of `radius` pixels on the screen.
pub(crate) fn thumb_rounding(
    renderer: &mut GlesRenderer,
    rect: Rect,
    origin: Point<i32, Logical>,
    radius: i32,
) -> Option<Rounding> {
    Rounding::new(
        renderer,
        Rectangle::new(
            (rect.0 - origin.x, rect.1 - origin.y).into(),
            (rect.2, rect.3).into(),
        ),
        radius,
    )
}

/// The picture of a window on a tab. `radius` is that of the windows.
fn tab_thumb_elements(
    renderer: &mut GlesRenderer,
    tab: &TabThumb,
    origin: Point<i32, Logical>,
    radius: i32,
    alpha: f32,
    out: &mut Vec<JffElement>,
) {
    let (window, thumb) = (&tab.window, &tab.thumb);
    let Some((clip, corner)) = tab.clip else {
        thumb_elements_faded(
            renderer, window, thumb, origin, None, radius, alpha, out, None,
        );
        return;
    };
    let rounding = thumb_rounding(renderer, clip, origin, corner);
    thumb_elements_masked(
        renderer, window, thumb, origin, None, rounding, alpha, out, None,
    );
}

/// [`thumb_elements_faded`] with the corners `rounding` cuts.
pub(crate) fn thumb_elements_masked(
    renderer: &mut GlesRenderer,
    window: &Window,
    thumb: &Thumb,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    rounding: Option<Rounding>,
    alpha: f32,
    out: &mut Vec<JffElement>,
    snapshot: Option<&WallpaperSnapshot>,
) {
    if private::hides_window(window) {
        let rect = thumb.rect();
        let local = Rectangle::new(
            (rect.0 - origin.x, rect.1 - origin.y).into(),
            (rect.2, rect.3).into(),
        );
        out.extend(private::black_box(window, local, Place::Thumbnail));
        return;
    }
    let scale = Scale::from(crate::render::effects::frame_scale::get());
    // Draw the window at (0, 0) with its geometry corner, shrink it around that corner, then
    // move the result to its slot.
    let geo = window.geometry();
    let loc: Point<i32, Physical> =
        Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_physical_precise_round(scale);
    let slot: Point<i32, Physical> =
        Point::<i32, Logical>::from((thumb.pos.0 - origin.x, thumb.pos.1 - origin.y))
            .to_physical_precise_round(scale);
    // Alpha 1.0 is the thumbnail's own: a client's fade (wp_alpha_modifier_v1) is applied per
    // surface on top, so a faded window stays faded here, as it is what the user sees live.
    // A thumbnail shows the colors of the live window: converted to the monitor's like it.
    let conversions = match window.toplevel() {
        Some(toplevel) => gamut::tree_conversions(toplevel.wl_surface()),
        None => Vec::new(),
    };
    let alpha_modes = window
        .toplevel()
        .map(|toplevel| crate::render::effects::pixel_alpha::modes(toplevel.wl_surface()))
        .unwrap_or_default();
    // The blur of a titlebar the client draws itself goes in front of it, like on the live window.
    if let (Some(toplevel), true) = (window.toplevel(), alpha > 0.0) {
        if let Some(csd) = crate::primitives::csd::of(toplevel.wl_surface()).filter(|csd| csd.blur)
        {
            let base = blur.filter(|blur| !blur.off).unwrap_or(config::Blur {
                off: false,
                ..config::Blur::default()
            });
            let origin_of_surface = Point::<f64, Logical>::from((
                (thumb.pos.0 - origin.x) as f64 - geo.loc.x as f64 * thumb.scale,
                (thumb.pos.1 - origin.y) as f64 - geo.loc.y as f64 * thumb.scale,
            ));
            for (surface, at, area) in crate::render::effects::background_effect::titlebar_surfaces(
                toplevel.wl_surface(),
                csd.height,
            ) {
                render_for_surface_faded(
                    &surface,
                    origin_of_surface + at.to_f64().upscale(Scale::from(thumb.scale)),
                    thumb.scale,
                    Some(area),
                    1.0,
                    base,
                    None,
                    alpha.clamp(0.0, 1.0),
                    &mut |element| {
                        out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
                    },
                );
            }
        }
    }
    let mut surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        window.render_elements(&mut *renderer, loc, scale, alpha);
    // The titlebar the client draws takes `csd-opacity`, like on the live window.
    if let Some((toplevel, csd)) = window.toplevel().and_then(|toplevel| {
        crate::primitives::csd::of(toplevel.wl_surface())
            .filter(|csd| csd.opacity.is_some())
            .map(|csd| (toplevel, csd))
    }) {
        let bars: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                &mut *renderer,
                toplevel.wl_surface(),
                loc,
                scale,
                alpha * csd.opacity.unwrap_or(1.0),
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
    for surface in surfaces {
        let conversion = gamut::find(&conversions, surface.id());
        let alpha_mode = crate::render::effects::pixel_alpha::find(&alpha_modes, surface.id());
        let shrunk = RescaleRenderElement::from_element(
            surface,
            Point::<i32, Physical>::from((0, 0)),
            thumb.scale,
        );
        let placed = RelocateRenderElement::from_element(shrunk, slot, Relocate::Relative);
        out.push(
            match gamut::masked(&mut *renderer, rounding.as_ref(), conversion, alpha_mode) {
                Some(mask) => mask.wrap_thumb(placed),
                None => JffElement::Thumb(placed),
            },
        );
    }
    // The blur goes right behind the thumbnail: after its elements in the list. The window's
    // origin sits at the slot minus its geometry offset, both shrunk with the thumbnail.
    // A window that fades with the overview fades its blur too: without it the window shows the
    // sharp wallpaper through its glass all the animation and the blur pops in at the end.
    if let (Some(blur), Some(toplevel)) = (blur.filter(|_| alpha > 0.0), window.toplevel()) {
        let surface_loc = Point::<f64, Logical>::from((
            (thumb.pos.0 - origin.x) as f64 - geo.loc.x as f64 * thumb.scale,
            (thumb.pos.1 - origin.y) as f64 - geo.loc.y as f64 * thumb.scale,
        ));
        render_for_surface_faded(
            toplevel.wl_surface(),
            surface_loc,
            thumb.scale,
            blur.all_windows.then_some(geo),
            1.0,
            blur,
            rounding.as_ref(),
            alpha.clamp(0.0, 1.0),
            &mut |element| {
                // With a snapshot the blur is of the wallpaper alone, whatever is behind.
                out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
            },
        );
    }
}

/// The ripples at the monitor's top-left corner, while they play. They go in front of the layer
/// surfaces, so the renderers add them before those, right behind the cursor.
pub fn overview_ripple_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
) -> Vec<JffElement> {
    plan.ripple
        .and_then(|elapsed| ripple_element(renderer, elapsed, RIPPLE_COLOR))
        .map(JffElement::Ring)
        .into_iter()
        .collect()
}

/// What belongs to the containers' cells, front to back: the windows under the tabs of the
/// strips on a side, the strips of tabbed containers, then the cells themselves. Of the
/// container being `carried`, which go in front of the workspace wall like its windows do, or
/// of the others.
fn container_cell_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    carried: bool,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    out: &mut Vec<JffElement>,
) {
    // Each strip with the windows under its tabs in front of it, so the windows of a container
    // behind do not cover the strip of the one in front. All in front of their cells and behind
    // the windows' labels.
    for strip in plan
        .tab_strips
        .iter()
        .filter(|strip| strip.carried == carried)
    {
        if strip.alpha <= 0.0 || private::hides_some_tabs() {
            continue;
        }
        for card in &strip.cards {
            card_label_elements(renderer, plan, card, origin, out);
        }
        for thumb in &strip.thumbs {
            tab_thumb_elements(renderer, thumb, origin, plan.radius, strip.alpha, out);
        }
        card_elements(renderer, plan, &strip.cards, origin, out);
        if strip.picture_alpha <= 0.0 {
            continue;
        }
        // The picture is drawn at its own size and shrunk or grown by a rescale element: a
        // memory element given a size has its damage in picture pixels, so only a part of the
        // strip got redrawn and its bottom was cut off.
        let corner = Point::<i32, Physical>::from((strip.at.0 - origin.x, strip.at.1 - origin.y));
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            corner.to_f64(),
            &strip.picture,
            // 1.0 for a strip the desk shows: it is there at full strength when the animation
            // begins and ends.
            Some(strip.picture_alpha),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::ScaledMemory(
                RescaleRenderElement::from_element(element, corner, strip.zoom),
            )),
            Err(err) => tracing::warn!("error drawing a tab strip in the overview: {err:?}"),
        }
    }

    cell_elements(renderer, plan, carried, origin, blur, snapshot, out);
}

/// Thumbnails and highlight, front to back. `origin` is the monitor's top-left in the shared
/// space, elements are placed relative to it.
///
/// `snapshot`: blur the wallpaper copy in it rather than the live frame (`None`: the live
/// frame, so windows behind a thumbnail are blurred too).
pub fn overview_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
) -> Vec<JffElement> {
    crate::zone!("overview_elements");
    let mut out: Vec<JffElement> = Vec::new();

    // The search box and the app list are in front of everything.
    if let Some(search) = &plan.search {
        let panels = std::iter::once((&search.box_buffer, search.box_pos))
            .chain(search.list.as_ref().map(|(buffer, pos)| (buffer, *pos)));
        for (buffer, pos) in panels {
            let loc: Point<f64, Physical> =
                (f64::from(pos.x - origin.x), f64::from(pos.y - origin.y)).into();
            match MemoryRenderBufferRenderElement::from_buffer(
                &mut *renderer,
                loc,
                buffer,
                Some(search.alpha),
                None,
                None,
                Kind::Unspecified,
            ) {
                Ok(element) => out.push(JffElement::Memory(element)),
                Err(err) => tracing::warn!("error drawing the overview search: {err:?}"),
            }
        }
        if let (Some((id, rect)), Some(blur)) = (&search.box_blur, blur) {
            let local = Rectangle::<i32, Logical>::new(
                (rect.0 - origin.x, rect.1 - origin.y).into(),
                (rect.2, rect.3).into(),
            );
            let mask = Rounding::new(renderer, local, search_ui::BOX_RADIUS);
            let element = FramebufferEffectElement::for_rect(
                id.clone(),
                local,
                BlurOptions::from(blur),
                mask,
                search.alpha.clamp(0.0, 1.0),
            );
            out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
        }
    }

    if let Some((picture, at)) = plan.drop.as_ref().and_then(|drop| drop.label.as_ref()) {
        picture_elements(renderer, picture, *at, 1.0, origin, &mut out);
    }

    for place in &plan.places {
        picture_elements(renderer, &place.picture, place.at, 1.0, origin, &mut out);
    }

    // The dragged thumbnail sits in front of the rest, the workspace wall right behind it.
    // A carried container brings all its windows along, in front.
    let front: Vec<usize> = plan
        .dragged
        .into_iter()
        .chain(plan.dragged_with.iter().copied())
        .collect();
    let order = front
        .iter()
        .copied()
        .chain((0..plan.thumbs.len()).filter(|i| !front.contains(i)));
    for (n, i) in order.enumerate() {
        if n == front.len() {
            carried_end(renderer, plan, origin, blur, snapshot, &mut out);
        }
        if plan.hidden_tabs.contains(&i) {
            continue;
        }
        let (window, thumb) = &plan.thumbs[i];
        let stack_alpha = plan.stack_alpha(i);
        if stack_alpha <= 0.01 {
            continue;
        }
        if plan.glass && !plan.is_bare(i) {
            bar_elements(renderer, plan, i, origin, &mut out);
        } else {
            close_elements(renderer, plan, i, origin, &mut out);
            urgent_elements(renderer, plan, i, origin, &mut out);
            if !plan.glass {
                badge_elements(renderer, plan, i, origin, &mut out);
            }
        }
        stack_card_elements(renderer, plan, i, origin, &mut out);
        if card_share(plan, i) >= 0.99 {
            continue;
        }
        // A window the desk leaves out behind the focused container fades with the overview.
        let alpha = if plan.behind_container.contains(&i) {
            plan.cell_alpha.clamp(0.0, 1.0)
        } else {
            stack_alpha
        };
        let blur = plan.blur_windows.apply(blur, &app_id_of(window));
        if plan.glass {
            let radius = glass_radius(plan, window);
            let rounding = thumb_rounding(renderer, glass_rect(plan, i), origin, radius);
            thumb_elements_masked(
                renderer, window, thumb, origin, blur, rounding, alpha, &mut out, snapshot,
            );
        } else if let Some(clip) = plan.clips.get(i).copied().flatten() {
            let rounding = thumb_rounding(renderer, clip, origin, plain_radius(plan, i).max(1));
            thumb_elements_masked(
                renderer, window, thumb, origin, blur, rounding, alpha, &mut out, snapshot,
            );
        } else {
            thumb_elements_faded(
                renderer,
                window,
                thumb,
                origin,
                blur,
                plan.radius,
                alpha,
                &mut out,
                snapshot,
            );
        }
        // Right behind it, in front of the rest of its stack.
        if plan.selected == Some(i) {
            selected_elements(renderer, plan, i, origin, &mut out);
        }
    }
    // Nothing came after the dragged thumbnail (or there are no thumbnails).
    if plan.thumbs.len() <= front.len() {
        carried_end(renderer, plan, origin, blur, snapshot, &mut out);
    }
    caption_elements(renderer, plan, origin, &mut out);
    container_cell_elements(renderer, plan, false, origin, blur, snapshot, &mut out);

    highlight_elements(renderer, plan, false, origin, &mut out);
    if let Some(stage) = &plan.stage {
        wall_elements(renderer, plan, stage, origin, blur, snapshot, &mut out);
    }
    out
}

/// Corner radius of thumbnail `i` in the plain style: that of the window, shrunk with it.
fn plain_radius(plan: &OverviewPlan, i: usize) -> i32 {
    let (window, thumb) = &plan.thumbs[i];
    if is_flush(window) {
        0
    } else {
        (f64::from(plan.radius) * thumb.scale).round() as i32
    }
}

/// What makes the `carried` thumbnails float in the glass style, or the others, and the outline of
/// the container selected in the switcher.
fn highlight_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    carried: bool,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (outline_width, outline_color) = plan.outline;
    if plan.glass {
        glass_elements(renderer, plan, carried, origin, out);
    } else if let Some(cell) = plan.selected_cell.filter(|_| outline_width > 0 && !carried) {
        let local = Rectangle::<i32, Logical>::new(
            (cell.0 - origin.x, cell.1 - origin.y).into(),
            (cell.2, cell.3).into(),
        );
        if let Some(ring) = ring_element(
            renderer,
            local,
            outline_width,
            plan.cell_radius,
            outline_color,
        ) {
            out.push(JffElement::Ring(ring));
        }
    }
}

/// The outline of thumbnail `i`, the selected one.
fn selected_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    i: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (outline_width, outline_color) = plan.outline;
    if plan.glass {
        glass_outline_elements(renderer, plan, i, origin, out);
        return;
    }
    if outline_width <= 0 || plan.selected_cell.is_some() {
        return;
    }
    // Pushed after the thumbnail so it's drawn behind: only its rim shows. It is a rounded
    // outline following the thumbnail's corners (`radius` shrunk with the thumbnail, fullscreen
    // windows are square), hollow so a translucent window shows no tint behind it.
    let thumb = &plan.thumbs[i].1;
    let radius = plain_radius(plan, i);
    let thumb_rect = Rectangle::<i32, Logical>::new(
        (thumb.pos.0 - origin.x, thumb.pos.1 - origin.y).into(),
        (thumb.size.0, thumb.size.1).into(),
    );
    if let Some(ring) = ring_element(renderer, thumb_rect, outline_width, radius, outline_color) {
        out.push(JffElement::Ring(ring));
    } else {
        // The outline shader is unavailable: a plain rectangle behind the thumbnail.
        let geometry = Rectangle::<i32, Physical>::new(
            (
                thumb.pos.0 - origin.x - outline_width,
                thumb.pos.1 - origin.y - outline_width,
            )
                .into(),
            (
                thumb.size.0 + 2 * outline_width,
                thumb.size.1 + 2 * outline_width,
            )
                .into(),
        );
        let [r, g, b, a] = outline_color;
        out.push(JffElement::Solid(SolidColorRenderElement::new(
            plan.highlight.clone(),
            geometry,
            CommitCounter::default(),
            // Solid colours are premultiplied.
            [r * a, g * a, b * a, a],
            Kind::Unspecified,
        )));
    }
}

/// How much thumbnail `i` has turned into a plain card behind the front window of its stack.
fn card_share(plan: &OverviewPlan, i: usize) -> f32 {
    match plan.clips.get(i) {
        Some(Some(_)) => plan.depths[i].clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// The card over thumbnail `i`: shrunk to a strip a few pixels tall a window is only noise.
fn stack_card_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    i: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let Some(clip) = plan.clips.get(i).copied().flatten() else {
        return;
    };
    let radius = if plan.glass {
        glass_radius(plan, &plan.thumbs[i].0)
    } else {
        plain_radius(plan, i)
    };
    let card = (plan.depths[i].ceil() as usize).clamp(1, plan.stack_cards.len()) - 1;
    let alpha = card_share(plan, i) * plan.stack_alpha(i);
    let color = &plan.stack_cards[card];
    dim_elements(renderer, color, radius, &[clip], alpha, origin, out);
}

/// The captions below the apps and containers.
fn caption_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    if plan.caption_alpha <= 0.01 {
        return;
    }
    for caption in &plan.captions {
        let alpha = plan.caption_alpha;
        picture_elements(renderer, &caption.picture, caption.at, alpha, origin, out);
    }
}

/// `picture` at its own size with its corner at `at`.
fn picture_elements(
    renderer: &mut GlesRenderer,
    picture: &MemoryRenderBuffer,
    at: (i32, i32),
    alpha: f32,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let at: Point<f64, Physical> = (f64::from(at.0 - origin.x), f64::from(at.1 - origin.y)).into();
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        at,
        picture,
        Some(alpha),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::Memory(element)),
        Err(err) => tracing::warn!("error drawing a text in the overview: {err:?}"),
    }
}

/// The place the carried thumbnail would take in a container, and an outline around the container.
fn drop_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    drop: &drop::DropPlan,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    if let Some((picture, at)) = &drop.inside {
        picture_elements(renderer, picture, *at, 1.0, origin, out);
    }
    let [r, g, b] = drop.color;
    let radius = (plan.radius * 2 / 3).max(4);
    let frame = layout::grow(drop.frame, GLASS_PAD);
    for (rect, radius, alpha) in [
        (drop.mark, radius, 1.0),
        (frame, plan.radius + GLASS_PAD, 0.9),
    ] {
        let local = Rectangle::<i32, Logical>::new(
            (rect.0 - origin.x, rect.1 - origin.y).into(),
            (rect.2, rect.3).into(),
        );
        out.extend(
            ring_element(renderer, local, 2, radius, [r, g, b, alpha]).map(JffElement::Ring),
        );
    }
    dim_elements(
        renderer,
        &drop.pixel,
        radius,
        &[drop.mark],
        0.38,
        origin,
        out,
    );
}

/// What goes between the carried thumbnail and the others: the rest of a carried container, the
/// workspace wall, and what darkens the others.
fn carried_end(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    out: &mut Vec<JffElement>,
) {
    container_cell_elements(renderer, plan, true, origin, blur, snapshot, out);
    if plan.dragged.is_some() {
        highlight_elements(renderer, plan, true, origin, out);
    }
    if let Some(drop) = &plan.drop {
        drop_elements(renderer, plan, drop, origin, out);
    }
    if let Some(wall) = &plan.wall {
        wall_elements(renderer, plan, wall, origin, blur, snapshot, out);
    }
    if let (Some((_, carried)), Some(stage)) = (plan.badge_carry, &plan.stage) {
        let alpha = CARRY_DIM_ALPHA * carried as f32 * plan.cell_alpha;
        let shown = &stage.cells[..stage.cells.len().min(1)];
        if let Some(dim) = &stage.dim {
            dim_elements(renderer, dim, stage.radius, shown, alpha, origin, out);
        }
    }
}

/// Lay the pixel `dim` over `cells`, whose corners have `radius`.
#[allow(clippy::too_many_arguments)]
fn dim_elements(
    renderer: &mut GlesRenderer,
    dim: &MemoryRenderBuffer,
    radius: i32,
    cells: &[Rect],
    alpha: f32,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    if alpha <= 0.0 {
        return;
    }
    for cell in cells {
        let local = Rectangle::<i32, Logical>::new(
            (cell.0 - origin.x, cell.1 - origin.y).into(),
            (cell.2, cell.3).into(),
        );
        let loc: Point<f64, Physical> = (f64::from(local.loc.x), f64::from(local.loc.y)).into();
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            loc,
            dim,
            Some(alpha),
            None,
            Some((cell.2, cell.3).into()),
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(match Rounding::new(renderer, local, radius) {
                Some(mask) => mask.wrap_memory(element),
                None => JffElement::Memory(element),
            }),
            Err(err) => tracing::warn!("error darkening a workspace: {err:?}"),
        }
    }
}

/// How much the title bars show. They come last and go first: near the desk's size they are blown
/// up and lie over the windows above them.
pub(super) fn bar_alpha(plan: &OverviewPlan) -> f32 {
    ((plan.cell_alpha - 0.7) / 0.3).clamp(0.0, 1.0)
}

/// Thumbnail `i` with its title bar. While the bar fades it counts for as much as it shows, so the
/// corners of the window turn square under it bit by bit.
fn glass_rect(plan: &OverviewPlan, i: usize) -> Rect {
    let shown = bar_alpha(plan) * (1.0 - card_share(plan, i));
    let bar = plan
        .bars
        .get(i)
        .map_or(0, |bar| (bar.height as f32 * shown).round() as i32);
    match plan.clips.get(i).copied().flatten() {
        Some((x, y, w, h)) => (x, y - bar, w, h + bar),
        None => overview::with_bar(plan.thumbs[i].1, bar).rect(),
    }
}

/// Push the title bar of thumbnail `i`, right on top of it.
fn bar_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    i: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (Some(bar), Some((window, thumb))) = (plan.bars.get(i), plan.thumbs.get(i)) else {
        return;
    };
    if private::hides_window(window) {
        return;
    }
    let Some(picture) = &bar.picture else {
        return;
    };
    let corner =
        Point::<i32, Physical>::from((thumb.pos.0 - origin.x, thumb.pos.1 - bar.height - origin.y));
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        corner.to_f64(),
        picture,
        Some(bar_alpha(plan) * (1.0 - card_share(plan, i))),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::ScaledMemory(
            RescaleRenderElement::from_element(element, corner, bar.zoom),
        )),
        Err(err) => tracing::warn!("error drawing a title bar in the overview: {err:?}"),
    }
}

/// Corner radius of a floating window: that of the live one, however small it is shown. One that is
/// square on the desk (fullscreen) gets rounder as the overview opens.
fn glass_radius(plan: &OverviewPlan, window: &Window) -> i32 {
    if is_flush(window) {
        (plan.radius as f32 * plan.cell_alpha.clamp(0.0, 1.0)).round() as i32
    } else {
        plan.radius
    }
}

/// Where the light and the shadow of thumbnail `i` go in the glass style, and its corner radius.
fn glass_place(
    plan: &OverviewPlan,
    i: usize,
    origin: Point<i32, Logical>,
) -> (Rectangle<i32, Logical>, i32) {
    let (x, y, w, h) = glass_rect(plan, i);
    let rect = Rectangle::new((x - origin.x, y - origin.y).into(), (w, h).into());
    (rect, glass_radius(plan, &plan.thumbs[i].0))
}

/// The outline of the selected window of the glass style, `i`, and the rim around it.
fn glass_outline_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    i: usize,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let shown = plan.cell_alpha.clamp(0.0, 1.0);
    if shown <= 0.01 {
        return;
    }
    let faded = |[r, g, b, a]: [f32; 4]| [r, g, b, a * shown];
    let (width, color) = plan.outline;
    let (rect, radius) = glass_place(plan, i, origin);
    let still = RingMotion::default();
    if width > 0 {
        out.extend(
            soft_ring(renderer, rect, width, radius, faded(color), still).map(JffElement::Ring),
        );
    }
    let around = layout::grow((rect.loc.x, rect.loc.y, rect.size.w, rect.size.h), width);
    let around = Rectangle::new((around.0, around.1).into(), (around.2, around.3).into());
    let corner = if radius > 0 { radius + width } else { 0 };
    out.extend(
        soft_ring(
            renderer,
            around,
            GLASS_RIM_WIDTH,
            corner,
            faded(GLASS_RIM),
            still,
        )
        .map(JffElement::Ring),
    );
}

/// The shadows of the windows of the glass style. After all of the windows, so none falls on a
/// neighbour.
fn glass_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    carried: bool,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let shown = plan.cell_alpha.clamp(0.0, 1.0);
    if shown <= 0.01 {
        return;
    }
    let drawn = |i: usize| !plan.hidden_tabs.contains(&i) && plan.is_carried(i) == carried;
    for i in (0..plan.thumbs.len()).filter(|i| drawn(*i)) {
        let alpha = shown * plan.stack_alpha(i);
        if alpha > 0.01 {
            let (rect, radius) = glass_place(plan, i, origin);
            out.extend(floating_shadow(renderer, rect, radius, alpha));
        }
    }
}

/// The title bar of a tab card, or the app icon in its corner when it is too small for one.
fn card_label_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    card: &TabCard,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let (x, y, _, height) = card.rect;
    let (picture, zoom, at, alpha) = match card.bar.as_ref().map(|bar| (&bar.picture, bar.zoom)) {
        // It takes over from the title on the desk, which is gone early.
        Some((Some(picture), zoom)) => {
            let alpha = (plan.cell_alpha * 3.0).clamp(0.0, 1.0);
            (picture, zoom, (x, y), alpha)
        }
        _ => {
            let side = (height * 3 / 10).min(CARD_ICON);
            let Some(badge) = card.badge.as_ref().filter(|_| side >= 12) else {
                return;
            };
            let zoom = f64::from(side) / f64::from(search_ui::BADGE_BODY);
            let margin = (f64::from(search_ui::BADGE_MARGIN) * zoom).round() as i32;
            let at = (
                x + CARD_ICON_INSET - margin,
                y + height - CARD_ICON_INSET - side - margin,
            );
            (badge, zoom, at, bar_alpha(plan))
        }
    };
    let corner = Point::<i32, Physical>::from((at.0 - origin.x, at.1 - origin.y));
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        corner.to_f64(),
        picture,
        Some(alpha),
        None,
        None,
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::ScaledMemory(
            RescaleRenderElement::from_element(element, corner, zoom),
        )),
        Err(err) => tracing::warn!("error drawing the title of a tab card: {err:?}"),
    }
}

/// What makes the tab cards float like the windows do: the outlines, then the shadows.
fn card_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    cards: &[TabCard],
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let shown = plan.cell_alpha.clamp(0.0, 1.0);
    if shown <= 0.01 {
        return;
    }
    let place = |card: &TabCard| {
        let (x, y, w, h) = card.rect;
        Rectangle::<i32, Logical>::new((x - origin.x, y - origin.y).into(), (w, h).into())
    };
    for card in cards {
        if let Some([r, g, b, a]) = card.mark {
            let (rect, color) = (place(card), [r, g, b, a * shown]);
            let still = RingMotion::default();
            out.extend(
                soft_ring(renderer, rect, CARD_RING, card.radius, color, still)
                    .map(JffElement::Ring),
            );
        }
    }
    for card in cards {
        out.extend(floating_shadow(renderer, place(card), card.radius, shown));
    }
}

/// The shadow under a floating rectangle, with the thin light edge around it.
fn floating_shadow(
    renderer: &mut GlesRenderer,
    rect: Rectangle<i32, Logical>,
    radius: i32,
    alpha: f32,
) -> Option<JffElement> {
    let faded = |[r, g, b, a]: [f32; 4]| [r, g, b, a * alpha];
    let shadow = RingMotion {
        color2: faded(GLASS_SHADOW),
        phase: GLASS_SHADOW_DROP,
        amount: 1.0,
        style: RingStyle::Shadow,
        margin: GLASS_SHADOW_REACH,
        paper: false,
    };
    soft_ring(renderer, rect, 1, radius, faded(GLASS_EDGE), shadow).map(JffElement::Ring)
}

/// The cells of the containers: the name in front, then the outline, then the fill, all behind
/// the windows in the cell and fading in with the overview. Nothing without containers.
pub(super) fn cell_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    carried: bool,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    out: &mut Vec<JffElement>,
) {
    if plan.cells.is_empty() || plan.cell_alpha <= 0.01 {
        return;
    }
    let alpha = plan.cell_alpha.clamp(0.0, 1.0);
    let radius = plan.cell_radius;
    for cell in plan.cells.iter().filter(|cell| cell.carried == carried) {
        let local = Rectangle::<i32, Logical>::new(
            (cell.rect.0 - origin.x, cell.rect.1 - origin.y).into(),
            (cell.rect.2, cell.rect.3).into(),
        );
        if let Some((buffer, pos)) = &cell.label {
            let loc: Point<f64, Physical> =
                (f64::from(pos.x - origin.x), f64::from(pos.y - origin.y)).into();
            match MemoryRenderBufferRenderElement::from_buffer(
                &mut *renderer,
                loc,
                buffer,
                Some(alpha),
                None,
                None,
                Kind::Unspecified,
            ) {
                Ok(element) => out.push(JffElement::Memory(element)),
                Err(err) => tracing::warn!("error drawing a container's name: {err:?}"),
            }
        }
        let (border_width, [r, g, b, a]) = plan.cell_border;
        if border_width > 0 {
            if let Some(ring) =
                ring_element(renderer, local, border_width, radius, [r, g, b, a * alpha])
            {
                out.push(JffElement::Ring(ring));
            }
        }
        let [r, g, b, a] = plan.cell_fill;
        let a = a * alpha;
        // A fully transparent fill adds nothing to draw, the blur behind it still shows.
        if a <= 0.0 {
        } else if let Some(pixel) = plan.cell_fill_pixel.as_ref().filter(|_| radius > 0) {
            // Rounded corners: the fill is a pixel of its colour stretched over the cell and
            // masked like the blur, so it doesn't poke out of the border's corners.
            let loc: Point<f64, Physical> = (f64::from(local.loc.x), f64::from(local.loc.y)).into();
            match MemoryRenderBufferRenderElement::from_buffer(
                &mut *renderer,
                loc,
                pixel,
                Some(a),
                None,
                Some((cell.rect.2, cell.rect.3).into()),
                Kind::Unspecified,
            ) {
                Ok(element) => out.push(match Rounding::new(renderer, local, radius) {
                    Some(mask) => mask.wrap_memory(element),
                    None => JffElement::Memory(element),
                }),
                Err(err) => tracing::warn!("error drawing a container's fill: {err:?}"),
            }
        } else {
            out.push(JffElement::Solid(SolidColorRenderElement::new(
                cell.id.clone(),
                Rectangle::<i32, Physical>::new(
                    (cell.rect.0 - origin.x, cell.rect.1 - origin.y).into(),
                    (cell.rect.2, cell.rect.3).into(),
                ),
                CommitCounter::default(),
                // Solid colours are premultiplied.
                [r * a, g * a, b * a, a],
                Kind::Unspecified,
            )));
        }
        // The blur goes right behind the fill: after it in the list, so it is drawn first and
        // the tinted fill sits on top, like frosted glass. It follows the cell's rounded
        // corners and fades with it. The windows in the cell are in front of it.
        if let Some(blur) = blur.filter(|_| !plan.glass) {
            let mask = Rounding::new(renderer, local, radius);
            let element = FramebufferEffectElement::for_rect(
                cell.blur_id.clone(),
                local,
                BlurOptions::from(blur),
                mask,
                alpha,
            );
            out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
        }
    }
}

/// The squares of the workspace wall: the outline of the hovered one (and of the shown
/// workspace's) in front, the fills behind. Also the frames of the stage.
pub(super) fn wall_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    wall: &WallPlan,
    origin: Point<i32, Logical>,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
    out: &mut Vec<JffElement>,
) {
    let radius = wall.radius;
    let (border_width, border_color) = plan.wall_border;
    for (i, cell) in wall.cells.iter().enumerate() {
        let local = Rectangle::<i32, Logical>::new(
            (cell.0 - origin.x, cell.1 - origin.y).into(),
            (cell.2, cell.3).into(),
        );
        let outline = if wall.hover == Some(i) {
            Some(plan.outline).filter(|(width, _)| *width > 0)
        } else if i == wall.current {
            Some((border_width, border_color.unwrap_or(WALL_CURRENT)))
        } else if wall.behind {
            // The stage: a rim around every frame, so it stands out from the blurred background.
            let strength = stage_strength(i) * plan.cell_alpha.clamp(0.0, 1.0);
            let [r, g, b, a] = border_color.unwrap_or(STAGE_BORDER);
            Some((border_width, [r, g, b, a * strength]))
        } else {
            None
        };
        if let Some((border, color)) = outline.filter(|(border, _)| *border > 0) {
            if let Some(ring) = ring_element(renderer, local, border, radius, color) {
                out.push(JffElement::Ring(ring));
            }
        }
    }
    for (i, label) in wall.labels.iter().enumerate() {
        let Some((buffer, pos)) = label else {
            continue;
        };
        // The number is for the squares with nothing in them.
        if wall.thumbs.get(i).is_some_and(|thumbs| !thumbs.is_empty()) {
            continue;
        }
        let loc: Point<f64, Physical> =
            (f64::from(pos.x - origin.x), f64::from(pos.y - origin.y)).into();
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            loc,
            buffer,
            Some(1.0),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::Memory(element)),
            Err(err) => tracing::warn!("error drawing a workspace number: {err:?}"),
        }
    }
    // The tabbed containers of the squares: the pictures under the tabs of a strip on a side,
    // then the strips, in front of the windows like on the desk.
    for thumb in &wall.tab_thumbs {
        tab_thumb_elements(renderer, thumb, origin, plan.radius, 1.0, out);
    }
    let strips = (!private::hides_some_tabs()).then_some(&wall.strips);
    for (buffer, (x, y, _, _), zoom) in strips.into_iter().flatten() {
        // Drawn at its own size and rescaled, see `container_cell_elements`.
        let corner = Point::<i32, Physical>::from((x - origin.x, y - origin.y));
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            corner.to_f64(),
            buffer,
            Some(1.0),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::ScaledMemory(
                RescaleRenderElement::from_element(element, corner, *zoom),
            )),
            Err(err) => tracing::warn!("error drawing a tab strip on the wall: {err:?}"),
        }
    }
    for (window, thumb) in wall.thumbs.iter().flatten() {
        thumb_elements(
            renderer,
            window,
            thumb,
            origin,
            None,
            plan.radius,
            out,
            None,
        );
    }
    let alpha = STAGE_DIM_ALPHA * plan.cell_alpha;
    if let Some(dim) = &wall.dim {
        dim_elements(renderer, dim, wall.radius, &wall.cells, alpha, origin, out);
    }
    // A wall of drag squares blurs what is behind each square and shows no wallpaper in it. The
    // frames of the stage keep their wallpaper as it is and the blur goes around them instead.
    let blurred = wall.blur && blur.is_some() && !wall.behind;
    // The stage's backdrop goes behind the frames, in front of the blur and of the squares' fill.
    let mut backdrop_done = false;
    match (wall.blur, blur) {
        (true, Some(blur)) if !wall.behind => {
            for (cell, id) in wall.cells.iter().zip(&wall.blur_ids) {
                let local = Rectangle::<i32, Logical>::new(
                    (cell.0 - origin.x, cell.1 - origin.y).into(),
                    (cell.2, cell.3).into(),
                );
                let mask = Rounding::new(renderer, local, wall.radius);
                let element = FramebufferEffectElement::for_rect(
                    id.clone(),
                    local,
                    BlurOptions::from(blur),
                    mask,
                    plan.cell_alpha.clamp(0.0, 1.0),
                );
                out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
            }
        }
        (true, Some(blur)) => {
            wallpaper_elements(renderer, plan, wall, origin, out);
            // A panel on the bottom layer (the windows cover it, the overview does not) is
            // drawn again here, in front of the blur, or the blur would hide it. The frames
            // still cover it where they overlap, as they do without blur.
            out.extend(layer_body_elements(
                renderer,
                &plan.output,
                &[Layer::Bottom],
                Some(blur),
                &plan.blur_layers,
            ));
            // The backdrop goes in front of the blur: a static colour hides it, one with alpha
            // tints it.
            backdrop_element(plan, origin, out);
            backdrop_done = true;
            // The whole monitor, last in the list so it is drawn first: the frames and
            // everything in them are drawn over it and stay sharp. It fades with the overview,
            // also once the frames are gone while it closes.
            if let Some(id) = wall.blur_ids.first() {
                let monitor = output_rect(&plan.output);
                let local = Rectangle::<i32, Logical>::new(
                    (monitor.0 - origin.x, monitor.1 - origin.y).into(),
                    (monitor.2, monitor.3).into(),
                );
                let element = FramebufferEffectElement::for_rect(
                    id.clone(),
                    local,
                    BlurOptions::from(blur),
                    None,
                    plan.cell_alpha.clamp(0.0, 1.0),
                );
                out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
            }
        }
        _ => {
            wallpaper_elements(renderer, plan, wall, origin, out);
            if wall.behind && plan.backdrop.is_some() {
                // The backdrop would cover a panel on the bottom layer, so it is drawn again
                // in front of it, as it is with blur.
                out.extend(layer_body_elements(
                    renderer,
                    &plan.output,
                    &[Layer::Bottom],
                    blur,
                    &plan.blur_layers,
                ));
            }
        }
    }
    if wall.behind && (blurred || !wall.wallpaper.is_empty()) {
        if !backdrop_done {
            backdrop_element(plan, origin, out);
        }
        return;
    }
    for (i, cell) in wall.cells.iter().enumerate() {
        let Some(id) = wall.ids.get(i) else {
            continue;
        };
        let geometry = Rectangle::<i32, Physical>::new(
            (cell.0 - origin.x, cell.1 - origin.y).into(),
            (cell.2, cell.3).into(),
        );
        out.push(JffElement::Solid(SolidColorRenderElement::new(
            id.clone(),
            geometry,
            CommitCounter::default(),
            WALL_FILL,
            Kind::Unspecified,
        )));
    }
    if wall.behind && !backdrop_done {
        backdrop_element(plan, origin, out);
    }
}

/// The colour behind the stage's frames (`backdrop-color`): the whole monitor, fading with the
/// overview. Nothing when it is not set or already faded out. Only the stage has one.
pub(super) fn backdrop_element(
    plan: &OverviewPlan,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    let Some(([r, g, b, a], id)) = &plan.backdrop else {
        return;
    };
    if plan.stage.is_none() {
        return;
    }
    let a = a * plan.cell_alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let monitor = output_rect(&plan.output);
    out.push(JffElement::Solid(SolidColorRenderElement::new(
        id.clone(),
        Rectangle::<i32, Physical>::new(
            (monitor.0 - origin.x, monitor.1 - origin.y).into(),
            (monitor.2, monitor.3).into(),
        ),
        CommitCounter::default(),
        // Solid colours are premultiplied.
        [r * a, g * a, b * a, a],
        Kind::Unspecified,
    )));
}

/// How much of the rim frame `i` of the stage gets: the first one is the shown
/// workspace, the rest are its neighbours.
pub(super) fn stage_strength(i: usize) -> f32 {
    if i == 0 {
        1.0
    } else {
        STAGE_PEEK_STRENGTH
    }
}

/// The monitor's wallpaper shrunk into every square of the wall, with the square's rounded
/// corners. Behind the windows of the square and in front of its fill.
pub(super) fn wallpaper_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    wall: &WallPlan,
    origin: Point<i32, Logical>,
    out: &mut Vec<JffElement>,
) {
    if wall.wallpaper.is_empty() {
        return;
    }
    let monitor = output_rect(&plan.output);
    // The mask only shapes what is inside the frame's rectangle: what an element draws outside
    // it is left as it is, not cut off. Scaled to the width alone, rounding could make the
    // wallpaper a pixel taller than the frame, and that extra row showed as a line along the
    // edge that the rounded corners then leave sticking out. So it is made to fit inside the
    // frame, whichever side is the tight one, and centered in it.
    let (cell_w, cell_h) = wall.cells.first().map_or((1, 1), |cell| (cell.2, cell.3));
    let scale = f64::min(
        f64::from((cell_w - 2).max(1)) / f64::from(monitor.2.max(1)),
        f64::from((cell_h - 2).max(1)) / f64::from(monitor.3.max(1)),
    );
    let inset_x = (f64::from(cell_w) - f64::from(monitor.2) * scale) / 2.0;
    let inset_y = (f64::from(cell_h) - f64::from(monitor.3) * scale) / 2.0;
    for cell in &wall.cells {
        let rounding = Rounding::new(
            renderer,
            Rectangle::new(
                (cell.0 - origin.x, cell.1 - origin.y).into(),
                (cell.2, cell.3).into(),
            ),
            wall.radius,
        );
        // Later surfaces of the layer are in front: the list is back to front, draw it so.
        for (surface, loc) in wall.wallpaper.iter().rev() {
            let frame = crate::render::effects::frame_scale::get();
            let x = f64::from(cell.0 - origin.x) + inset_x + f64::from(loc.x) * scale;
            let y = f64::from(cell.1 - origin.y) + inset_y + f64::from(loc.y) * scale;
            let slot: Point<i32, Physical> =
                Point::from(((x * frame).round() as i32, (y * frame).round() as i32));
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut *renderer,
                    surface,
                    Point::<i32, Physical>::from((0, 0)),
                    Scale::from(crate::render::effects::frame_scale::get()),
                    1.0,
                    Kind::Unspecified,
                );
            let conversions = gamut::tree_conversions(surface);
            let alpha_modes = crate::render::effects::pixel_alpha::modes(surface);
            for element in surfaces {
                let conversion = gamut::find(&conversions, element.id());
                let alpha_mode =
                    crate::render::effects::pixel_alpha::find(&alpha_modes, element.id());
                let shrunk = RescaleRenderElement::from_element(
                    element,
                    Point::<i32, Physical>::from((0, 0)),
                    scale,
                );
                let placed = RelocateRenderElement::from_element(shrunk, slot, Relocate::Relative);
                out.push(
                    match gamut::masked(&mut *renderer, rounding.as_ref(), conversion, alpha_mode) {
                        Some(mask) => mask.wrap_thumb(placed),
                        None => JffElement::Thumb(placed),
                    },
                );
            }
        }
    }
}

/// Elements for the dragged thumbnail on a monitor that isn't showing the overview, so you can
/// see the window travelling there. `origin` is the monitor's top-left at `rect`.
pub fn overview_drag_elements(
    renderer: &mut GlesRenderer,
    plan: &OverviewPlan,
    origin: Point<i32, Logical>,
    rect: Rect,
    blur: Option<config::Blur>,
    snapshot: Option<&WallpaperSnapshot>,
) -> Vec<JffElement> {
    let mut out: Vec<JffElement> = Vec::new();
    // The carried window, and the rest of its container.
    for i in plan
        .dragged
        .into_iter()
        .chain(plan.dragged_with.iter().copied())
    {
        let Some((window, thumb)) = plan.thumbs.get(i) else {
            continue;
        };
        if layout::intersects(thumb.rect(), rect) {
            if plan.glass {
                bar_elements(renderer, plan, i, origin, &mut out);
            } else {
                badge_elements(renderer, plan, i, origin, &mut out);
            }
            thumb_elements(
                renderer,
                window,
                thumb,
                origin,
                plan.blur_windows.apply(blur, &app_id_of(window)),
                plan.radius,
                &mut out,
                snapshot,
            );
        }
    }
    out
}
