//! How long an app took from its launch to its first window on the screen, for the stats overlay.

use std::time::Duration;

/// A first window that took longer than this from its first frame to the screen was not in
/// sight when it opened (another workspace, a powered off monitor).
const OUT_OF_SIGHT: Duration = Duration::from_secs(1);

/// When the first window of an app went through each step, all on `CLOCK_MONOTONIC`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Startup {
    /// The launch. `None` when the process could not be read.
    pub launched: Option<Duration>,
    /// jff launched it, so `launched` is exact. Else it is the start of the process as the
    /// kernel tells it, in steps of 10 ms.
    pub by_jff: bool,
    /// The app connected to jff.
    pub connected: Duration,
    /// Its first window had something to show.
    pub first_frame: Option<Duration>,
    /// The vblank that put it on the screen.
    pub on_screen: Option<Duration>,
}

impl Startup {
    /// The window is on the screen since `at`.
    pub fn shown(&mut self, at: Duration) {
        let Some(first_frame) = self.first_frame else {
            return;
        };
        if at.saturating_sub(first_frame) <= OUT_OF_SIGHT {
            self.on_screen = Some(at);
        }
    }

    /// Launch to connection.
    pub fn connecting(&self) -> Option<Duration> {
        Some(self.connected.saturating_sub(self.launched?))
    }

    /// Connection to the first frame of the window.
    pub fn drawing(&self) -> Option<Duration> {
        Some(self.first_frame?.saturating_sub(self.connected))
    }

    /// First frame to the screen: jff's share.
    pub fn presenting(&self) -> Option<Duration> {
        Some(self.on_screen?.saturating_sub(self.first_frame?))
    }

    /// Everything that is known, `None` before the first frame.
    pub fn total(&self) -> Option<Duration> {
        let end = self.on_screen.or(self.first_frame)?;
        Some(end.saturating_sub(self.launched.unwrap_or(self.connected)))
    }
}

/// What can be said about the startup of a window's app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupInfo {
    First(Startup),
    /// The app had a window before this one.
    AlreadyRunning,
    /// All X11 windows come from one client, the X server.
    X11,
}

/// The start of a process on `CLOCK_BOOTTIME`, from the text of `/proc/PID/stat` (field 22, in
/// ticks of `hz` per second).
pub fn process_start(stat: &str, hz: u64) -> Option<Duration> {
    // The name in parentheses can hold anything, even `)`: go from the last one.
    let rest = &stat[stat.rfind(')')? + 1..];
    let ticks: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let nanos = u128::from(ticks) * 1_000_000_000 / u128::from(hz.max(1));
    Some(Duration::from_nanos(u64::try_from(nanos).ok()?))
}
