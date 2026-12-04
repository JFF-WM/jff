//! The zoomed path of a frame on a monitor that is not HDR.

use super::super::*;
use crate::feature::zoom::{ZoomPlan, ZoomState};

/// The scene goes into a texture of its own and the part around the pointer is drawn enlarged
/// over the whole monitor. A pointer kept at its size (`cursor_on_top`, `cursor_len` elements)
/// stays out of the texture and goes on top. Returns the states of what was composited, or
/// `None` when it can't be done and the scene is left as it is.
pub(super) fn submit_zoomed(
    magnifier: &mut ZoomState,
    renderer: &mut GlesRenderer,
    lit: &TtyOutput,
    elements: &mut Vec<JffElement>,
    plan: &ZoomPlan,
    cursor_on_top: bool,
    cursor_len: usize,
    locked: bool,
) -> Option<RenderElementStates> {
    crate::zone!("submit_zoomed");
    let on_top = if cursor_on_top { cursor_len } else { 0 };
    let scene = elements.split_off(on_top);
    let clear = if locked {
        LOCKED_BACKGROUND
    } else {
        BACKGROUND
    };
    match magnifier.magnify(&mut *renderer, &lit.output, &scene, clear, plan) {
        Some((element, states)) => {
            elements.push(JffElement::Magnified(element));
            Some(states)
        }
        None => {
            elements.extend(scene);
            None
        }
    }
}
