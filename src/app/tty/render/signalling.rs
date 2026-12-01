//! What a monitor is told besides pixels, at the start of each frame: variable refresh rate, the
//! HDR signalling and the content type of the connector.

use super::super::*;
use crate::primitives::layout::Rect;

/// Bring what the monitor `lit` is told in line with the config and with the windows, which
/// `fullscreen` (the monitors a fullscreen window covers) and `desk` say. A switch is made when
/// it is needed, and a failure is logged once and not tried again every frame.
pub(super) fn sync_signalling(
    lit: &mut TtyOutput,
    drm: &DrmDevice,
    desk: &Desk<Window>,
    fullscreen: &[Rect],
) {
    // VRR follows the config, for `fullscreen`, whether a fullscreen window is on top. A
    // switch that needs a modeset blanks the screen, so only `always` does one.
    // wp_content_type_v1: what does the fullscreen window on top say it shows? Only checked
    // when the config uses it.
    let says_content = if lit.content_hint || lit.content_told.is_some() {
        crate::protocol::layer_shell::fullscreen_content(desk, output_rect(&lit.output))
    } else {
        None
    };
    let want_vrr = match lit.vrr_mode {
        Vrr::Off => false,
        Vrr::Always => !matches!(lit.vrr_support, VrrSupport::NotSupported),
        Vrr::Fullscreen => {
            matches!(lit.vrr_support, VrrSupport::Supported)
                && fullscreen.contains(&output_rect(&lit.output))
        }
    };
    if want_vrr != lit.vrr_on {
        match lit.compositor.use_vrr(want_vrr) {
            Ok(()) => {
                lit.vrr_on = want_vrr;
                tracing::info!(
                    "monitor {}: variable refresh rate {}",
                    lit.output.name(),
                    if want_vrr { "on" } else { "off" }
                );
            }
            Err(err) => {
                // don't retry every frame
                tracing::warn!(
                    "monitor {}: cannot switch variable refresh rate: {err}",
                    lit.output.name()
                );
                lit.vrr_support = VrrSupport::NotSupported;
            }
        }
    }

    // The HDR signalling goes out with the next frame, as part of its modeset commit.
    if lit.color_dirty {
        lit.color_dirty = false;
        if let Err(err) = lit.compositor.use_color_state(lit.color_target) {
            tracing::warn!(
                "monitor {}: cannot signal HDR, back to SDR: {err}",
                lit.output.name()
            );
            lit.color_target = ConnectorColorState::default();
            lit.hdr = None;
            lit.hdr_plan = None;
            lit.hdr_content = (None, None);
            lit.hdr_scanout = HdrScanout::default();
            lit.hdr_status = Status::Sdr(Unavailable::SignalRejected);
            let _ = lit.compositor.use_color_state(lit.color_target);
        }
    }

    // connector `content type` follows what the fullscreen window on top shows: Photo,
    // Cinema or Game. A failure is logged once, not retried every frame.
    let want_content = if lit.content_hint { says_content } else { None };
    if want_content != lit.content_told {
        lit.content_told = want_content;
        match set_connector_content_type(drm, lit.connector, want_content) {
            Ok(()) => tracing::info!(
                "monitor {}: content type {}",
                lit.output.name(),
                want_content.map_or("no data", Content::name)
            ),
            Err(err) => tracing::warn!(
                "monitor {}: cannot set the content type: {err:#}",
                lit.output.name()
            ),
        }
    }
}
