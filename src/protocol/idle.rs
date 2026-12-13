//! idle-inhibit and ext-idle-notify: jff doesn't blank the screen itself, tools like swayidle ask
//! when the user was last active. `JffState::process_input_event` reports every input event to
//! the notifier. A client (mpv, a browser playing video, a game) uses zwp_idle_inhibit_v1 to ask
//! for the screen to stay awake while one of its surfaces is shown: while there's such a surface
//! on the shown workspace, jff tells the notifier it's inhibited.

use std::collections::HashSet;

use smithay::desktop::{layer_map_for_output, Window, WindowSurfaceType};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::get_parent;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::seat::WaylandFocus;

use crate::desk::WindowMode;
use crate::state::JffState;

impl IdleNotifierHandler for JffState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl IdleInhibitHandler for JffState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.insert(surface);
        self.update_idle_inhibited();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.remove(&surface);
        self.update_idle_inhibited();
    }
}

impl JffState {
    /// Tell idle tools whether a shown surface keeps the screen awake, and `dpms-timeout` which
    /// monitors it keeps lit (the ones the surface is on). Runs when an inhibitor comes or
    /// goes, and once per event-loop iteration (a window may have moved to another workspace
    /// or closed). A focused fullscreen window keeps its monitor lit for `dpms-timeout` too,
    /// without telling idle tools. Cheap while nobody inhibits.
    pub fn update_idle_inhibited(&mut self) {
        let fullscreen_held = self.focused_fullscreen_monitor();
        if self.idle_inhibitors.is_empty()
            && !self.idle_inhibited
            && fullscreen_held.is_none()
            && self.output_power.inhibited_is_empty()
        {
            return;
        }
        self.idle_inhibitors.retain(|surface| surface.is_alive());
        let all_outputs = || self.outputs.iter().map(|output| output.name());
        let mut inhibited = false;
        let mut held: HashSet<String> = HashSet::new();
        for surface in &self.idle_inhibitors {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            let is_root = |window: &Window| window.wl_surface().is_some_and(|s| *s == root);
            // A window on another workspace isn't shown.
            if let Some(entry) = self.desk.top_down().find(|entry| is_root(&entry.window)) {
                inhibited = true;
                match self.window_monitor(&entry.window) {
                    Some(output) => {
                        held.insert(output.name());
                    }
                    None => held.extend(all_outputs()),
                }
            } else if !self.desk.all_top_down().any(|entry| is_root(&entry.window)) {
                // A surface that isn't any window's (a panel or a lock screen) is shown: it keeps
                // the monitor it is on lit, every monitor when that is not known.
                inhibited = true;
                let layer_on = self.outputs.iter().find(|output| {
                    layer_map_for_output(output)
                        .layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                        .is_some()
                });
                match layer_on {
                    Some(output) => {
                        held.insert(output.name());
                    }
                    None => held.extend(all_outputs()),
                }
            }
        }
        // The monitor of the focused fullscreen window stays lit, `inhibited` (what idle tools
        // hear) is left as it is.
        let mut keeps_lit = inhibited;
        if let Some(output) = fullscreen_held {
            keeps_lit = true;
            held.insert(output.name());
        }
        // Without `dpms-timeout-per-output` anything that keeps a monitor lit keeps every one lit.
        if keeps_lit && !self.config.dpms_timeout_per_output() {
            held = all_outputs().collect();
        }
        // A monitor that is let go counts `dpms-timeout` again from this moment.
        self.output_power.set_inhibited(held);
        if inhibited != self.idle_inhibited {
            self.idle_inhibited = inhibited;
            self.idle_notifier_state.set_is_inhibited(inhibited);
            tracing::debug!("idle inhibited: {inhibited}");
        }
    }

    /// The monitor of the window that has the keyboard while it is fullscreen, `None` when
    /// `dpms-timeout` is off, nothing is focused or the window is not fullscreen.
    fn focused_fullscreen_monitor(&self) -> Option<smithay::output::Output> {
        self.config.dpms_timeout()?;
        let window = self.focused_window.as_ref()?;
        if self.desk.mode_of(|w| w == window) != WindowMode::Fullscreen {
            return None;
        }
        self.window_monitor(window)
    }
}
