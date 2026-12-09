//! The rules of an output view: a rectangle on a monitor that shows a virtual output of its
//! own (see `feature/output_views.rs`). What size the view and its output get, and where the
//! output sits in the shared space. Pure, so it is tested without a compositor.
//!
//! The output of a view is not laid out beside the monitors: it sits at a far place of the
//! shared space, one slot for each view, where no pointer, window placement or monitor
//! arrangement ever looks.

use crate::primitives::layout::{center_in, contains, intersects, Rect};

/// How many views may exist at once.
pub const MAX_VIEWS: usize = 4;
/// The smallest output a view can have.
pub const MIN_SIZE: (i32, i32) = (320, 200);
/// The largest side of an output (the same limit as the transient outputs of the protocol).
pub const MAX_SIDE: i32 = 16384;
/// Where the first slot is, on the x axis of the shared space. Far from any real monitor.
pub const ORIGIN_X: i32 = 1_000_000;
/// The distance between two slots: more than the largest output.
pub const SLOT_STRIDE: i32 = 20_000;

/// What `plan` decides for a new view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The view on its monitor.
    pub rect: Rect,
    /// The size of its output.
    pub output_size: (i32, i32),
    /// The output keeps its size when the view is resized (a size was asked for), instead of
    /// following the view.
    pub fixed: bool,
}

/// Where the output of slot `slot` is in the shared space.
pub fn slot_origin(slot: usize) -> (i32, i32) {
    (ORIGIN_X + slot as i32 * SLOT_STRIDE, 0)
}

/// `size` if it is one an output can have.
pub fn check_size(size: (i32, i32)) -> Result<(i32, i32), String> {
    if size.0 < MIN_SIZE.0 || size.1 < MIN_SIZE.1 || size.0 > MAX_SIDE || size.1 > MAX_SIDE {
        return Err(format!(
            "{}x{} is not a size for an output view, it is at least {}x{} and each side at most {MAX_SIDE}",
            size.0, size.1, MIN_SIZE.0, MIN_SIZE.1
        ));
    }
    Ok(size)
}

/// `n` made even: the modes of the outputs of views have even sides.
pub fn even(n: i32) -> i32 {
    n & !1
}

/// The view and the output of a new view on a monitor whose usable room is `usable`.
///
/// Without a size the output follows the view: the view takes 60% of the room, in the middle,
/// and the output has its size (even sides). With a size the output has that size and stays
/// so: the view is as big, in the middle, or as big as fits in 90% of the room with the same
/// proportions when that is not enough.
pub fn plan(usable: Rect, size: Option<(i32, i32)>) -> Result<Plan, String> {
    if usable.2 <= 0 || usable.3 <= 0 {
        return Err("the monitor has no room for a view".to_string());
    }
    let Some(size) = size else {
        let w = (usable.2 * 3 / 5).max(MIN_SIZE.0).min(usable.2);
        let h = (usable.3 * 3 / 5).max(MIN_SIZE.1).min(usable.3);
        let rect = place((w, h), usable);
        let output_size = (even(w).max(2), even(h).max(2));
        return Ok(Plan {
            rect,
            output_size,
            fixed: false,
        });
    };
    let size = check_size(size)?;
    let (max_w, max_h) = (usable.2 * 9 / 10, usable.3 * 9 / 10);
    let view = if size.0 <= max_w && size.1 <= max_h {
        size
    } else {
        let factor =
            (f64::from(max_w) / f64::from(size.0)).min(f64::from(max_h) / f64::from(size.1));
        (
            ((f64::from(size.0) * factor).round() as i32).max(1),
            ((f64::from(size.1) * factor).round() as i32).max(1),
        )
    };
    Ok(Plan {
        rect: place(view, usable),
        output_size: size,
        fixed: true,
    })
}

/// A rect of `size` in the middle of `room`.
fn place(size: (i32, i32), room: Rect) -> Rect {
    let pos = center_in(size, room);
    (pos.0, pos.1, size.0, size.1)
}

/// How the picture of an output goes into its view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// The part of the output's picture that is kept, from its top left.
    pub crop: (i32, i32),
    /// What the kept part is scaled by to fill the view.
    pub factor: (f64, f64),
}

/// How an output of `output` pixels is shown in `view`. Sides that differ by a pixel (the
/// output of a followed view has even sides) are cut, not scaled, so the picture stays 1:1.
pub fn fit(view: Rect, output: (i32, i32)) -> Fit {
    let near = |view: i32, output: i32| (view - output).abs() <= 1;
    if near(view.2, output.0) && near(view.3, output.1) {
        return Fit {
            crop: (view.2.min(output.0), view.3.min(output.1)),
            factor: (1.0, 1.0),
        };
    }
    Fit {
        crop: output,
        factor: (
            f64::from(view.2) / f64::from(output.0.max(1)),
            f64::from(view.3) / f64::from(output.1.max(1)),
        ),
    }
}

/// How a point of a view on its monitor and the same point of its output go into each other.
/// The map is linear and has no edges, so a drag that leaves the view goes on in the output's
/// space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewMap {
    view: Rect,
    area: Rect,
    factor: (f64, f64),
}

impl ViewMap {
    /// The map of a view at `view` on its monitor, for an output that covers `area`.
    pub fn new(view: Rect, area: Rect) -> Self {
        let factor = fit(view, (area.2, area.3)).factor;
        let sane = |f: f64| if f.is_finite() && f > 0.0 { f } else { 1.0 };
        Self {
            view,
            area,
            factor: (sane(factor.0), sane(factor.1)),
        }
    }

    /// The point of the output that is shown at the point `host` of the monitor.
    pub fn to_view(&self, host: (f64, f64)) -> (f64, f64) {
        (
            f64::from(self.area.0) + (host.0 - f64::from(self.view.0)) / self.factor.0,
            f64::from(self.area.1) + (host.1 - f64::from(self.view.1)) / self.factor.1,
        )
    }

    /// Where on the monitor the point `at` of the output is shown.
    pub fn to_host(&self, at: (f64, f64)) -> (f64, f64) {
        (
            f64::from(self.view.0) + (at.0 - f64::from(self.area.0)) * self.factor.0,
            f64::from(self.view.1) + (at.1 - f64::from(self.area.1)) * self.factor.1,
        )
    }

    /// `host` is on what the view draws. A view one pixel wider than its output draws no more
    /// than the output (see `fit`), so that pixel is still the monitor's.
    pub fn shows(&self, host: (f64, f64)) -> bool {
        contains(self.view, host) && contains(self.area, self.to_view(host))
    }

    /// The origin to give the pointer for a surface that is at `loc` in the output, with the
    /// pointer at `host` on the monitor. The client works out its local position as the pointer
    /// minus this, so it is right at `host` also when the view is scaled.
    pub fn surface_origin(&self, host: (f64, f64), loc: (f64, f64)) -> (f64, f64) {
        let at = self.to_view(host);
        (host.0 - (at.0 - loc.0), host.1 - (at.1 - loc.1))
    }
}

/// Whether the view is drawn in the frame of its monitor at `host`: not under a fullscreen
/// window that covers the monitor, not while the overview is up, and only if it is on screen.
pub fn is_shown(view: Rect, host: Rect, covered: bool, overview: bool) -> bool {
    !covered && !overview && intersects(view, host)
}

/// Whether a view shows its output 1:1 over the whole monitor: the view is exactly the
/// monitor, the output has exactly the view's size (no cut, no scaling, so no off-by-one from
/// the even sides of a followed output), and neither the monitor nor the output is scaled.
/// Only then can a window that fills the output reach the primary plane as the client coded
/// it (direct scanout, `render/scene.rs`). Anything else is composited.
pub fn fills_host(
    view: Rect,
    host: Rect,
    output: (i32, i32),
    host_scale: f64,
    output_scale: f64,
) -> bool {
    let unscaled = |scale: f64| (scale - 1.0).abs() < 1e-6;
    view == host && (view.2, view.3) == output && unscaled(host_scale) && unscaled(output_scale)
}

/// How long a followed view's size has to stay the same before its output takes it, so
/// dragging an edge does not configure the windows inside on every step.
pub const DEBOUNCE_MS: u64 = 80;

/// The size the output of a followed view takes for the view `rect`: even sides, inside the
/// limits of an output.
pub fn follow_size(rect: Rect) -> (i32, i32) {
    (
        even(rect.2.clamp(MIN_SIZE.0, MAX_SIDE)),
        even(rect.3.clamp(MIN_SIZE.1, MAX_SIDE)),
    )
}

/// The size a followed view's output is about to take, and since when it has been asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending(Option<((i32, i32), u64)>);

impl Pending {
    /// The view wants `size` at `now` (ms). Asking for what the output has already cancels it,
    /// asking again for the same size keeps the time of the first ask.
    pub fn note(&mut self, size: (i32, i32), current: (i32, i32), now: u64) {
        if size == current {
            self.0 = None;
        } else if self.0.map(|(pending, _)| pending) != Some(size) {
            self.0 = Some((size, now));
        }
    }

    /// The size to apply at `now`, if it has stood for `DEBOUNCE_MS`. It is taken.
    pub fn due(&mut self, now: u64) -> Option<(i32, i32)> {
        let (size, since) = self.0?;
        if now.saturating_sub(since) < DEBOUNCE_MS {
            return None;
        }
        self.0 = None;
        Some(size)
    }

    /// Ms left until a pending size is due, `None` without one.
    pub fn wait(&self, now: u64) -> Option<u64> {
        let (_, since) = self.0?;
        Some((since + DEBOUNCE_MS).saturating_sub(now).max(1))
    }
}

/// Where a view goes when it is attached to a window whose rectangle on the monitor is `room`.
///
/// A followed view (`fixed` false) fills the window, and its output follows (`follow_size`).
/// A view with a fixed output keeps its size 1:1 in the middle of the window when it fits, and
/// otherwise is scaled down, keeping the proportions, to the biggest that fits, in the middle.
pub fn attach_rect(room: Rect, output: (i32, i32), fixed: bool) -> Rect {
    if !fixed {
        return room;
    }
    let (ow, oh) = (output.0.max(1), output.1.max(1));
    if ow <= room.2 && oh <= room.3 {
        return place((ow, oh), room);
    }
    if room.2 <= 0 || room.3 <= 0 {
        return (room.0, room.1, 1, 1);
    }
    let factor = (f64::from(room.2) / f64::from(ow)).min(f64::from(room.3) / f64::from(oh));
    let w = ((f64::from(ow) * factor).round() as i32).clamp(1, room.2);
    let h = ((f64::from(oh) * factor).round() as i32).clamp(1, room.3);
    place((w, h), room)
}

#[cfg(test)]
mod attach_tests {
    use super::attach_rect;

    #[test]
    fn followed_view_fills_the_window() {
        assert_eq!(
            attach_rect((10, 20, 800, 600), (640, 480), false),
            (10, 20, 800, 600)
        );
    }

    #[test]
    fn fixed_output_that_fits_is_centred_one_to_one() {
        assert_eq!(
            attach_rect((0, 0, 1000, 800), (640, 360), true),
            (180, 220, 640, 360)
        );
    }

    #[test]
    fn fixed_output_that_does_not_fit_is_scaled_and_centred() {
        // 1280x720 into 640x640: 640x360, centred vertically.
        assert_eq!(
            attach_rect((100, 100, 640, 640), (1280, 720), true),
            (100, 240, 640, 360)
        );
    }
}
