//! Content frame rate (`wp_content_frame_rate_v1`) and the choice of a display mode for it. Pure:
//! the protocol module remembers what a client said, `app/tty/render/signalling.rs` acts on it.
//!
//! A rate is the rational the client sent (`24000/1001`), never rounded, so the two families
//! `n` and `n * 1000 / 1001` stay apart. A mode suits a rate when its refresh is an integer
//! multiple `k` of it: every frame is then on screen for exactly `k` scanouts. Modes within
//! [`EXACT_PPM`] of a multiple beat modes within [`CLOSE_PPM`] (a 24.000 Hz mode for 23.976 fps
//! content drifts a frame every ~17 s, which is still better than 2:3 judder), then the lowest
//! `k` wins (24 Hz over 48 Hz, as the protocol's motivation asks), then the smallest error.

/// A mode this close to a multiple of the content rate counts as exact. DRM refresh is derived
/// from the pixel clock, so `59.94` modes are never exactly `60000/1001`.
pub const EXACT_PPM: u64 = 500;
/// A mode this close is a compatible rate (24.000 for 23.976, which are 1001 ppm apart), used
/// only when no exact one exists.
pub const CLOSE_PPM: u64 = 2000;
/// Highest multiple considered: a 5 fps source on a 60 Hz panel (k = 12) is left alone.
pub const MAX_MULTIPLE: u64 = 8;

/// The rate a client stated, in frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    /// `None` for the protocol's "unknown" (numerator 0) and for a zero denominator.
    pub fn new(num: u32, den: u32) -> Option<Self> {
        (num != 0 && den != 0).then_some(Self { num, den })
    }
}

/// A mode the monitor has: `id` is the caller's index, `refresh_mhz` its refresh in mHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: usize,
    pub refresh_mhz: u32,
}

/// How far `refresh_mhz` is from its nearest multiple of `rate`: `(k, error in ppm)`. `None`
/// when that multiple is 0 or above [`MAX_MULTIPLE`].
pub fn nearest_multiple(rate: FrameRate, refresh_mhz: u32) -> Option<(u64, u64)> {
    // refresh_mhz / 1000 Hz  vs  k * num / den Hz, compared as refresh * den  vs  k * num * 1000
    let lhs = refresh_mhz as u128 * rate.den as u128;
    let unit = rate.num as u128 * 1000;
    let k = (lhs + unit / 2) / unit;
    if k == 0 || k > MAX_MULTIPLE as u128 {
        return None;
    }
    let rhs = k * unit;
    let diff = lhs.abs_diff(rhs);
    Some((k as u64, (diff * 1_000_000 / rhs) as u64))
}

/// The `id` of the candidate that suits `rate` best, `None` when none is within [`CLOSE_PPM`] of
/// a multiple.
pub fn best_mode(rate: FrameRate, candidates: &[Candidate]) -> Option<usize> {
    candidates
        .iter()
        .filter_map(|c| {
            let (k, ppm) = nearest_multiple(rate, c.refresh_mhz)?;
            let tier = match ppm {
                p if p <= EXACT_PPM => 0u8,
                p if p <= CLOSE_PPM => 1,
                _ => return None,
            };
            Some(((tier, k, ppm, c.id), c.id))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, id)| id)
}

/// The refresh a variable refresh rate panel is told to run at for `rate`: the lowest multiple of
/// the content rate that is at least the panel's minimum (`min_hz`), so each frame is on screen
/// for a whole number of scanouts and the panel never falls below the range it can follow (low
/// framerate compensation). `max_mhz` is the highest refresh it may take. Returns `(k, mHz)`,
/// `None` when that multiple is above `max_mhz` (content faster than the panel).
pub fn vrr_target(rate: FrameRate, min_hz: u32, max_mhz: u32) -> Option<(u64, u32)> {
    let num = rate.num as u128;
    let den = rate.den as u128;
    let k = ((min_hz as u128 * den).div_ceil(num)).max(1);
    let target = (k * num * 1000 + den / 2) / den;
    let target = u32::try_from(target).ok()?;
    (target <= max_mhz).then_some((k as u64, target))
}

/// The vertical timings of a mode that matter when only its refresh changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub clock_khz: u32,
    pub htotal: u16,
    pub vdisplay: u16,
    pub vsync_start: u16,
    pub vsync_end: u16,
    pub vtotal: u16,
}

impl Timing {
    /// The refresh in mHz, the way the kernel computes it.
    pub fn refresh_mhz(self) -> u32 {
        let lines = self.htotal as u128 * self.vtotal as u128;
        if lines == 0 {
            return 0;
        }
        ((self.clock_khz as u128 * 1_000_000 + lines / 2) / lines) as u32
    }
}

/// The same mode at a lower refresh: same pixel clock, same horizontal timings, and the extra
/// lines go to the vertical front porch (`vsync_start`, `vsync_end` and `vtotal` move together,
/// sync width and back porch stay). A panel that follows variable refresh takes this without
/// retraining its link, and drivers that support it (amdgpu with `freesync_video`) treat such
/// a mode as no full modeset. `None` when `target_mhz` is above the refresh of `t`, or the
/// lines do not fit.
pub fn stretch_front_porch(t: Timing, target_mhz: u32) -> Option<Timing> {
    if target_mhz == 0 || t.clock_khz == 0 || t.htotal == 0 || t.vtotal <= t.vdisplay {
        return None;
    }
    let per_line = t.htotal as u128 * target_mhz as u128;
    let vtotal = (t.clock_khz as u128 * 1_000_000 + per_line / 2) / per_line;
    let vtotal = u16::try_from(vtotal).ok()?;
    if vtotal < t.vtotal {
        return None;
    }
    let delta = vtotal - t.vtotal;
    Some(Timing {
        vsync_start: t.vsync_start.checked_add(delta)?,
        vsync_end: t.vsync_end.checked_add(delta)?,
        vtotal,
        ..t
    })
}
