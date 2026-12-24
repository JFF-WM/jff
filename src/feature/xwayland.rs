//! X11 support, via xwayland-satellite.
//!
//! The satellite is a normal Wayland client that runs Xwayland for us and turns X11 windows
//! into xdg-toplevels. So we don't need any X11 code, just launch it and set `DISPLAY`.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

use crate::config::Config;

const PROGRAM: &str = "xwayland-satellite";

/// The running satellite. With `keep-alive` it can be older than this jff.
pub struct Satellite {
    pub pid: u32,
    process: OwnedFd,
    /// Tells the next jff about it.
    note: Option<PathBuf>,
}

/// First X display number that looks free: no socket, no lock file.
pub fn free_display() -> Option<u32> {
    (1..=32).find(|n| {
        !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
            && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
    })
}

/// X11 for this session: the satellite an earlier jff left with `keep-alive`, else a new one.
/// Exports `DISPLAY` for anything we start later. Has to run after `WAYLAND_DISPLAY` is set, the
/// satellite connects back to us. `None` means no X11.
pub fn start(config: &Config, wayland_display: &str) -> Option<Satellite> {
    let note = crate::ipc::socket_dir(true)
        .ok()?
        .join(format!("jff-x11.{wayland_display}"));
    if let Some((satellite, x_display)) = left_behind(&note) {
        tracing::info!("xwayland-satellite is still there on DISPLAY={x_display}");
        std::env::set_var("DISPLAY", x_display);
        return Some(satellite);
    }
    let _ = std::fs::remove_file(&note);
    let (mut satellite, x_display) = spawn()?;
    if config.keep_alive_for(PROGRAM) {
        match std::fs::write(&note, format!("{} {x_display}", satellite.pid)) {
            Ok(()) => satellite.note = Some(note),
            Err(err) => tracing::warn!("{}: {err}, X11 apps are not kept", note.display()),
        }
    }
    Some(satellite)
}

/// The satellite `note` tells about, when it still runs, and its `DISPLAY`.
fn left_behind(note: &Path) -> Option<(Satellite, String)> {
    let text = std::fs::read_to_string(note).ok()?;
    let (pid, x_display) = text.split_once(' ')?;
    let pid = pid.parse().ok()?;
    let process = open(pid)?;
    // Looked at after `open`, so the pid is still the one that was opened.
    if crate::feature::keep::process_name(pid)? != PROGRAM || has_ended(&process, Duration::ZERO) {
        return None;
    }
    let satellite = Satellite {
        pid,
        process,
        note: Some(note.to_owned()),
    };
    Some((satellite, x_display.to_owned()))
}

fn open(pid: u32) -> Option<OwnedFd> {
    let pid = Pid::from_raw(i32::try_from(pid).ok()?)?;
    pidfd_open(pid, PidfdFlags::empty()).ok()
}

fn has_ended(process: &OwnedFd, timeout: Duration) -> bool {
    let timeout = Timespec::try_from(timeout).ok();
    let mut fds = [PollFd::new(process, PollFlags::IN)];
    matches!(poll(&mut fds, timeout.as_ref()), Ok(1..))
}

fn spawn() -> Option<(Satellite, String)> {
    let Some(n) = free_display() else {
        tracing::warn!("no free X display number; X11 apps disabled");
        return None;
    };
    let x_display = format!(":{n}");

    match Command::new(PROGRAM)
        .arg(&x_display)
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            tracing::info!("xwayland-satellite started on DISPLAY={}", x_display);
            std::env::set_var("DISPLAY", &x_display);
            let pid = child.id();
            let process = open(pid)?;
            let _ = std::thread::Builder::new()
                .name("jff-reap".into())
                .spawn(move || child.wait());
            let satellite = Satellite {
                pid,
                process,
                note: None,
            };
            Some((satellite, x_display))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!("xwayland-satellite not installed; X11 apps disabled");
            None
        }
        Err(err) => {
            tracing::warn!("could not start xwayland-satellite: {err}");
            None
        }
    }
}

/// How long the satellite gets to stop by itself before it is killed.
const STOP_GRACE: Duration = Duration::from_millis(1500);

impl Satellite {
    /// Whether it goes on when this jff dies.
    pub fn is_kept(&self) -> bool {
        self.note.is_some()
    }

    /// Ask it to quit (so it stops its Xwayland and removes the X socket and lock file), and
    /// kill it if it takes too long. Call it while we still serve our display.
    pub fn stop(self) {
        if let Some(note) = &self.note {
            let _ = std::fs::remove_file(note);
        }
        let _ = pidfd_send_signal(&self.process, Signal::TERM);
        if !has_ended(&self.process, STOP_GRACE) {
            let _ = pidfd_send_signal(&self.process, Signal::KILL);
            has_ended(&self.process, STOP_GRACE);
        }
    }
}
