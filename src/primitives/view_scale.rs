//! Render resolution and aspect scaling of a fullscreen window (`scale-resolution`,
//! `scale-aspect` and `scale-filter` of a `window-rule`).
//!
//! The client is told to draw at a size of its own (the render size) instead of the monitor's,
//! and the compositor stretches what it draws to a rectangle of the monitor: all of it
//! (`Stretch`), as much as keeps its shape (`Fit`, with bars at the sides), enough to cover the
//! monitor with its shape kept (`Fill`, the overflow is cut off), or a whole number of times
//! (`Integer`, for pixel art). This is the geometry only, drawing it is up to the renderer.

use crate::primitives::tile_tree::Rect;

/// How the picture of the window is shaped to the monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    /// As big as fits with the shape of the render size, centred, with bars where it does not
    /// reach the monitor's edges.
    Fit,
    /// The whole monitor, whatever the shape of the render size.
    Stretch,
    /// As small as covers the whole monitor with the shape of the render size, centred: the
    /// part that does not fit is cut off at the monitor's edges, so there are no bars. Its
    /// rectangle is the only one that is bigger than the monitor.
    Fill,
    /// The largest whole number of times the render size that fits, centred. Falls back to
    /// `Fit` when the render size is bigger than the monitor.
    Integer,
}

/// How the picture is sampled when it is drawn bigger than the window drew it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Linear,
    Nearest,
    /// AMD FSR 1 (EASU upscaling, then RCAS sharpening), a shader pass on the frame.
    Fsr1,
    /// AMD CAS sharpening of a linear upscale, a shader pass on the frame.
    Cas,
}

impl Filter {
    /// Whether a shader pass over the frame does it, so the picture can't go to a plane.
    pub fn is_shader(self) -> bool {
        matches!(self, Filter::Fsr1 | Filter::Cas)
    }
}

/// What a `window-rule` says about how a window is drawn when it is fullscreen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewScale {
    /// The size the window is told to draw at. Not used with a `factor`.
    pub render: (i32, i32),
    /// The render size as a part of the monitor's, in thousandths (670 is 0.67 of each side),
    /// which follows the monitor the window is on. 0 when `render` is the size.
    pub factor: u32,
    pub aspect: Aspect,
    pub filter: Filter,
    /// How hard `fsr1` and `cas` sharpen, 0 to 100 percent. `None` is each one's own default.
    pub sharpness: Option<u8>,
}

impl ViewScale {
    /// The render size on the monitor at `area`: `render`, or the `factor` of the monitor's
    /// size when there is one.
    pub fn render_on(&self, area: Rect) -> (i32, i32) {
        if self.factor == 0 {
            return self.render;
        }
        let part = |side: i32| {
            ((i64::from(side) * i64::from(self.factor) + 500) / 1000).clamp(1, i64::from(i32::MAX))
                as i32
        };
        (part(area.2), part(area.3))
    }

    /// The size to configure the window to on the monitor at `area`: the render size, or the
    /// monitor's own when the render size is not a size.
    pub fn configure_size(&self, area: Rect) -> (i32, i32) {
        let (w, h) = self.render_on(area);
        if w > 0 && h > 0 {
            (w, h)
        } else {
            (area.2, area.3)
        }
    }

    /// Where the picture of a window that draws at the render size goes on the monitor at
    /// `area`. Inside `area` for every aspect but `Fill`, whose rectangle contains it.
    pub fn display(&self, area: Rect) -> Rect {
        let (w, h) = self.render_on(area);
        if w <= 0 || h <= 0 || area.2 <= 0 || area.3 <= 0 {
            return area;
        }
        match self.aspect {
            Aspect::Stretch => area,
            Aspect::Fit => letterbox(area, (w, h)),
            Aspect::Fill => cover(area, (w, h)),
            Aspect::Integer => {
                let times = (area.2 / w).min(area.3 / h);
                if times < 1 {
                    letterbox(area, (w, h))
                } else {
                    centered(area, (w * times, h * times))
                }
            }
        }
    }
}

/// A rectangle of `size` in the middle of `area`.
fn centered(area: Rect, size: (i32, i32)) -> Rect {
    (
        area.0 + (area.2 - size.0) / 2,
        area.1 + (area.3 - size.1) / 2,
        size.0,
        size.1,
    )
}

/// The smallest rectangle with the shape of `size` that covers `area`, in its middle. Rounds
/// up, so no edge of `area` is left bare.
fn cover(area: Rect, size: (i32, i32)) -> Rect {
    let (aw, ah) = (i64::from(area.2), i64::from(area.3));
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    // Wider than the area: the height is what has to reach it, otherwise the width is.
    let (dw, dh) = if w * ah >= h * aw {
        ((w * ah + h - 1) / h, ah)
    } else {
        (aw, (h * aw + w - 1) / w)
    };
    centered(area, (dw.max(aw) as i32, dh.max(ah) as i32))
}

/// The biggest rectangle with the shape of `size` that fits in `area`, in its middle.
fn letterbox(area: Rect, size: (i32, i32)) -> Rect {
    let (aw, ah) = (i64::from(area.2), i64::from(area.3));
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    // `w / h` against `aw / ah`, without dividing: narrower than the area means the height
    // is what limits, wider means the width is.
    let (dw, dh) = if w * ah <= h * aw {
        ((w * ah + h / 2) / h, ah)
    } else {
        (aw, (h * aw + w / 2) / w)
    };
    centered(area, (dw.max(1) as i32, dh.max(1) as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = (0, 0, 3840, 2160);

    fn view(render: (i32, i32), factor: u32, aspect: Aspect) -> ViewScale {
        ViewScale {
            render,
            factor,
            aspect,
            filter: Filter::Linear,
            sharpness: None,
        }
    }

    #[test]
    fn factor_follows_the_monitor() {
        let v = view((0, 0), 670, Aspect::Fit);
        assert_eq!(v.configure_size(MONITOR), (2573, 1447));
        assert_eq!(v.configure_size((0, 0, 1920, 1080)), (1286, 724));
        // Same shape as the monitor: the picture fills it.
        assert_eq!(v.display(MONITOR), MONITOR);
    }

    #[test]
    fn size_ignores_the_monitor() {
        let v = view((1280, 720), 0, Aspect::Integer);
        assert_eq!(v.configure_size(MONITOR), (1280, 720));
        assert_eq!(v.display(MONITOR), (0, 0, 3840, 2160));
    }

    #[test]
    fn half_factor_is_a_whole_number_of_times() {
        let v = view((0, 0), 500, Aspect::Integer);
        assert_eq!(v.display(MONITOR), MONITOR);
    }
}
