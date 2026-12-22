//! `late-render`: hold a queued frame back until just before the vblank it is for. When that is
//! comes from `primitives::late_render`, here are the timer and the measuring.

use std::os::fd::{AsRawFd, OwnedFd};

use super::*;
use crate::primitives::late_render::Cycle;
use crate::protocol::presentation::monotonic_now;

/// A frame on its way to the screen, until its vblank.
pub(super) struct LateFrame {
    /// When it should have been started.
    pub start: Duration,
    /// When it was given to the kernel.
    pub queued: Duration,
    /// Signalled when the GPU is done with it.
    pub fence: Option<OwnedFd>,
    /// The vblank it is for.
    pub target: Duration,
    pub held: bool,
}

/// `struct sync_fence_info` of `linux/sync_file.h`.
#[repr(C)]
struct FenceInfo {
    obj_name: [u8; 32],
    driver_name: [u8; 32],
    status: i32,
    flags: u32,
    timestamp_ns: u64,
}

/// `struct sync_file_info`.
#[repr(C)]
struct FileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    fences: u64,
}

/// `SYNC_IOC_FILE_INFO`, `_IOWR('>', 4, struct sync_file_info)`.
const SYNC_IOC_FILE_INFO: u64 = 0xc038_3e04;
const _: () = assert!(std::mem::size_of::<FileInfo>() == 0x38);

/// When `fence` was signalled (CLOCK_MONOTONIC), `None` when it was not yet or can't be told.
fn signalled_at(fence: &OwnedFd) -> Option<Duration> {
    // SAFETY: both are plain numbers, all zero is valid.
    let mut parts: [FenceInfo; 8] = unsafe { std::mem::zeroed() };
    let mut info: FileInfo = unsafe { std::mem::zeroed() };
    info.num_fences = parts.len() as u32;
    info.fences = parts.as_mut_ptr() as u64;
    // SAFETY: the kernel writes `info` and at most `num_fences` parts, both live here.
    let done = unsafe { libc::ioctl(fence.as_raw_fd(), SYNC_IOC_FILE_INFO as _, &mut info) };
    if done != 0 || info.status != 1 {
        return None;
    }
    parts
        .iter()
        .take(info.num_fences as usize)
        .map(|part| Duration::from_nanos(part.timestamp_ns))
        .max()
        .filter(|at| !at.is_zero())
}

impl TtyOutput {
    fn cycle(&self) -> Option<Cycle> {
        let refresh = self.refresh();
        let mode = self.frame_rate_mode.as_ref().unwrap_or(&self.mode);
        let lines = u32::from(mode.vsync().2).max(1);
        let blank = lines.saturating_sub(u32::from(mode.size().1));
        Some(Cycle {
            last_vblank: self.last_vblank?,
            refresh,
            blank: refresh * blank / lines,
        })
    }

    /// When to start the frame that is queued, `None` for right away. With VRR a frame goes out
    /// when it comes, and a tearing one does not wait for the vblank either.
    pub(super) fn hold_until(&self, now: Duration) -> Option<Duration> {
        if self.vrr_on || self.async_flip || self.via_primary || self.powered_off {
            return None;
        }
        self.late.start_at(self.cycle()?, now)
    }

    /// The frame in flight reached the screen at `at`.
    pub(super) fn note_late_flip(&mut self, at: Duration) {
        let Some(frame) = self.late_frame.take() else {
            return;
        };
        let missed = at > frame.target + self.refresh() / 2;
        if frame.held {
            self.late.note_held(missed);
            if missed {
                tracing::debug!("monitor {}: a held frame came late", self.output.name());
            }
        } else {
            self.late.note_plain();
        }
        let done = match &frame.fence {
            // Not known: it can't have been later than the vblank.
            Some(fence) => signalled_at(fence).unwrap_or(at),
            None => frame.queued,
        };
        self.late
            .note_cost(done.max(frame.queued).saturating_sub(frame.start));
    }
}

impl JffState {
    /// Whether what is on screen now makes frames cost more than they usually do.
    pub(super) fn costly_scene(&self) -> bool {
        self.overview.is_some()
            || self.ws_slide.is_some()
            || self.screenshot.is_some()
            || !self.closing.is_empty()
    }

    /// Whether the queued frame of this monitor waits. Starts the timer that ends the wait.
    pub(super) fn hold_frame(&mut self, key: OutputKey) -> bool {
        if !self.config.late_render() || self.costly_scene() {
            return false;
        }
        let Backend::Tty(tty) = &mut self.backend else {
            return false;
        };
        let Some(lit) = tty.outputs.get_mut(&key) else {
            return false;
        };
        let now = monotonic_now();
        let Some(start) = lit.hold_until(now) else {
            // The timer went off, or the frame must not wait any more (VRR came on).
            return false;
        };
        if lit.late_start.is_some() {
            // Held already. A timer that went off too late does not make it wait again.
            return lit.late_timer.is_some();
        }
        lit.late_start = Some(start);
        // Going off is enough: the end of the loop pass draws what is queued.
        let timer = Timer::from_duration(start.saturating_sub(now));
        let token = tty.loop_handle.insert_source(timer, move |_, _, state| {
            if let Backend::Tty(tty) = &mut state.backend {
                if let Some(lit) = tty.outputs.get_mut(&key) {
                    lit.late_timer = None;
                }
            }
            TimeoutAction::Drop
        });
        lit.late_timer = token.ok();
        lit.late_timer.is_some()
    }
}
