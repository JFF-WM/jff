//! How a frame goes to the display: which planes may take what it holds, and whether it waits
//! for the vblank. Decided from what the frame turned out to hold, with nothing else read, so
//! it can be tested without a GPU (`tests/it/frame_policy.rs`).

use super::super::*;

/// What the frame turned out to hold.
#[derive(Clone, Copy, Debug)]
pub struct PolicyInput {
    /// A fullscreen window covers the monitor and may be shown as the client coded it.
    pub direct_scanout: bool,
    /// An HDR monitor whose fullscreen window is tried on the primary plane this frame.
    pub hdr_scanout_try: bool,
    /// A maximized window fills an SDR monitor.
    pub flush_scanout: bool,
    /// The monitor is HDR: the frame is composited and encoded for the signal by a final pass.
    pub hdr: bool,
    /// The cursor is coded on its own and may take the cursor plane (HDR only).
    pub hdr_cursor_plane: bool,
    /// A fullscreen window covering the monitor asked for tearing, and the config allows it.
    pub tearing: bool,
    /// VRR is on.
    pub vrr: bool,
    /// The cursor is on this monitor.
    pub cursor: bool,
    /// A scaled window wants `nearest` sampling, which no plane does: only the cursor may go
    /// to a plane.
    pub software_scale: bool,
}

pub struct FramePolicy {
    pub flags: FrameFlags,
    pub presentation: PresentationMode,
}

pub fn frame_policy(input: &PolicyInput) -> FramePolicy {
    let PolicyInput {
        direct_scanout,
        hdr_scanout_try,
        flush_scanout,
        hdr,
        hdr_cursor_plane,
        tearing,
        vrr,
        cursor,
        software_scale,
    } = *input;
    let flags = if software_scale && !hdr {
        FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
    } else if direct_scanout {
        FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
    } else if hdr_scanout_try {
        // Only a buffer in the swapchain's format, and no plane for the cursor: its pixels
        // would not be taken as PQ.
        FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
    } else if flush_scanout {
        // A maximized window filling an SDR monitor: its buffer may go to the primary plane
        // in any format, a toast or panel above it may take an overlay plane, and the
        // cursor its own. When one of them cannot, the compositor draws the frame.
        FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
            | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT
            | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
    } else if !hdr {
        // A composited frame on an SDR monitor. Elements may go to the primary, overlay
        // and cursor planes. The cursor on its own plane means moving the pointer neither
        // redraws the desktop nor puts the cursor in the frame. The cursor elements are
        // plain surface or memory elements drawn outside the colour-conversion scope, so
        // the plane shows what the renderer would have, and the CRTC gamma (night light)
        // applies to every plane. Screencopy and screenshots build their own frame and are
        // not affected. If a plane cannot take an element, the compositor draws it into the
        // frame as before.
        FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
            | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT
            | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
    } else {
        // An HDR monitor: the frame is composited into its own texture and encoded by the
        // final pass, which a cursor on a plane would skip. A cursor that is coded on its
        // own (`hdr_cursor_plane`) may take the plane, nothing else may.
        if hdr_cursor_plane {
            FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else {
            FrameFlags::empty()
        }
    };

    // No plane but the primary one can flip async, so a cursor would be drawn into a copy of the
    // game's picture, and that copy waits for the GPU the game keeps busy. With VRR a normal
    // flip does not wait for a vblank either, and it leaves the cursor on its plane.
    let cursor_on_plane = direct_scanout && vrr && cursor;
    // The compositor falls back to a vsync flip when the frame can't be flipped async.
    let presentation = if tearing && !cursor_on_plane {
        PresentationMode::Async
    } else {
        PresentationMode::VSync
    };
    FramePolicy {
        flags,
        presentation,
    }
}
