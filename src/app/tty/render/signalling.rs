//! What a monitor is told besides pixels, at the start of each frame: variable refresh rate, the
//! HDR signalling, the content type of the connector and the display mode that suits the content
//! frame rate of the fullscreen window.

use super::super::*;
use crate::primitives::frame_rate::{
    best_mode, stretch_front_porch, vrr_target, Candidate, FrameRate, Timing,
};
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
    crate::zone!("frame: monitor signals");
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

    sync_frame_rate(lit, drm, desk, fullscreen);
}

/// `JFF_CONTENT_FRAME_RATE=0` leaves the display mode alone whatever clients state. On otherwise.
fn frame_rate_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("JFF_CONTENT_FRAME_RATE").map_or(true, |v| v != "0"))
}

/// With variable refresh rate on: the fastest mode of the monitor, with its vertical front porch
/// stretched to the lowest multiple of `rate` that the panel's refresh range (EDID) allows. The
/// pixel clock does not change, so a driver that can do it (amdgpu with `freesync_video=1`)
/// applies it without a full modeset. `None` without the range, or when the content is faster
/// than the mode.
fn vrr_retimed(
    rate: FrameRate,
    drm: &DrmDevice,
    connector: connector::Handle,
    modes: &[DrmMode],
) -> Option<DrmMode> {
    let (min_hz, _) = edid::vertical_range(&read_edid_bytes(drm, connector)?)?;
    let base = modes
        .iter()
        .max_by_key(|m| Mode::from((*m).clone()).refresh)?;
    let base_mhz = Mode::from(base.clone()).refresh.max(0) as u32;
    let (_, target_mhz) = vrr_target(rate, u32::from(min_hz), base_mhz)?;
    let (_, vdisplay) = base.size();
    let (vsync_start, vsync_end, vtotal) = base.vsync();
    let timing = Timing {
        clock_khz: base.clock(),
        htotal: base.hsync().2,
        vdisplay,
        vsync_start,
        vsync_end,
        vtotal,
    };
    let new = stretch_front_porch(timing, target_mhz)?;
    if new == timing {
        return Some(base.clone());
    }
    let mut raw: drm_ffi::drm_mode_modeinfo = base.clone().into();
    raw.vsync_start = new.vsync_start;
    raw.vsync_end = new.vsync_end;
    raw.vtotal = new.vtotal;
    raw.vrefresh = (new.refresh_mhz() + 500) / 1000;
    Some(DrmMode::from(raw))
}

/// wp_content_frame_rate_v1: while a fullscreen window covering the monitor states the cadence
/// of its content, give the monitor a refresh that is a whole multiple of it, so each frame is on
/// screen for a whole number of scanouts: with variable refresh rate on, the fastest mode with a stretched front porch
/// ([`vrr_retimed`]), otherwise the mode whose refresh is the best multiple
/// (`primitives::frame_rate::best_mode`). Back to the configured mode when the window leaves
/// fullscreen or drops the hint. Only checked when a fullscreen window covers the monitor or a
/// mode was switched. A switch may modeset, and a failure is logged once, not retried every
/// frame. Monitors on a secondary GPU keep their mode (their frames cross as a copy).
fn sync_frame_rate(lit: &mut TtyOutput, drm: &DrmDevice, desk: &Desk<Window>, fullscreen: &[Rect]) {
    if lit.via_primary || !frame_rate_enabled() {
        return;
    }
    let rect = output_rect(&lit.output);
    let covered = fullscreen.contains(&rect);
    if !covered && lit.frame_rate_told.is_none() {
        return;
    }
    let want = if covered {
        crate::protocol::layer_shell::fullscreen_frame_rate(desk, rect)
    } else {
        None
    };
    if want == lit.frame_rate_told {
        return;
    }
    // Remembered before the switch, so a failure is not tried again every frame.
    lit.frame_rate_told = want;

    let info = match drm.get_connector(lit.connector, false) {
        Ok(info) => info,
        Err(err) => {
            tracing::warn!(
                "monitor {}: cannot read the modes for the content frame rate: {err}",
                lit.output.name()
            );
            return;
        }
    };
    let modes: Vec<DrmMode> = info
        .modes()
        .iter()
        .filter(|m| m.size() == lit.mode.size())
        .cloned()
        .collect();
    let candidates: Vec<Candidate> = modes
        .iter()
        .enumerate()
        .map(|(id, m)| Candidate {
            id,
            refresh_mhz: Mode::from(m.clone()).refresh.max(0) as u32,
        })
        .collect();
    let retimed = want
        .filter(|_| lit.vrr_on)
        .and_then(|rate| vrr_retimed(rate, drm, lit.connector, &modes));
    let discrete = want
        .and_then(|rate| best_mode(rate, &candidates))
        .map(|id| modes[id].clone());
    if let Some(rate) = want {
        // Said once per change of the rate, so a hint that leads nowhere is not silent.
        let refreshes: Vec<String> = candidates
            .iter()
            .map(|c| format!("{:.3}", c.refresh_mhz as f64 / 1000.0))
            .collect();
        if retimed.is_some() || discrete.is_some() {
            tracing::debug!(
                "monitor {}: content frame rate {}/{}, vrr {}, modes [{}]",
                lit.output.name(),
                rate.num,
                rate.den,
                lit.vrr_on,
                refreshes.join(", ")
            );
        } else {
            tracing::info!(
                "monitor {}: content frame rate {}/{}: no refresh to use (vrr {}, modes [{}] Hz), staying",
                lit.output.name(),
                rate.num,
                rate.den,
                if lit.vrr_on { "on" } else { "off" },
                refreshes.join(", ")
            );
        }
    }
    let how = if retimed.is_some() { "retimed" } else { "mode" };
    let target = retimed.or(discrete).unwrap_or_else(|| lit.mode.clone());
    let current = lit.frame_rate_mode.as_ref().unwrap_or(&lit.mode);
    if target == *current {
        return;
    }
    match lit.compositor.use_mode(target.clone()) {
        Ok(()) => {
            let wl_mode = Mode::from(target.clone());
            tracing::info!(
                "monitor {}: {} {}x{}@{:.3} for content at {}",
                lit.output.name(),
                if want.is_some() { how } else { "back to mode" },
                wl_mode.size.w,
                wl_mode.size.h,
                wl_mode.refresh as f64 / 1000.0,
                want.map_or("an unknown rate".to_string(), |r| format!(
                    "{}/{} fps",
                    r.num, r.den
                ))
            );
            // Same size, so no relayout: clients and presentation feedback see the new refresh.
            lit.output
                .change_current_state(Some(wl_mode), None, None, None);
            lit.frame_rate_mode = (target != lit.mode).then_some(target);
            lit.queue_redraw();
        }
        Err(err) => tracing::warn!(
            "monitor {}: cannot switch the mode for the content frame rate: {err}",
            lit.output.name()
        ),
    }
}
