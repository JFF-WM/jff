//! Measures how long apps take to start (`primitives::startup`), for the stats overlay,
//! `jff msg stats` and the log. Always on: a window can only be measured while it opens. It
//! costs one read in `/proc` per connection and nothing once the window is on the screen.

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;

use crate::feature::outputs::output_rect;
use crate::primitives::layout;
use crate::primitives::startup::{process_start, Startup, StartupInfo};
use crate::protocol::presentation::monotonic_now;
use crate::state::{is_window_for, ClientState, JffState};

/// Processes jff launched and when. An app that did not connect in this time is forgotten.
static LAUNCHES: Mutex<Vec<(u32, Duration)>> = Mutex::new(Vec::new());
const FORGET_AFTER: Duration = Duration::from_secs(60);

/// jff launched `pid` at `at`.
pub(crate) fn note_launch(pid: u32, at: Duration) {
    if let Ok(mut launches) = LAUNCHES.lock() {
        launches.retain(|(old, then)| *old != pid && *then + FORGET_AFTER > at);
        launches.push((pid, at));
    }
}

fn launch_of(pid: u32) -> Option<Duration> {
    let mut launches = LAUNCHES.lock().ok()?;
    let index = launches.iter().position(|(p, _)| *p == pid)?;
    Some(launches.swap_remove(index).1)
}

/// When a client started, taken when it connects.
#[derive(Debug)]
pub struct ClientStart {
    launched: Option<Duration>,
    by_jff: bool,
    connected: Duration,
    had_window: AtomicBool,
}

impl ClientStart {
    pub fn of(stream: &UnixStream) -> Self {
        let connected = monotonic_now();
        let pid = crate::state::peer_pid(stream);
        let ours = pid.and_then(launch_of);
        Self {
            launched: ours
                .or_else(|| started_at(pid?, connected))
                .map(|at| at.min(connected)),
            by_jff: ours.is_some(),
            connected,
            had_window: AtomicBool::new(false),
        }
    }
}

/// When the process `pid` started, on `CLOCK_MONOTONIC` (`now` is the time on it).
fn started_at(pid: u32, now: Duration) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // SAFETY: plain calls, `boot` outlives the second one.
    let (hz, boot) = unsafe {
        let mut boot: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut boot) != 0 {
            return None;
        }
        (libc::sysconf(libc::_SC_CLK_TCK), boot)
    };
    let boot = Duration::new(boot.tv_sec as u64, boot.tv_nsec as u32);
    let age = boot.saturating_sub(process_start(&stat, u64::try_from(hz).ok()?)?);
    now.checked_sub(age)
}

/// A first window that is not on the screen yet.
pub struct Opening {
    surface: WlSurface,
    startup: Startup,
    /// The monitor whose frame in flight has it.
    drawn_on: Option<String>,
}

fn keep(surface: &WlSurface, info: StartupInfo) {
    with_states(surface, |states| {
        let slot = states
            .data_map
            .get_or_insert_threadsafe(|| Mutex::new(None));
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(info);
        }
    });
}

/// What is known about the startup of the app of `surface`, a toplevel.
pub fn info(surface: &WlSurface) -> Option<StartupInfo> {
    with_states(surface, |states| {
        let slot = states.data_map.get::<Mutex<Option<StartupInfo>>>()?;
        *slot.lock().ok()?
    })
}

impl JffState {
    /// `surface` got a toplevel.
    pub(crate) fn startup_new_window(&mut self, surface: &WlSurface) {
        if self.surface_client_is_bridge(surface) {
            keep(surface, StartupInfo::X11);
            return;
        }
        let Some(client) = surface.client() else {
            return;
        };
        let Some(start) = client
            .get_data::<ClientState>()
            .and_then(|data| data.start.as_ref())
        else {
            return;
        };
        if start.had_window.swap(true, Ordering::Relaxed) {
            keep(surface, StartupInfo::AlreadyRunning);
            return;
        }
        self.openings.push(Opening {
            surface: surface.clone(),
            startup: Startup {
                launched: start.launched,
                by_jff: start.by_jff,
                connected: start.connected,
                first_frame: None,
                on_screen: None,
            },
            drawn_on: None,
        });
    }

    /// A commit of `surface` was applied.
    #[inline]
    pub(crate) fn startup_commit(&mut self, surface: &WlSurface) {
        if self.openings.is_empty() {
            return;
        }
        let Some(opening) = self
            .openings
            .iter_mut()
            .find(|o| o.surface == *surface && o.startup.first_frame.is_none())
        else {
            return;
        };
        if with_renderer_surface_state(surface, |state| state.buffer().is_some()) == Some(true) {
            opening.startup.first_frame = Some(monotonic_now());
            keep(surface, StartupInfo::First(opening.startup));
        }
    }

    /// A frame of `output` was drawn and is on its way to the screen.
    #[inline]
    pub(crate) fn startup_drawn(&mut self, output: &Output) {
        if self.openings.is_empty() {
            return;
        }
        let rect = output_rect(output);
        let now = Instant::now();
        for opening in &mut self.openings {
            if opening.startup.first_frame.is_none() || opening.drawn_on.is_some() {
                continue;
            }
            let drawn = self
                .desk
                .find_by(|w| is_window_for(w, &opening.surface))
                .is_some_and(|entry| {
                    let size = entry.window.geometry().size;
                    let area = (entry.pos.0, entry.pos.1, size.w.max(1), size.h.max(1));
                    self.desk.is_visible(entry)
                        && !self.desk.inactive_tab(entry)
                        && layout::intersects(area, rect)
                        // a tiled window waits here for its right size
                        && entry.shown.is_none_or(|at| at <= now)
                });
            if drawn {
                opening.drawn_on = Some(output.name());
            }
        }
    }

    /// The frame of `output` that was in flight is on the screen since `at`.
    #[inline]
    pub(crate) fn startup_on_screen(&mut self, output: &str, at: Duration) {
        if self.openings.is_empty() {
            return;
        }
        self.openings.retain_mut(|opening| {
            if !opening.surface.is_alive() {
                return false;
            }
            if opening.drawn_on.as_deref() != Some(output) {
                return true;
            }
            opening.startup.shown(at);
            keep(&opening.surface, StartupInfo::First(opening.startup));
            let (app_id, _) = crate::feature::osd::toplevel_names(&opening.surface);
            tracing::info!(
                "{app_id} started: {}",
                crate::primitives::stats::startup_text(&opening.startup)
            );
            false
        });
    }
}
