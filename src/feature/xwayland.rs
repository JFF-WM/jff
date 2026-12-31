//! X11 support, via xwayland-satellite.
//!
//! The satellite is a normal Wayland client that runs Xwayland for us and turns X11 windows
//! into xdg-toplevels. So we don't need any X11 code, just launch it and set `DISPLAY`.
//! When it dies it is started again on the same display.
//!
//! The seat of a player (`input/player_seat.rs`) gets a satellite of its own with the first
//! program that wants one: all X11 apps of one share its mouse and keyboard.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::process::{
    pidfd_open, pidfd_send_signal, waitid, Pid, PidfdFlags, Signal, WaitId, WaitIdOptions,
};
use smithay::desktop::Window;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;

use crate::state::{is_window_for, JffState};

const PROGRAM: &str = "xwayland-satellite";

/// The running satellite. With `keep-alive` it can be older than this jff.
pub struct Satellite {
    pid: u32,
    process: OwnedFd,
    /// Its `DISPLAY`.
    x_display: String,
    /// Tells the next jff about it.
    note: Option<PathBuf>,
}

/// X11 of this session.
#[derive(Default)]
pub struct Xwayland {
    satellite: Option<Satellite>,
    /// Those of players, by the name of their seat.
    seats: Vec<(String, Satellite)>,
    /// The `WAYLAND_DISPLAY` it belongs to.
    wayland_display: String,
    /// When it was started again after it died.
    again: Vec<Instant>,
    /// The X11 window that had the keyboard last.
    used: Option<Used>,
}

struct Used {
    /// Its satellite.
    pid: u32,
    /// `None` once it closed.
    window: Option<Window>,
    /// The monitor it was on when it closed.
    monitor: String,
}

/// It is not started again when it died this often within `WINDOW`.
const MOST_DEATHS: usize = 3;
const WINDOW: Duration = Duration::from_secs(60);
/// How often to look whether its Xwayland let go of the display, and for how long.
const LET_GO: Duration = Duration::from_millis(250);
const LET_GO_TRIES: u32 = 12;

/// First X display number that looks free: no socket, no lock file.
pub fn free_display() -> Option<u32> {
    (1..=32).find(|n| {
        !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
            && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
    })
}

impl JffState {
    /// The satellite `surface` comes from, `None` when it is not an X11 window.
    fn satellite_of(&self, surface: &WlSurface) -> Option<u32> {
        let pid = self.client_pid(&surface.client()?)?;
        self.close_watch.is_protected(pid).then_some(pid)
    }

    /// The keyboard went to `surface`.
    pub(crate) fn note_x11_focus(&mut self, surface: &WlSurface) {
        let Some(pid) = self.satellite_of(surface) else {
            return;
        };
        let window = self.desk.find_by(|w| is_window_for(w, surface));
        if let Some(window) = window.map(|entry| entry.window.clone()) {
            self.xwayland.used = Some(Used {
                pid,
                window: Some(window),
                monitor: String::new(),
            });
        }
    }

    /// The window of `surface` closes, it is still on the desk.
    pub(crate) fn note_x11_closed(&mut self, surface: &WlSurface) {
        let Some(used) = &self.xwayland.used else {
            return;
        };
        let Some(window) = used.window.as_ref().filter(|w| is_window_for(w, surface)) else {
            return;
        };
        let monitor = self.monitor_showing(window);
        if let Some(used) = &mut self.xwayland.used {
            used.window = None;
            used.monitor = monitor.unwrap_or_default();
        }
    }

    /// The monitor a new X11 window of `surface` has to open on, as an index into `outputs`.
    ///
    /// The satellite makes the monitor of the X11 window used last the primary one. A game lays
    /// itself out for that before we hear of its window, and Wine keeps the pointer in that place
    /// also when the window opens elsewhere: no click would reach the game.
    pub(crate) fn x11_placement(&self, surface: &WlSurface) -> Option<usize> {
        let used = self.xwayland.used.as_ref()?;
        if self.satellite_of(surface)? != used.pid {
            return None;
        }
        let monitor = match &used.window {
            Some(window) => self.monitor_showing(window)?,
            None => used.monitor.clone(),
        };
        self.outputs
            .iter()
            .position(|o| o.name() == monitor && !self.transient_outputs.contains(o))
    }

    fn monitor_showing(&self, window: &Window) -> Option<String> {
        let entry = self.desk.find_by(|w| w == window)?;
        let size = entry.window.geometry().size;
        let rect = self.rect_for_window(entry.pos, (size.w, size.h));
        let at = self.output_rects().iter().position(|r| *r == rect)?;
        Some(self.outputs.get(at)?.name())
    }

    /// X11 for this session: the satellite an earlier jff left with `keep-alive`, else a new one.
    /// Exports `DISPLAY` for anything we start later. Has to run after `WAYLAND_DISPLAY` is set,
    /// the satellite connects back to us.
    pub fn start_xwayland(&mut self, wayland_display: &str) {
        self.xwayland.wayland_display = wayland_display.to_owned();
        let Some(note) = note_path(wayland_display) else {
            return;
        };
        if let Some(satellite) = left_behind(&note) {
            tracing::info!(
                "xwayland-satellite is still there on DISPLAY={}",
                satellite.x_display
            );
            self.use_satellite(satellite);
            return;
        }
        let _ = std::fs::remove_file(&note);
        self.spawn_satellite(None);
    }

    /// `x_display`: the one to use, else a free one.
    fn spawn_satellite(&mut self, x_display: Option<String>) -> bool {
        crate::zone!("spawn_satellite");
        let Some(x_display) = x_display.or_else(|| free_display().map(|n| format!(":{n}"))) else {
            tracing::warn!("no free X display number; X11 apps disabled");
            return false;
        };
        let Some(mut satellite) = spawn(x_display, None) else {
            return false;
        };
        if self.config.keep_alive_for(PROGRAM) {
            if let Some(note) = note_path(&self.xwayland.wayland_display) {
                let text = format!("{} {}", satellite.pid, satellite.x_display);
                match std::fs::write(&note, text) {
                    Ok(()) => satellite.note = Some(note),
                    Err(err) => {
                        tracing::warn!("{}: {err}, X11 apps are not kept", note.display());
                    }
                }
            }
        }
        self.use_satellite(satellite);
        true
    }

    fn use_satellite(&mut self, satellite: Satellite) {
        std::env::set_var("DISPLAY", &satellite.x_display);
        // Its one client owns every X11 window: `close-kill` must never kill it.
        self.close_watch.protect(satellite.pid);
        self.app_restore.x11_kept = satellite.note.is_some();
        // A pidfd is readable once the process ended.
        let watched = satellite.process.try_clone().map(|process| {
            self.loop_handle.insert_source(
                Generic::new(process, Interest::READ, Mode::Level),
                |_, _, state| {
                    state.satellite_ended();
                    Ok(PostAction::Remove)
                },
            )
        });
        if !matches!(watched, Ok(Ok(_))) {
            tracing::warn!("xwayland-satellite is not watched, it won't be started again");
        }
        self.xwayland.satellite = Some(satellite);
    }

    /// The `DISPLAY` for X11 programs on the seat `name`, `None` when there is no X11.
    pub(crate) fn seat_x_display(&mut self, name: &str) -> Option<String> {
        if let Some((_, satellite)) = self.xwayland.seats.iter().find(|(seat, _)| seat == name) {
            return Some(satellite.x_display.clone());
        }
        let satellite = spawn(format!(":{}", free_display()?), Some(name))?;
        let (pid, x_display) = (satellite.pid, satellite.x_display.clone());
        self.close_watch.protect(pid);
        let watched = satellite.process.try_clone().map(|process| {
            self.loop_handle.insert_source(
                Generic::new(process, Interest::READ, Mode::Level),
                move |_, _, state| {
                    state.seat_satellite_ended(pid);
                    Ok(PostAction::Remove)
                },
            )
        });
        if !matches!(watched, Ok(Ok(_))) {
            tracing::warn!("the xwayland-satellite of {name} is not watched");
        }
        self.xwayland.seats.push((name.to_owned(), satellite));
        Some(x_display)
    }

    /// The next program on that seat gets a new one.
    fn seat_satellite_ended(&mut self, pid: u32) {
        self.close_watch.unprotect(pid);
        let seats = &mut self.xwayland.seats;
        if let Some(i) = seats.iter().position(|(_, satellite)| satellite.pid == pid) {
            let (name, satellite) = seats.remove(i);
            let how = how_it_ended(&satellite.process);
            tracing::error!("the xwayland-satellite of {name} {how}, its X11 apps closed with it");
        }
    }

    /// The `DISPLAY` of the satellite `pid`.
    pub(crate) fn x_display_of(&self, pid: u32) -> Result<String, String> {
        let seat = self.xwayland.seats.iter().find(|(_, s)| s.pid == pid);
        match seat {
            Some((_, satellite)) => Ok(satellite.x_display.clone()),
            None => std::env::var("DISPLAY").map_err(|_| "DISPLAY is not set".to_string()),
        }
    }

    /// It died, and every X11 app with it: say why, and make room for new ones.
    fn satellite_ended(&mut self) {
        crate::zone!("satellite_ended");
        let Some(satellite) = self.xwayland.satellite.take() else {
            return;
        };
        self.close_watch.unprotect(satellite.pid);
        self.app_restore.x11_kept = false;
        if let Some(note) = &satellite.note {
            let _ = std::fs::remove_file(note);
        }
        let how = how_it_ended(&satellite.process);
        tracing::error!("xwayland-satellite {how}, every X11 app closed with it");
        for line in last_words() {
            tracing::error!("xwayland-satellite: {line}");
        }

        let now = Instant::now();
        if !may_start_again(&mut self.xwayland.again, now) {
            tracing::error!("xwayland-satellite keeps dying, X11 apps disabled");
            self.show_error(
                "X11 apps are off",
                &format!("xwayland-satellite {how} too often, see the log"),
            );
            return;
        }
        self.show_error(
            "X11 apps closed",
            &format!("xwayland-satellite {how}, starting it again"),
        );
        let x_display = satellite.x_display;
        let mut tries = 0;
        let timer =
            self.loop_handle
                .insert_source(Timer::from_duration(LET_GO), move |_, _, state| {
                    tries += 1;
                    // The apps that run know only this display. A lock without its server is
                    // no problem, Xwayland takes it over.
                    if !is_locked(&x_display) {
                        state.spawn_satellite(Some(x_display.clone()));
                    } else if tries < LET_GO_TRIES {
                        return TimeoutAction::ToDuration(LET_GO);
                    } else {
                        tracing::warn!("DISPLAY={x_display} is still taken, using another");
                        state.spawn_satellite(None);
                    }
                    TimeoutAction::Drop
                });
        if let Err(err) = timer {
            tracing::warn!("xwayland-satellite is not started again: {}", err.error);
        }
    }
}

/// Counts this start in `again`, unless there were too many.
fn may_start_again(again: &mut Vec<Instant>, now: Instant) -> bool {
    again.retain(|then| now.duration_since(*then) < WINDOW);
    let may = again.len() < MOST_DEATHS;
    if may {
        again.push(now);
    }
    may
}

fn note_path(wayland_display: &str) -> Option<PathBuf> {
    let dir = crate::ipc::socket_dir(true).ok()?;
    Some(dir.join(format!("jff-x11.{wayland_display}")))
}

/// Whether a running process holds the lock file of `x_display`.
fn is_locked(x_display: &str) -> bool {
    let number = x_display.trim_start_matches(':');
    std::fs::read_to_string(format!("/tmp/.X{number}-lock"))
        .ok()
        .and_then(|text| open(text.trim().parse().ok()?))
        .is_some_and(|process| !has_ended(&process, Duration::ZERO))
}

/// What the satellite and its Xwayland print. A file and not a pipe: a kept one goes on
/// printing while no jff is there to read.
fn output_path(seat: Option<&str>) -> Option<PathBuf> {
    let name = seat.map_or("xwayland.log".to_owned(), |seat| {
        format!("xwayland-{seat}.log")
    });
    crate::desk::session_store::state_file(&name)
}

/// An empty one for each satellite.
fn output_file(seat: Option<&str>) -> Option<File> {
    let path = output_path(seat)?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    let _ = std::fs::remove_file(&path);
    File::options()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .ok()
}

/// What Xwayland says about every keymap, it means nothing.
const NOISE: [&str; 5] = [
    "The XKEYBOARD keymap compiler (xkbcomp) reports:",
    "Unsupported maximum keycode",
    "X11 cannot support keycodes above",
    "Could not resolve keysym",
    "Errors from xkbcomp are not fatal",
];

/// The end of what it printed.
fn last_words() -> Vec<String> {
    const BYTES: u64 = 8 * 1024;
    const LINES: usize = 20;
    let read = || {
        let mut file = File::open(output_path(None)?).ok()?;
        let size = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(BYTES)))
            .ok()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    let bytes = read().unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let says_something =
        |line: &&str| !line.trim().is_empty() && !NOISE.iter().any(|noise| line.contains(noise));
    let lines: Vec<&str> = text.lines().filter(says_something).collect();
    let from = lines.len().saturating_sub(LINES);
    lines[from..]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
}

/// "crashed (signal 11)". Only its parent gets to know, a kept one may have had an earlier jff.
fn how_it_ended(process: &OwnedFd) -> String {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
    let status = waitid(WaitId::PidFd(process.as_fd()), options);
    let Ok(Some(status)) = status else {
        return "stopped".to_owned();
    };
    match (status.terminating_signal(), status.exit_status()) {
        (Some(signal), _) => format!("was killed by signal {signal}"),
        // What a Rust program that panics ends with.
        (_, Some(101)) => "crashed (exit code 101)".to_owned(),
        (_, Some(code)) => format!("stopped (exit code {code})"),
        _ => "stopped".to_owned(),
    }
}

/// The satellite `note` tells about, when it still runs.
fn left_behind(note: &Path) -> Option<Satellite> {
    let text = std::fs::read_to_string(note).ok()?;
    let (pid, x_display) = text.split_once(' ')?;
    let pid = pid.parse().ok()?;
    let process = open(pid)?;
    // Looked at after `open`, so the pid is still the one that was opened.
    if crate::feature::keep::process_name(pid)? != PROGRAM || has_ended(&process, Duration::ZERO) {
        return None;
    }
    Some(Satellite {
        pid,
        process,
        x_display: x_display.to_owned(),
        note: Some(note.to_owned()),
    })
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

/// `seat`: the player it is for, `None` for the PC.
fn spawn(x_display: String, seat: Option<&str>) -> Option<Satellite> {
    let mut command = Command::new(PROGRAM);
    command.arg(&x_display).stdin(Stdio::null());
    if let Some(name) = seat {
        command.env(crate::input::player_seat::SEAT_VAR, name);
    }
    if let Some((out, err)) = output_file(seat).and_then(|out| Some((out.try_clone().ok()?, out))) {
        command.stdout(out).stderr(err);
    }
    if std::env::var_os("RUST_BACKTRACE").is_none() {
        command.env("RUST_BACKTRACE", "1");
    }
    match command.spawn() {
        // `how_it_ended` reaps it.
        Ok(child) => {
            tracing::info!("xwayland-satellite started on DISPLAY={x_display}");
            let pid = child.id();
            Some(Satellite {
                pid,
                process: open(pid)?,
                x_display,
                note: None,
            })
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

impl Xwayland {
    /// Ask it to quit (so it stops its Xwayland and removes the X socket and lock file), and
    /// kill it if it takes too long. Call it while we still serve our display.
    pub fn stop(&mut self) {
        let seats = std::mem::take(&mut self.seats);
        let all = self.satellite.take().into_iter();
        for satellite in all.chain(seats.into_iter().map(|(_, satellite)| satellite)) {
            satellite.stop();
        }
    }
}

impl Satellite {
    fn stop(self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_not_started_forever() {
        let mut again = Vec::new();
        let start = Instant::now();
        for i in 0..MOST_DEATHS {
            assert!(may_start_again(
                &mut again,
                start + Duration::from_secs(i as u64)
            ));
        }
        assert!(!may_start_again(&mut again, start + WINDOW / 2));
        assert!(may_start_again(&mut again, start + WINDOW * 2));
    }

    #[test]
    fn the_log_says_how_it_ended() {
        let ended = |script: &str| {
            let child = Command::new("sh").args(["-c", script]).spawn().unwrap();
            let process = open(child.id()).unwrap();
            assert!(has_ended(&process, Duration::from_secs(5)));
            how_it_ended(&process)
        };
        assert_eq!(ended("exit 101"), "crashed (exit code 101)");
        assert_eq!(ended("exit 0"), "stopped (exit code 0)");
        assert_eq!(ended("kill -KILL $$"), "was killed by signal 9");
    }
}
