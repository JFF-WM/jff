//! Stats for nerds, after a frame: what the frame did, as the overlay and `jff msg stats` show
//! it.

use super::super::*;
use crate::primitives::layout::Rect;

/// What the stats overlay learns while the frame is built, before anything is queued.
pub(super) struct NerdFrame {
    /// The window the overlay follows, and what is known about it.
    pub window: Option<(WlSurface, crate::feature::stats::WindowFacts)>,
    /// The overlay itself is drawn over the window.
    pub overlay: bool,
    /// A fullscreen or flush window covers the monitor.
    pub covering: bool,
    /// The overview is open on this monitor.
    pub overview: bool,
    /// Why the HDR path refused to put the window on the plane.
    pub decline: Option<String>,
    /// Whether the window would be scanned out without the overlay.
    pub alt: Option<bool>,
    /// The frame is shown without waiting for the vblank.
    pub async_flip: bool,
}

impl NerdFrame {
    pub fn new(
        window: Option<(WlSurface, crate::feature::stats::WindowFacts)>,
        overlay: bool,
    ) -> Self {
        Self {
            window,
            overlay,
            covering: false,
            overview: false,
            decline: None,
            alt: None,
            async_flip: false,
        }
    }
}

/// What is known about the frame once it has been drawn.
pub(super) struct FrameStats<'a> {
    /// The window the user works in, to tell a maximized window drawn flush.
    pub focused: Option<&'a Window>,
    /// The frame went to the display.
    pub queued: bool,
    /// The vblank the frame was drawn for.
    pub presented_at: Duration,
    /// Where the cost of the frame is counted from.
    pub cost_from: std::time::Instant,
    /// How long the CPU waited for the GPU, if it did.
    pub gpu_wait: Option<Duration>,
    pub locked: bool,
    /// An area screenshot replaced layers and windows.
    pub frozen: bool,
    /// The monitors a fullscreen window covers, and this monitor's rectangle.
    pub fullscreen: &'a [Rect],
    pub rect: Rect,
    /// Input method candidates are on screen.
    pub popups: bool,
    /// Whether the cursor went to the cursor plane, `None` when no frame was built.
    pub cursor_on_plane: Option<bool>,
    pub cursor_near: bool,
    /// How many elements the cursor made.
    pub cursor_len: usize,
    pub cursor_plane_allowed: bool,
    /// The frame is zoomed, and the pointer is drawn on top of the zoomed frame.
    pub zoomed: bool,
    pub cursor_on_top: bool,
}

/// Count the frame and, when the overlay is due, rebuild the numbers it shows. The numbers are
/// rebuilt a few times a second, not per frame.
pub(super) fn record_frame_stats(
    stats: &mut crate::feature::stats::StatsOverlay,
    config: &Config,
    lit: &TtyOutput,
    nerd: &mut NerdFrame,
    frame: FrameStats<'_>,
) {
    crate::zone!("frame: stats");
    let Some((surface, win)) = &nerd.window else {
        return;
    };
    let async_flip = nerd.async_flip;
    let FrameStats {
        focused,
        queued,
        presented_at,
        cost_from,
        gpu_wait,
        locked,
        frozen,
        fullscreen,
        rect,
        popups,
        cursor_on_plane,
        cursor_near,
        cursor_len,
        cursor_plane_allowed,
        zoomed,
        cursor_on_top,
    } = frame;
    if queued {
        let name = lit.output.name();
        // The vblank this frame was drawn for. Under VRR or tearing the flip does not
        // wait for one, and after an idle spell the frame clock is not to be trusted.
        let refresh = lit.refresh();
        let predicted = if lit.vrr_on || async_flip {
            None
        } else {
            nerd::countable_prediction(lit.last_vblank, presented_at, refresh)
        };
        stats.note_queued(&name, predicted, refresh);
        let spent = cost_from.elapsed();
        stats.note_cost(
            &name,
            crate::protocol::presentation::monotonic_now(),
            nerd::FrameCost {
                cpu: spent.saturating_sub(gpu_wait.unwrap_or_default()),
                gpu_wait,
            },
        );
    }
    if !stats.due(std::time::Instant::now()) {
        return;
    }
    // fullscreen, or maximized and drawn flush: either may go to the plane
    let flush = focused.is_some_and(crate::render::effects::rounded::is_flush);
    let path = if lit.scanning_out {
        nerd::Path::Direct
    } else {
        nerd::Path::Composited(if locked {
            nerd::Why::Locked
        } else if frozen {
            nerd::Why::Screenshot
        } else if nerd.overview {
            nerd::Why::Overview
        } else if !(win.fullscreen || flush) {
            nerd::Why::NotFullscreen
        } else if !nerd.covering {
            nerd::Why::NotCovering
        } else if nerd.overlay {
            nerd::Why::StatsOverlay
        } else if let Some(text) = nerd.decline.take() {
            nerd::Why::Hdr(text)
        } else if layers_shown(&lit.output, layers_above(fullscreen, rect, false)) {
            nerd::Why::LayerOver
        } else if popups {
            nerd::Why::PopupOver
        } else {
            nerd::Why::PlaneRefused
        })
    };
    let cursor = cursor_on_plane.map(|on_plane| {
        if !cursor_near {
            nerd::Cursor::Elsewhere
        } else if cursor_len == 0 {
            nerd::Cursor::Hidden
        } else if on_plane {
            nerd::Cursor::Hardware
        } else {
            nerd::Cursor::Software(if lit.hdr.is_some() && !cursor_plane_allowed {
                nerd::CursorWhy::Hdr
            } else if zoomed && !cursor_on_top {
                nerd::CursorWhy::Zoomed
            } else {
                nerd::CursorWhy::PlaneRefused
            })
        }
    });
    let snapshot = stats_snapshot(
        surface, win, lit, config, path, nerd.alt, async_flip, cursor,
    );
    stats.store(
        snapshot,
        std::time::Instant::now(),
        crate::protocol::presentation::monotonic_now(),
    );
}
