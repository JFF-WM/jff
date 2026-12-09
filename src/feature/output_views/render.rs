//! Drawing the output views into the frame of the monitor they are on.
//!
//! A view's picture is built like a monitor's, in the output's own space: layers, windows with
//! their popups, an opaque backdrop. Each element is then cut to the view, scaled to its size
//! and moved to its place in the monitor's frame, so the monitor's one frame holds everything
//! and direct scanout of a fullscreen window in front of it is not disturbed. Views go in front
//! of the windows and behind the layers above them. No blur is drawn in a view.

use std::time::Instant;

use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::Window;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};

use super::OutputView;
use crate::app::BACKGROUND;
use crate::config::Config;
use crate::desk::Desk;
use crate::feature::outputs::output_rect;
use crate::primitives::layout::{self, Rect};
use crate::primitives::output_view as rules;
use crate::protocol::color_management::OutputColor;
use crate::protocol::layer_shell::{
    below_windows_elements, layer_elements, layer_popup_elements, ABOVE_WINDOWS, BELOW_WINDOWS,
    OVERLAY_ONLY,
};
use crate::render::effects::background_effect::window_elements;
use crate::render::effects::border::BorderPaint;
use crate::render::elements::{Boxed, JffElement};

/// What the monitor's frame is built from, read only.
pub(crate) struct ViewFrame<'a> {
    pub desk: &'a Desk<Window>,
    pub config: &'a Config,
    pub focused: Option<&'a Window>,
    /// The monitor the views are on, in the shared space.
    pub host: Rect,
    /// The scale the frame is drawn at (the monitor's).
    pub scale: Scale<f64>,
    pub color: Option<OutputColor>,
    pub now: Instant,
    /// Windows play their open animation. A picture in a file shows them as they are now.
    pub animate: bool,
}

/// Put the elements of `view` at the end of `out`, front to back, in the frame of its monitor.
///
/// With `cover` a window fills the view's output, the view fills the monitor 1:1 and the
/// window is to go to the primary plane (`OutputViews::filling`): like a fullscreen window on a
/// monitor, only the overlay layer of the output stays in front of it, and nothing behind it
/// is collected (no popups of lower layers, no other window, no wallpaper, no backdrop).
pub(crate) fn view_elements(
    renderer: &mut GlesRenderer,
    view: &OutputView,
    frame: &ViewFrame<'_>,
    cover: bool,
    out: &mut Vec<JffElement>,
) {
    view_elements_at(renderer, view, view.rect, frame, cover, out);
}

/// [`view_elements`] with the view drawn in `rect` of the monitor instead of at its own place:
/// the overview shows a view as a thumbnail this way. The picture is the same live one, cut
/// and scaled to `rect` (`rules::fit`).
pub(crate) fn view_elements_at(
    renderer: &mut GlesRenderer,
    view: &OutputView,
    rect: Rect,
    frame: &ViewFrame<'_>,
    cover: bool,
    out: &mut Vec<JffElement>,
) {
    let ViewFrame {
        desk,
        config,
        focused,
        host,
        scale,
        color,
        now,
        animate: frame_animates,
    } = *frame;
    let area = output_rect(&view.output);
    let fit = rules::fit(rect, (area.2, area.3));
    let origin: Point<i32, Logical> = (area.0, area.1).into();
    let popup_radius = config.popup_radius();
    let mut local: Vec<JffElement> = Vec::new();

    let above: &[_] = if cover { &OVERLAY_ONLY } else { &ABOVE_WINDOWS };
    local.extend(layer_elements(
        &mut *renderer,
        &view.output,
        above,
        None,
        config.blur_layers(),
        popup_radius,
    ));
    if !cover {
        local.extend(layer_popup_elements(
            &mut *renderer,
            &view.output,
            &BELOW_WINDOWS,
            None,
            config.blur_layers(),
            popup_radius,
        ));
    }

    let radius = config.radius();
    let border = config.border();
    let animate = frame_animates && config.window_animations();
    let (open_time, _) = config.window_animation_times();
    let open_style = config.window_open_style();
    for entry in desk.top_down() {
        if desk.inactive_tab(entry) {
            continue;
        }
        let geo = entry.window.geometry();
        let drawn = crate::feature::containers::drawn_pos(desk, entry);
        let window_origin: Point<i32, Logical> = Point::from(drawn) - geo.loc;
        let bbox = entry.window.bbox();
        let bounds = (
            window_origin.x + bbox.loc.x,
            window_origin.y + bbox.loc.y,
            bbox.size.w,
            bbox.size.h,
        );
        if !layout::intersects(bounds, area) {
            continue;
        }
        window_elements(
            &mut *renderer,
            &entry.window,
            window_origin - origin,
            None,
            None,
            radius,
            popup_radius,
            color,
            BorderPaint::of(border, &entry.window, focused),
            (if animate {
                crate::feature::window_anim::open_frame(open_style, entry.shown, now, open_time)
            } else {
                crate::feature::window_anim::OpenFrame::DONE
            })
            .with_opacity(entry.opacity),
            &mut local,
        );
        // The first window on the output is the one that covers it.
        if cover {
            break;
        }
    }

    if !cover {
        local.extend(below_windows_elements(
            &mut *renderer,
            &view.output,
            None,
            config.blur_layers(),
            None,
            true,
        ));
    }

    let crop: Rectangle<i32, Physical> =
        Rectangle::<i32, Logical>::new((0, 0).into(), fit.crop.into())
            .to_physical_precise_round(scale);
    // Nothing of the desktop shows through a view. A covering window is opaque and as big as
    // the output, so the backdrop would only be one more element under it.
    if !cover {
        local.push(JffElement::Solid(SolidColorRenderElement::new(
            view.backdrop.clone(),
            crop,
            CommitCounter::default(),
            BACKGROUND,
            Kind::Unspecified,
        )));
    }

    let offset: Point<i32, Physical> =
        Point::<i32, Logical>::from((rect.0 - host.0, rect.1 - host.1))
            .to_physical_precise_round(scale);
    let factor = Scale {
        x: fit.factor.0,
        y: fit.factor.1,
    };
    for element in local {
        let Some(cut) = CropRenderElement::from_element(Boxed(Box::new(element)), scale, crop)
        else {
            continue;
        };
        let scaled =
            RescaleRenderElement::from_element(cut, Point::<i32, Physical>::from((0, 0)), factor);
        out.push(JffElement::View(RelocateRenderElement::from_element(
            scaled,
            offset,
            Relocate::Relative,
        )));
    }
}
