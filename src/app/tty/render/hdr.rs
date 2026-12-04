//! The HDR path of a frame: the scene is composited in the working space, and the output's
//! compositor is handed the one element that encodes the result for the signal.

use super::super::*;
use crate::feature::zoom::ZoomPlan;

/// What drawing the HDR frame came to.
#[derive(Default)]
pub(super) struct HdrOutcome {
    /// The states of what was composited in the texture, the ones clients hear about.
    pub states: Option<RenderElementStates>,
    /// The frame could not be drawn, nothing is submitted.
    pub failed: bool,
}

/// Composite `elements` for the HDR monitor `lit` into its texture and leave the encoding
/// element in their place. `named_cursor` is the themed cursor, coded on its own and put in
/// front when `cursor_plane` is set. Not for a window tried on the primary plane.
#[allow(clippy::too_many_arguments)]
pub(super) fn submit_hdr(
    renderer: &mut GlesRenderer,
    lit: &mut TtyOutput,
    elements: &mut Vec<JffElement>,
    mut named_cursor: Option<(
        std::rc::Rc<crate::render::cursor::Cursor>,
        u32,
        Point<f64, Physical>,
    )>,
    cursor_plane: bool,
    zoom: Option<&ZoomPlan>,
    output_scale: f64,
    locked: bool,
) -> HdrOutcome {
    crate::zone!("submit_hdr");
    let mut out = HdrOutcome::default();
    if let Some(hdr) = lit.hdr.as_mut() {
        let space = hdr.space;
        let pass = hdr.pass;
        // The cursor leaves the scene, it is added again below, coded.
        let plane_cursor = if cursor_plane && !elements.is_empty() {
            elements.remove(0);
            named_cursor.take()
        } else {
            None
        };
        let linear = hdr_frame::linearize(&mut *renderer, std::mem::take(elements), space);
        let lights = crate::render::effects::gamut::take_content_light();
        if !hdr
            .frame
            .as_ref()
            .is_some_and(|f| f.fits(&lit.output, &pass))
        {
            hdr.frame = match HdrFrame::new(&mut *renderer, &lit.output, pass) {
                Ok(frame) => Some(frame),
                Err(err) => {
                    if note_hdr_fault(&mut lit.hdr_fault, HdrFault::Target) {
                        tracing::warn!(
                            "monitor {}: cannot make the HDR target: {err}",
                            lit.output.name()
                        );
                    }
                    None
                }
            };
        }
        let background = if locked {
            LOCKED_BACKGROUND
        } else {
            BACKGROUND
        };
        let clear = hdr_frame::clear_color(space, background);
        // zoomed: the final pass draws the part around the pointer over the whole monitor
        if let Some(frame) = hdr.frame.as_mut() {
            frame.set_view(zoom.map(|plan| plan.src(output_scale)));
        }
        match hdr
            .frame
            .as_mut()
            .map(|f| f.render(&mut *renderer, &linear, clear, &lights))
        {
            Some(Ok((element, states))) => {
                hdr.content_peak = hdr.frame.as_ref().and_then(HdrFrame::content_peak);
                if lit.hdr_fault.take().is_some() {
                    tracing::info!("monitor {}: the HDR frame draws again", lit.output.name());
                }
                elements.push(JffElement::Hdr(element));
                out.states = Some(states);
                if let Some((cursor, millis, loc)) = plane_cursor {
                    let picture = cursor.frame(millis);
                    let buffer = hdr.cursor.buffer(
                        picture.serial,
                        &picture.pixels,
                        picture.size,
                        space,
                        &pass,
                    );
                    match MemoryRenderBufferRenderElement::from_buffer(
                        &mut *renderer,
                        loc,
                        buffer,
                        None,
                        None,
                        None,
                        Kind::Cursor,
                    ) {
                        // in front of the frame
                        Ok(element) => elements.insert(0, element.into()),
                        Err(err) => {
                            tracing::warn!("error importing the HDR cursor image: {err:?}")
                        }
                    }
                }
            }
            Some(Err(err)) => {
                if note_hdr_fault(&mut lit.hdr_fault, HdrFault::Draw) {
                    tracing::warn!(
                        "monitor {}: error drawing the HDR frame: {err}",
                        lit.output.name()
                    );
                }
                hdr.frame = None;
                hdr.content_peak = None;
                out.failed = true;
            }
            None => out.failed = true,
        }
    }
    out
}
