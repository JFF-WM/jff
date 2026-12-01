//! `ext-foreign-toplevel-list-v1`: the standard, read-only list of open windows (title, app id,
//! stable identifier) that taskbars, docks, and screen-capture pickers use. It can't control
//! windows, that's `wlr-foreign-toplevel-management`.
//!
//! Smithay does the protocol, this file says which windows are on the list. Like `jff msg
//! watch`, changes come from comparing, not from calling a function from every place that
//! changes a window: once per event-loop iteration, `JffState::publish_ext_foreign_toplevels`
//! goes over the windows (the ones `jff msg windows` shows), compares them with what clients
//! were told, and sends the difference. It does not build that list: this runs on every wake
//! whether or not a client is listening, and the list describes much more than a title and an
//! app id. The strings are read in place and only copied when they changed.
//!
//! A window is on the list from the moment it has a size (same rule as `jff msg windows`) until
//! it's closed, on every workspace. The identifier is `jff-<window id>`: never changes while the
//! window lives, never reused. Only title and app id are sent, the protocol has nothing else.

use smithay::desktop::Window;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::compositor::with_states;
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::ipc::WindowId;
use crate::state::{is_sandboxed, JffState};

/// Everything the protocol needs to keep between requests.
pub struct ExtForeignToplevel {
    list: ForeignToplevelListState,
    /// The windows on the list, by window id.
    pub(crate) toplevels: Vec<(u64, ForeignToplevelHandle)>,
}

impl ExtForeignToplevel {
    /// Create the protocol global. Hidden from sandboxed clients: it lists every window's title
    /// and app id, and a window capture source is made from one of its handles.
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            list: ForeignToplevelListState::new_with_filter::<JffState>(display, |client| {
                !is_sandboxed(client)
            }),
            toplevels: Vec::new(),
        }
    }
}

impl ForeignToplevelListHandler for JffState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.ext_foreign_toplevel.list
    }
}

/// Run `f` with the title and app id of `window`, both empty when it has none (or is not a
/// toplevel). The strings are lent for the call, nothing is copied.
fn with_title_and_app_id<R>(window: &Window, f: impl FnOnce(&str, &str) -> R) -> R {
    let Some(toplevel) = window.toplevel() else {
        return f("", "");
    };
    with_states(toplevel.wl_surface(), |states| match states
        .data_map
        .get::<XdgToplevelSurfaceData>()
    {
        Some(data) => {
            let data = data.lock().unwrap_or_else(|e| e.into_inner());
            f(
                data.title.as_deref().unwrap_or_default(),
                data.app_id.as_deref().unwrap_or_default(),
            )
        }
        None => f("", ""),
    })
}

impl JffState {
    /// Tell every client that bound the protocol what changed since the last call. Runs once per
    /// event-loop iteration.
    pub fn publish_ext_foreign_toplevels(&mut self) {
        let ft = &mut self.ext_foreign_toplevel;
        // The windows of `jff msg windows`: those with a size, on every workspace, topmost
        // first, by window id (0 for a window without one, as `window_list` has it).
        let live: Vec<(u64, &Window)> = self
            .desk
            .all_top_down()
            .filter(|entry| {
                let size = entry.window.geometry().size;
                size.w > 0 && size.h > 0
            })
            .map(|entry| {
                let id = entry
                    .window
                    .user_data()
                    .get::<WindowId>()
                    .map_or(0, |id| id.0);
                (id, &entry.window)
            })
            .collect();

        // Windows that went away: `closed` goes to clients, then the handle is dropped.
        ft.toplevels.retain(|(id, handle)| {
            let alive = live.iter().any(|(live_id, _)| live_id == id);
            if !alive {
                ft.list.remove_toplevel(handle);
            }
            alive
        });

        for (id, window) in &live {
            match ft.toplevels.iter().find(|(known, _)| known == id) {
                // Not new: send what changed.
                Some((_, handle)) => with_title_and_app_id(window, |title, app_id| {
                    let mut changed = false;
                    if handle.title() != title {
                        handle.send_title(title);
                        changed = true;
                    }
                    if handle.app_id() != app_id {
                        handle.send_app_id(app_id);
                        changed = true;
                    }
                    if changed {
                        handle.send_done();
                    }
                }),
                // New.
                None => {
                    let handle = with_title_and_app_id(window, |title, app_id| {
                        ft.list.new_toplevel_with_identifier::<JffState>(
                            title,
                            app_id,
                            format!("jff-{id}"),
                        )
                    });
                    ft.toplevels.push((*id, handle));
                }
            }
        }
    }
}
