//! A rootful Xwayland of its own for one game (`jff msg nested-x`).
//!
//! The last fallback for a game that picks its resolution in-game and ignores both the
//! xdg configure and Xwayland's RandR emulation. The game gets an X server whose root window
//! is exactly the render size, and that is the only mode it can see. The Xwayland shows up in
//! jff as one ordinary xdg-toplevel, fullscreen, which the `ViewScale` machinery
//! (`primitives::view_scale`) then configures at the render size and stretches to the monitor.
//!
//! This is a nested process again, so it is for games that need it. The shared
//! xwayland-satellite (`feature::xwayland`) stays the default for everything else.
//!
//! The Xwayland is told apart from other windows by the pid of its Wayland connection, which
//! jff reads from the socket credentials, not by an app id or title it chooses itself.

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::IsAlive;

use crate::primitives::view_scale::{Aspect, Filter, ViewScale};

/// How long the new X server gets to create its socket before the game is started anyway
/// and the failure is the game's to report.
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Seconds Xwayland waits after its last X client left before it exits. A launcher that
/// starts the real game as a second process disconnects for a moment in between.
const TERMINATE_DELAY: &str = "5";

/// What `nested-x` asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedSpec {
    pub view: ViewScale,
    /// The game and its arguments.
    pub argv: Vec<String>,
    /// The `client` option: jff starts only the Xwayland, and `jff msg nested-x` itself runs
    /// the game (see [`run_as_client`]), so it has the environment of whoever started it (Steam).
    pub client: bool,
    /// The `fps=N` option: the window of the Xwayland gets its frame callbacks held to N a
    /// second (like `window-fps`), which paces a game that vsyncs through it.
    pub fps: Option<u32>,
    /// The `seat=NAME` option: the game has the seat of a player (`input/player_seat.rs`).
    pub seat: Option<String>,
}

/// Parse `WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [seat=NAME] -- PROG ARG...` (the words after
/// `nested-x`). Aspect and filter may come in either order, `fit` and `linear` are the
/// defaults.
pub fn parse(words: &[String]) -> Result<NestedSpec, String> {
    const USAGE: &str = "usage: nested-x WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [seat=NAME] -- PROG [ARG...]";
    let split = words
        .iter()
        .position(|w| w == "--")
        .ok_or_else(|| USAGE.to_string())?;
    let (head, tail) = words.split_at(split);
    let argv: Vec<String> = tail[1..].to_vec();
    let (size, options) = head.split_first().ok_or_else(|| USAGE.to_string())?;
    let render = parse_size(size)?;
    let (mut aspect, mut filter) = (Aspect::Fit, Filter::Linear);
    let mut client = false;
    let mut sharpness = None;
    let mut fps = None;
    let mut seat = None;
    for option in options {
        if let Some(rate) = option.strip_prefix("fps=") {
            fps = Some(
                rate.parse::<u32>()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or_else(|| format!("fps= takes a number from 1 to 1000, {USAGE}"))?,
            );
            continue;
        }
        if let Some(name) = option.strip_prefix("seat=") {
            crate::input::player_seat::check_name(name)?;
            seat = Some(name.to_string());
            continue;
        }
        if let Some(percent) = option.strip_prefix("sharp=") {
            sharpness = Some(
                percent
                    .parse::<u8>()
                    .ok()
                    .filter(|p| *p <= 100)
                    .ok_or_else(|| format!("sharp= takes a number from 0 to 100, {USAGE}"))?,
            );
            continue;
        }
        match option.as_str() {
            "client" => client = true,
            "fit" => aspect = Aspect::Fit,
            "stretch" => aspect = Aspect::Stretch,
            "fill" => aspect = Aspect::Fill,
            "integer" => aspect = Aspect::Integer,
            "linear" => filter = Filter::Linear,
            "nearest" => filter = Filter::Nearest,
            "fsr1" => filter = Filter::Fsr1,
            "cas" => filter = Filter::Cas,
            other => return Err(format!("unknown nested-x option {other:?}, {USAGE}")),
        }
    }
    if argv.is_empty() && !client {
        return Err(format!("nested-x needs a program after `--`, {USAGE}"));
    }
    Ok(NestedSpec {
        view: ViewScale {
            render,
            factor: 0,
            aspect,
            filter,
            sharpness,
        },
        argv,
        client,
        fps,
        seat,
    })
}

/// `1280x720`, both sides from 1 to 16384.
fn parse_size(text: &str) -> Result<(i32, i32), String> {
    let bad = || format!("{text:?} is not a size, write it like 1280x720");
    let (w, h) = text.split_once(['x', 'X']).ok_or_else(bad)?;
    let side = |s: &str| s.parse::<i32>().ok().filter(|n| (1..=16384).contains(n));
    Ok((side(w).ok_or_else(bad)?, side(h).ok_or_else(bad)?))
}

/// The arguments of the Xwayland for `display` (`:7`) with a root window of `render`.
pub fn xwayland_args(display: &str, render: (i32, i32)) -> Vec<String> {
    vec![
        display.to_string(),
        // The root window, and so the one mode the game can see.
        "-geometry".into(),
        format!("{}x{}", render.0, render.1),
        // Asks for xdg fullscreen, which is what `ViewScale` is applied to.
        "-fullscreen".into(),
        "-terminate".into(),
        TERMINATE_DELAY.into(),
        "-nolisten".into(),
        "tcp".into(),
    ]
}

/// The environment of the game: the nested X server, and nothing that would make the game
/// skip it for jff's own Wayland socket.
fn game_command(argv: &[String], display: &str) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    game_env(&mut command, display);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

fn game_env(command: &mut Command, display: &str) {
    command
        .env("DISPLAY", display)
        .env_remove("WAYLAND_DISPLAY")
        .env("SDL_VIDEODRIVER", "x11")
        .env("GDK_BACKEND", "x11")
        .env("QT_QPA_PLATFORM", "xcb")
        .env("PROTON_ENABLE_WAYLAND", "0");
    // The nested X server has no window manager to give the game X input focus, and SDL drops
    // gamepad events while its window has none. Left alone when the user set it.
    if std::env::var_os("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS").is_none() {
        command.env("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
    }
}

/// What `jff msg nested-x` does after jff started the Xwayland (`client` option): wait for its
/// socket, run the game here with the environment of this process (a Steam launch option has
/// Proton's and the overlay's), wait for it and return its exit code. Steam sees the game as
/// running until it ends. When the game can't start the Xwayland is stopped.
pub fn run_as_client(display: &str, xwayland_pid: u32, argv: &[String]) -> i32 {
    use std::os::unix::process::ExitStatusExt;

    let stop_server = || {
        // SAFETY: `kill` with the pid jff gave for the Xwayland it started for us.
        unsafe {
            libc::kill(xwayland_pid as libc::pid_t, libc::SIGTERM);
        }
    };
    let Some(program) = argv.first() else {
        eprintln!("nested-x needs a program after `--`");
        stop_server();
        return 2;
    };
    let socket = format!("/tmp/.X11-unix/X{}", display.trim_start_matches(':'));
    let deadline = Instant::now() + READY_TIMEOUT;
    while !Path::new(&socket).exists() {
        if Instant::now() >= deadline {
            eprintln!("nested-x: the Xwayland on {display} is not ready");
            stop_server();
            return 1;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut command = Command::new(program);
    command.args(&argv[1..]);
    game_env(&mut command, display);
    match command.status() {
        Ok(status) => status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1),
        Err(err) => {
            eprintln!("nested-x: could not start {program}: {err}");
            stop_server();
            127
        }
    }
}

/// A nested Xwayland that was started.
pub struct Launched {
    /// The Xwayland process, which is the Wayland client of the window.
    pub xwayland_pid: u32,
    /// Its X display, `:7`.
    pub display: String,
}

/// Start an Xwayland for `spec` and, once it is ready, the game on it. Returns as soon as
/// the Xwayland has been spawned: waiting for it and running the game happens on a thread, so
/// the compositor is not held up. The caller registers [`Launched::xwayland_pid`] before it
/// returns to the event loop, so the window cannot show up unseen.
pub fn launch(spec: &NestedSpec) -> Result<Launched, String> {
    let n = super::xwayland::free_display()
        .ok_or_else(|| "no free X display number for a nested Xwayland".to_string())?;
    let display = format!(":{n}");

    let mut command = Command::new("Xwayland");
    if let Some(name) = &spec.seat {
        command.env(crate::input::player_seat::SEAT_VAR, name);
    }
    let mut xwayland = command
        .args(xwayland_args(&display, spec.view.render))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "Xwayland is not installed".to_string()
            } else {
                format!("could not start Xwayland: {err}")
            }
        })?;
    let xwayland_pid = xwayland.id();

    let argv = spec.argv.clone();
    let client = spec.client;
    let thread_display = display.clone();
    let worker = std::thread::Builder::new()
        .name("jff-nested-x".into())
        .spawn(move || run(&mut xwayland, &thread_display, &argv, client));
    if let Err(err) = worker {
        // The closure and the child went with the failed spawn: the child is reaped when
        // its handle drops, but it has to be stopped first.
        // SAFETY: `kill` with the pid of a child that nobody has waited for.
        unsafe {
            libc::kill(xwayland_pid as libc::pid_t, libc::SIGTERM);
        }
        return Err(format!("could not start the nested Xwayland thread: {err}"));
    }
    Ok(Launched {
        xwayland_pid,
        display,
    })
}

/// The thread: wait for the X socket, run the game, reap both.
fn run(xwayland: &mut Child, x_display: &str, argv: &[String], client: bool) {
    let socket = format!("/tmp/.X11-unix/X{}", x_display.trim_start_matches(':'));
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut ready = false;
    while Instant::now() < deadline {
        if Path::new(&socket).exists() {
            ready = true;
            break;
        }
        if matches!(xwayland.try_wait(), Ok(Some(_))) {
            tracing::warn!(
                "nested Xwayland on {} exited before it was ready",
                x_display
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !ready {
        tracing::warn!(
            "nested Xwayland on {} not ready after {:?}",
            x_display,
            READY_TIMEOUT
        );
        stop(xwayland);
        return;
    }

    // The game is the client's to run: only reap the Xwayland when it ends.
    if client {
        let _ = xwayland.wait();
        return;
    }
    match crate::app::open_files::spawn(&mut game_command(argv, x_display)) {
        Ok(mut game) => {
            tracing::info!("nested-x: {} runs on {}", argv[0], x_display);
            let _ = game.wait();
        }
        Err(err) => {
            tracing::warn!("nested-x: could not start {}: {err}", argv[0]);
            stop(xwayland);
            return;
        }
    }
    // `-terminate` ends the server a few seconds after the last client, this is the reap.
    let _ = xwayland.wait();
}

fn stop(child: &mut Child) {
    // SAFETY: `kill` with the pid of a child we have not waited for yet.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let _ = child.wait();
}

/// The nested Xwayland servers jff started and the view of each, by the pid of the server.
#[derive(Default)]
pub struct NestedX {
    by_pid: HashMap<u32, (ViewScale, Option<u32>)>,
    /// The X display (`:7`) of each server, to ask who owns the game's window.
    displays: HashMap<u32, String>,
    /// The toplevels of the servers, which hold the pointer while they have the keyboard.
    windows: Vec<WlSurface>,
    /// The toplevel whose hold the user let go of with `toggle-pointer-hold`.
    released: Option<WlSurface>,
}

impl NestedX {
    pub fn register(&mut self, pid: u32, view: ViewScale, fps: Option<u32>, display: &str) {
        // Servers that are gone, so a recycled pid is never taken for one.
        self.by_pid.retain(|pid, _| is_xwayland(*pid));
        self.displays.retain(|pid, _| self.by_pid.contains_key(pid));
        self.by_pid.insert(pid, (view, fps));
        self.displays.insert(pid, display.to_owned());
    }

    /// The X display of the nested server whose Wayland client is `pid`.
    pub fn display_for(&self, pid: u32) -> Option<&str> {
        self.displays
            .get(&pid)
            .map(String::as_str)
            .filter(|_| is_xwayland(pid))
    }

    pub fn is_empty(&self) -> bool {
        self.by_pid.is_empty()
    }

    /// Remember the toplevel of a nested server, so it can hold the pointer.
    pub fn note_window(&mut self, surface: &WlSurface) {
        self.windows.retain(|s| s.alive());
        if !self.windows.contains(surface) {
            self.windows.push(surface.clone());
        }
    }

    /// Whether `surface` is the toplevel of a nested server.
    pub fn is_window(&self, surface: &WlSurface) -> bool {
        self.windows.contains(surface)
    }

    /// Whether `surface` is a nested server's toplevel that holds the pointer.
    pub fn holds(&self, surface: &WlSurface) -> bool {
        self.is_window(surface) && self.released.as_ref() != Some(surface)
    }

    /// Let go of the pointer hold of `surface`, or take it again. True when it holds now.
    pub fn toggle_release(&mut self, surface: &WlSurface) -> bool {
        if self.released.as_ref() == Some(surface) {
            self.released = None;
            true
        } else {
            self.released = Some(surface.clone());
            false
        }
    }

    /// The view for a window whose Wayland client is `pid`: only while that process is still
    /// an Xwayland.
    pub fn view_for(&self, pid: u32) -> Option<ViewScale> {
        self.by_pid
            .get(&pid)
            .map(|(view, _)| *view)
            .filter(|_| is_xwayland(pid))
    }

    /// The frame rate asked for (`fps=N`) for a window whose Wayland client is `pid`, under
    /// the same condition as [`NestedX::view_for`].
    pub fn fps_for(&self, pid: u32) -> Option<u32> {
        self.by_pid
            .get(&pid)
            .and_then(|(_, fps)| *fps)
            .filter(|_| is_xwayland(pid))
    }
}

fn is_xwayland(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .is_ok_and(|comm| comm.trim().starts_with("Xwayland"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parses_defaults_and_options() {
        let spec = parse(&words("1280x720 -- game.sh --fast")).unwrap();
        assert_eq!(spec.view.render, (1280, 720));
        assert_eq!(spec.view.aspect, Aspect::Fit);
        assert_eq!(spec.view.filter, Filter::Linear);
        assert_eq!(spec.argv, words("game.sh --fast"));

        let spec = parse(&words("640x480 nearest integer -- a")).unwrap();
        assert_eq!(spec.view.aspect, Aspect::Integer);
        assert_eq!(spec.view.filter, Filter::Nearest);
    }

    #[test]
    fn rejects_bad_requests() {
        assert!(parse(&words("1280x720 game")).is_err());
        assert!(parse(&words("1280x720 --")).is_err());
        assert!(parse(&words("1280 -- g")).is_err());
        assert!(parse(&words("0x720 -- g")).is_err());
        assert!(parse(&words("1280x720 sharp -- g")).is_err());
    }

    #[test]
    fn xwayland_gets_the_render_size_as_its_root() {
        let args = xwayland_args(":7", (1280, 720));
        assert_eq!(args[0], ":7");
        let at = args.iter().position(|a| a == "-geometry").unwrap();
        assert_eq!(args[at + 1], "1280x720");
        assert!(args.contains(&"-fullscreen".to_string()));
    }
}
