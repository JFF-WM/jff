//! Pure geometry of picture-in-picture surfaces (xx-pip-v1), no Smithay/Wayland types, so it
//! can be unit-tested on its own.

use super::geom::{self, Edges, Pos, Size};
use super::layout::Rect;

/// Free room between a pip and the edges of its monitor where it first shows up.
pub const MARGIN: i32 = 16;

/// The smallest side a pip is resized to.
pub const MIN_SIDE: i32 = 64;

/// The largest size a pip may have on a monitor of `output` size: half of it on each axis,
/// never less than 1px.
pub fn bounds(output: Size) -> Size {
    ((output.0 / 2).max(1), (output.1 / 2).max(1))
}

/// `size` scaled down, keeping its aspect ratio, until it fits in `bounds`. Never grows.
pub fn fit_to_bounds(size: Size, bounds: Size) -> Size {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    if size.0 <= 0 || size.1 <= 0 {
        return (bw, bh);
    }
    let scale = (f64::from(bw) / f64::from(size.0))
        .min(f64::from(bh) / f64::from(size.1))
        .min(1.0);
    (
        ((f64::from(size.0) * scale).round() as i32).clamp(1, bw),
        ((f64::from(size.1) * scale).round() as i32).clamp(1, bh),
    )
}

/// Where a pip of `size` first shows: the bottom right of `area`, `margin` px from both edges.
pub fn start_pos(area: Rect, size: Size, margin: i32) -> Pos {
    (
        area.0 + area.2 - size.0 - margin,
        area.1 + area.3 - size.1 - margin,
    )
}

/// `pos` moved so a pip of `size` lies inside `area`, `margin` px from its edges. A pip that is
/// bigger than the room keeps the top left corner of the area.
pub fn keep_inside(pos: Pos, size: Size, area: Rect, margin: i32) -> Pos {
    let axis = |at: i32, len: i32, start: i32, span: i32| {
        let low = start + margin;
        let high = start + span - margin - len;
        if high < low {
            start
        } else {
            at.clamp(low, high)
        }
    };
    (
        axis(pos.0, size.0, area.0, area.2),
        axis(pos.1, size.1, area.1, area.3),
    )
}

/// New position and size after dragging `edges` by `delta`. The aspect ratio of `initial_size`
/// stays: the axis the user dragged further decides the scale, which is held between
/// `MIN_SIDE` and `bounds`. The opposite edges stay put.
pub fn resized(
    initial_pos: Pos,
    initial_size: Size,
    delta: (i32, i32),
    edges: Edges,
    bounds: Size,
) -> (Pos, Size) {
    if initial_size.0 <= 0 || initial_size.1 <= 0 {
        return (initial_pos, initial_size);
    }
    let horizontal = edges.left || edges.right;
    let vertical = edges.top || edges.bottom;
    if !horizontal && !vertical {
        return (initial_pos, initial_size);
    }
    let (_, wanted) = geom::resize(initial_pos, initial_size, delta, edges, (1, 1), (0, 0));
    let (iw, ih) = (f64::from(initial_size.0), f64::from(initial_size.1));
    let sx = f64::from(wanted.0) / iw;
    let sy = f64::from(wanted.1) / ih;
    let scale = match (horizontal, vertical) {
        (true, true) => {
            if (sx - 1.0).abs() >= (sy - 1.0).abs() {
                sx
            } else {
                sy
            }
        }
        (true, false) => sx,
        _ => sy,
    };
    let most = (f64::from(bounds.0.max(1)) / iw).min(f64::from(bounds.1.max(1)) / ih);
    let least = (f64::from(MIN_SIDE) / iw)
        .max(f64::from(MIN_SIDE) / ih)
        .min(most);
    let scale = scale.clamp(least, most);
    let size = (
        ((iw * scale).round() as i32).clamp(1, bounds.0.max(1)),
        ((ih * scale).round() as i32).clamp(1, bounds.1.max(1)),
    );
    (
        geom::anchored_pos(initial_pos, initial_size, size, edges),
        size,
    )
}
