//! `open-on MONITOR NAME=VALUE`: the windows of the programs with that in their environment open on
//! that monitor.
//!
//! Children inherit the environment, so one launch with a mark of its own covers a launcher and
//! the game it starts. What another program starts for it is covered by what that one sets, like
//! the `SteamGameId` of a running Steam. The windows of X11 apps belong to the satellite here, the
//! X server is asked who made them.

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
    marks: Vec<(String, String)>,
    /// The X11 windows looked up already, so one that looks the same is not taken for them.
    x11: Vec<u32>,
}

impl OpenOn {
    pub fn add(&mut self, monitor: &str, mark: &str) -> Result<(), String> {
        self.marks.retain(|(_, known)| known != mark);
        if self.marks.len() >= MOST {
            return Err(format!(
                "{MOST} are in use, end some with open-on MONITOR off"
            ));
        }
        self.marks.push((monitor.to_owned(), mark.to_owned()));
        Ok(())
    }

    pub fn forget(&mut self, monitor: &str) {
        self.marks.retain(|(known, _)| known != monitor);
        if self.marks.is_empty() {
            self.x11.clear();
        }
    }

    /// The monitor for a process with the environment `environ`, as `/proc` has it.
    pub fn monitor(&self, environ: &[u8]) -> Option<&str> {
        let entries: Vec<&[u8]> = environ.split(|byte| *byte == 0).collect();
        self.marks
            .iter()
            .find(|(_, mark)| entries.contains(&mark.as_bytes()))
            .map(|(monitor, _)| monitor.as_str())
    }

    fn monitor_of(&self, pid: u32) -> Option<String> {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        self.monitor(&environ).map(str::to_owned)
    }

    /// The monitor for the X11 window that just opened, one of `windows` (window and process).
    fn x11_monitor(&mut self, windows: &[(u32, u32)]) -> Option<String> {
        let mut new = windows
            .iter()
            .filter(|(window, _)| !self.x11.contains(window));
        let first = new.clone().next().map(|(window, _)| *window);
        let found = new.find_map(|(window, pid)| Some((*window, self.monitor_of(*pid)?)));
        self.x11
            .extend(found.as_ref().map(|(window, _)| *window).or(first));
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
            let windows = std::env::var("DISPLAY")
                .map_err(|_| "DISPLAY is not set".to_string())
                .and_then(|display| x11_pid::windows_named(&display, &app_id, &title));
            match windows {
                Ok(windows) => found = self.open_on.x11_monitor(&windows).or(found),
                Err(err) => tracing::warn!("open-on: who made the X11 window is not known: {err}"),
            }
        }
        if let Some(monitor) = &found {
            tracing::info!("open-on: a window of pid {pid} opens on {monitor}");
        }
        found
    }
}
