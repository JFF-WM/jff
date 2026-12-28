//! `open-on MONITOR NAME=VALUE`: the windows of the programs with that in their environment open on
//! that monitor.
//!
//! Children inherit the environment, so one launch with a mark of its own covers a launcher and
//! the game it starts. What another program starts for it is covered by what that one sets, like
//! the `SteamGameId` of a running Steam. The windows of X11 apps belong to the satellite here, the
//! X server is asked who made them.
//!
//! With `seat=NAME` they are also on that seat of a player (`input/player_seat.rs`): a Wayland
//! program by itself, an X11 one when it was started with `run-on-seat auto`.

use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;

use crate::feature::osd::toplevel_names;
use crate::feature::x11_pid;
use crate::state::JffState;

/// Marks at once at most.
const MOST: usize = 32;

/// The marks and their monitors, usually none.
#[derive(Default)]
pub struct OpenOn {
    marks: Vec<Mark>,
    /// The X11 windows looked up already, by their `DISPLAY`, so one that looks the same is not
    /// taken for them.
    x11: Vec<(String, u32)>,
}

struct Mark {
    /// `NAME=VALUE`.
    text: String,
    monitor: String,
    /// The seat these programs have, that of a player.
    seat: Option<String>,
}

impl OpenOn {
    pub fn add(&mut self, monitor: &str, mark: &str, seat: Option<&str>) -> Result<(), String> {
        self.marks.retain(|known| known.text != mark);
        if self.marks.len() >= MOST {
            return Err(format!(
                "{MOST} are in use, end some with open-on MONITOR off"
            ));
        }
        self.marks.push(Mark {
            text: mark.to_owned(),
            monitor: monitor.to_owned(),
            seat: seat.map(str::to_owned),
        });
        Ok(())
    }

    pub fn forget(&mut self, monitor: &str) {
        self.marks.retain(|known| known.monitor != monitor);
        if self.marks.is_empty() {
            self.x11.clear();
        }
    }

    /// The monitor for a process with the environment `environ`, as `/proc` has it.
    pub fn monitor(&self, environ: &[u8]) -> Option<&str> {
        self.mark(environ).map(|mark| mark.monitor.as_str())
    }

    /// The seat for such a process, when its mark came with one.
    pub fn seat(&self, environ: &[u8]) -> Option<&str> {
        self.mark(environ)?.seat.as_deref()
    }

    fn mark(&self, environ: &[u8]) -> Option<&Mark> {
        if self.marks.is_empty() {
            return None;
        }
        let entries: Vec<&[u8]> = environ.split(|byte| *byte == 0).collect();
        self.marks
            .iter()
            .find(|mark| entries.contains(&mark.text.as_bytes()))
    }

    fn monitor_of(&self, pid: u32) -> Option<String> {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        self.monitor(&environ).map(str::to_owned)
    }

    /// The monitor for the window that just opened on `display`, one of `windows` (window and
    /// process).
    fn x11_monitor(&mut self, display: &str, windows: &[(u32, u32)]) -> Option<String> {
        let known = |window: u32| self.x11.iter().any(|(on, w)| on == display && *w == window);
        let mut new = windows.iter().filter(|(window, _)| !known(*window));
        let first = new.clone().next().map(|(window, _)| *window);
        let found = new.find_map(|(window, pid)| Some((*window, self.monitor_of(*pid)?)));
        let looked = found.as_ref().map(|(window, _)| *window).or(first);
        self.x11
            .extend(looked.map(|window| (display.to_owned(), window)));
        found.map(|(_, monitor)| monitor)
    }
}

/// Whether `text` can be a `NAME=VALUE`.
pub fn is_mark(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, value)| {
        !name.is_empty()
            && !value.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// On the surface of a window that was looked up: its monitor, if it has one.
struct Looked(Option<String>);

impl JffState {
    /// The monitor the window of `root` opens on because of an `open-on`. Looked up once.
    pub(crate) fn open_on_output(&mut self, root: &WlSurface) -> Option<Output> {
        if self.open_on.marks.is_empty() {
            return None;
        }
        let known = with_states(root, |states| {
            states.data_map.get::<Looked>().map(|l| l.0.clone())
        });
        let name = known.unwrap_or_else(|| {
            let name = self.open_on_lookup(root);
            with_states(root, |states| {
                states
                    .data_map
                    .insert_if_missing_threadsafe(|| Looked(name.clone()))
            });
            name
        })?;
        self.outputs.iter().find(|o| o.name() == name).cloned()
    }

    fn open_on_lookup(&mut self, root: &WlSurface) -> Option<String> {
        let pid = self.client_pid(&root.client()?)?;
        let mut found = self.open_on.monitor_of(pid);
        if let Some(display) = self.nested_x.display_for(pid) {
            match x11_pid::main_window(display) {
                Ok(window) => found = self.open_on.monitor_of(window.pid).or(found),
                Err(err) => tracing::warn!("open-on: {err}"),
            }
        } else if self.close_watch.is_protected(pid) {
            let (app_id, title) = toplevel_names(root);
            let windows = self.x_display_of(pid).and_then(|display| {
                let windows = x11_pid::windows_named(&display, &app_id, &title)?;
                Ok((display, windows))
            });
            match windows {
                Ok((display, windows)) => {
                    found = self.open_on.x11_monitor(&display, &windows).or(found);
                }
                Err(err) => tracing::warn!("open-on: who made the X11 window is not known: {err}"),
            }
        }
        if let Some(monitor) = &found {
            tracing::info!("open-on: a window of pid {pid} opens on {monitor}");
        }
        found
    }
}
