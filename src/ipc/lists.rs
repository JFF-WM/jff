//! What the windows, monitors and the rest look like now, for the replies and the events.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use smithay::desktop::{layer_map_for_output, PopupManager, Window};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use super::events::{
    self, ContainerInfo, ContainerRef, DbusAnnotationInfo, KeyboardInfo, LayerInfo, OutputColor,
    OutputInfo, PopupInfo, Snapshot, WindowInfo,
};
use crate::app::Backend;
use crate::feature::outputs::output_rect;
use crate::protocol::layer_shell::is_mapped;
use crate::state::JffState;

/// The number clients use to name a window. Attached to the window when it appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowId(pub u64);

/// Whether a window asked for attention (an activation token without input, see
/// `XdgActivationHandler`) and hasn't had the keyboard since. Attached to the window. Zero is
/// "not urgent", anything else is the place of its last request in line, a higher number is
/// a later one (`focus-urgent` takes the highest first).
#[derive(Debug, Default)]
pub(super) struct Urgent(AtomicU64);

/// Whether `window` asked for attention and hasn't had the keyboard since.
pub fn window_is_urgent(window: &Window) -> bool {
    window
        .user_data()
        .get::<Urgent>()
        .is_some_and(|u| u.0.load(std::sync::atomic::Ordering::Relaxed) != 0)
}

/// The next place in line for an urgent window.
static NEXT_URGENT: AtomicU64 = AtomicU64::new(1);

/// Same for popups and layer surfaces, given the first time one is listed.
struct SurfaceId(u64);

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn surface_id(surface: &WlSurface) -> u64 {
    with_states(surface, |states| {
        states.data_map.insert_if_missing_threadsafe(|| {
            SurfaceId(NEXT_SURFACE_ID.fetch_add(1, Ordering::Relaxed))
        });
        states.data_map.get::<SurfaceId>().map_or(0, |id| id.0)
    })
}

/// The process id of a window's client, kept on the window once the socket has told it.
struct KnownPid(u32);

impl JffState {
    /// Give a new window its id.
    pub fn assign_window_id(&mut self, window: &Window) {
        let id = self.next_window_id;
        self.next_window_id += 1;
        window.user_data().insert_if_missing(|| WindowId(id));
    }

    /// Every visible window, top-to-bottom stacking order. `windows`, `status` and the `watch`
    /// snapshot all come from here, so they can't disagree.
    pub(crate) fn window_list(&self) -> Vec<WindowInfo> {
        // Not shared (nothing else holds the list): it is handed over as it is, not copied.
        let list = self.window_list_shared();
        Arc::try_unwrap(list).unwrap_or_else(|shared| (*shared).clone())
    }

    /// [`JffState::window_list`] without a copy: while the list is shared, every caller gets
    /// the same one. For callers that only read it.
    pub(crate) fn window_list_shared(&self) -> Arc<Vec<WindowInfo>> {
        {
            let memo = self
                .window_list_memo
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let (true, Some(list)) = &*memo {
                return Arc::clone(list);
            }
        }
        let list = Arc::new(self.build_window_list());
        let mut memo = self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if memo.0 {
            memo.1 = Some(Arc::clone(&list));
        }
        list
    }

    /// From now until [`Self::stop_sharing_window_list`], `window_list` is built once and
    /// handed out again: the publishers of one event-loop iteration all want the same list, and
    /// nothing they do changes a window.
    pub fn share_window_list(&self) {
        crate::zone!("share_window_list");
        *self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (true, None);
    }

    /// Back to building `window_list` on every call.
    pub fn stop_sharing_window_list(&self) {
        *self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (false, None);
    }

    fn build_window_list(&self) -> Vec<WindowInfo> {
        let focused = self.focused_window();
        self.desk
            .all_top_down()
            .filter(|entry| {
                let size = entry.window.geometry().size;
                size.w > 0 && size.h > 0
            })
            .map(|entry| self.window_info(&entry.window, Some(entry), focused.as_ref()))
            .collect()
    }

    /// The tiling containers on the shown workspace, oldest first, as `containers` lists them.
    pub(super) fn container_list(&self) -> Vec<ContainerInfo> {
        let window_id = |window: &Window| window.user_data().get::<WindowId>().map(|id| id.0);
        self.desk
            .containers_on(self.current_workspace())
            .into_iter()
            .map(|container| {
                let of = |id| {
                    self.desk
                        .find_by_id(id)
                        .and_then(|entry| window_id(&entry.window))
                };
                ContainerInfo {
                    id: container.id().get(),
                    name: container.name().map(str::to_owned),
                    workspace: container.workspace() + 1,
                    output: Some(container.output().to_owned()).filter(|name| !name.is_empty()),
                    area: container.area(),
                    windows: self
                        .desk
                        .members(container.id())
                        .into_iter()
                        .filter_map(|entry| window_id(&entry.window))
                        .collect(),
                    focused: of(container.focused()),
                    maximized: container.maximized().and_then(of),
                }
            })
            .collect()
    }

    /// The container the window of `entry` is a member of, as a window says it.
    fn container_ref(&self, entry: &crate::desk::Entry<Window>) -> Option<ContainerRef> {
        let container = self.desk.container(entry.container?)?;
        Some(ContainerRef {
            id: container.id().get(),
            name: container.name().map(str::to_owned),
        })
    }

    /// Every visible window, as JSON objects, top-to-bottom stacking order.
    pub(super) fn windows_json(&self) -> Vec<String> {
        self.window_list().iter().map(WindowInfo::to_json).collect()
    }

    pub(super) fn workspace_reply(&self) -> String {
        format!(
            "{{\"ok\":true,\"workspace\":{},\"count\":{}}}\n",
            self.current_workspace() + 1,
            self.workspace_count()
        )
    }

    /// The window that has the keyboard, if the keyboard is on a window (it can also be on a
    /// panel or launcher).
    pub fn focused_window(&self) -> Option<Window> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.desk
            .find_by(|w| w.toplevel().is_some_and(|t| *t.wl_surface() == focus))
            .map(|entry| entry.window.clone())
    }

    /// A window as a JSON object.
    pub(super) fn window_json(&self, window: &Window) -> String {
        self.window_data(window, self.focused_window().as_ref())
            .to_json()
    }

    /// What's known about a window. `focused` is the window that has the keyboard (asked once by
    /// callers that describe many windows).
    fn window_data(&self, window: &Window, focused: Option<&Window>) -> WindowInfo {
        let entry = self.desk.find_by(|w| w == window);
        self.window_info(window, entry, focused)
    }

    /// [`JffState::window_data`] for a window whose desk entry is in hand (`None`: the window
    /// is not on the desk). Everything the desk knows is read from the entry itself: asking
    /// `Desk` by predicate searches the whole stack once per question, and this runs for every
    /// window on every event-loop iteration (`window_list`).
    fn window_info(
        &self,
        window: &Window,
        entry: Option<&crate::desk::Entry<Window>>,
        focused: Option<&Window>,
    ) -> WindowInfo {
        let id = window.user_data().get::<WindowId>().map_or(0, |id| id.0);
        let pos = entry.map(|e| e.pos).unwrap_or_default();
        let size = window.geometry().size;
        let maximized = entry.is_some_and(|e| self.desk.entry_is_maximized(e));
        let minimized = entry.is_some_and(|e| e.hidden.is_some() && !e.scratch);
        let focused = focused.is_some_and(|w| w == window);
        let workspace = entry.map_or(0, |e| e.workspace) + 1;

        let (mut app_id, mut title, mut fullscreen, mut tag, mut icon) =
            (None, None, false, None, None);
        if let Some(toplevel) = window.toplevel() {
            tag = crate::protocol::toplevel_tag::tag_of(toplevel.wl_surface());
            icon = crate::protocol::toplevel_icon::ipc_icon(toplevel.wl_surface());
            (app_id, title) = with_states(toplevel.wl_surface(), |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .map(|data| {
                        let data = data.lock().unwrap_or_else(|e| e.into_inner());
                        (data.app_id.clone(), data.title.clone())
                    })
                    .unwrap_or_default()
            });
            fullscreen = toplevel
                .with_pending_state(|state| state.states.contains(xdg_toplevel::State::Fullscreen));
        }

        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let output = self
            .outputs
            .iter()
            .find(|o| output_rect(o) == monitor)
            .map(|o| o.name());

        WindowInfo {
            id,
            app_id,
            title,
            x: pos.0,
            y: pos.1,
            width: size.w,
            height: size.h,
            maximized,
            minimized,
            fullscreen,
            focused,
            urgent: self.is_urgent(window),
            always_on_top: entry.is_some_and(|e| self.desk.entry_is_above(e)),
            sticky: entry.is_some_and(|e| e.sticky),
            scratchpad: entry.is_some_and(|e| e.scratch),
            hidden: entry.is_some_and(|e| e.hidden.is_some()),
            frozen: self.is_window_frozen(window),
            output,
            workspace,
            pid: self.window_pid(window),
            container: entry.and_then(|e| self.container_ref(e)),
            tag,
            icon,
            pointer_locked: (focused && self.window_locks_pointer(window))
                || window
                    .toplevel()
                    .is_some_and(|toplevel| self.player_locks_pointer(toplevel.wl_surface())),
            seat: window
                .toplevel()
                .and_then(|toplevel| self.seat_of_surface(toplevel.wl_surface())),
        }
    }

    /// Whether `window` asked for attention and hasn't been focused since.
    pub fn is_urgent(&self, window: &Window) -> bool {
        window_is_urgent(window)
    }

    /// [`JffState::set_urgent`] on for `window`, and an open overview draws again to show the
    /// badge. Returns whether it changed.
    pub fn mark_urgent(&mut self, window: &Window) -> bool {
        let changed = self.set_urgent(window, true);
        // The overview draws a badge, a tab strip a dot.
        if changed && (self.overview_active() || self.desk.container_of(|w| w == window).is_some())
        {
            self.queue_redraw_all();
        }
        changed
    }

    /// The urgent window that asked last, on any workspace, hidden ones included.
    pub fn newest_urgent(&self) -> Option<Window> {
        use std::sync::atomic::Ordering::Relaxed;
        self.desk
            .all_top_down()
            .filter_map(|entry| {
                let since = entry.window.user_data().get::<Urgent>()?.0.load(Relaxed);
                (since != 0).then_some((since, &entry.window))
            })
            .max_by_key(|(since, _)| *since)
            .map(|(_, window)| window.clone())
    }

    /// Mark `window` as wanting attention (`true`) or clear it. Returns whether it changed. A
    /// window that asks again moves to the front of the line for `focus-urgent`.
    pub fn set_urgent(&self, window: &Window, on: bool) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if !on && window.user_data().get::<Urgent>().is_none() {
            return false;
        }
        window.user_data().insert_if_missing(Urgent::default);
        let flag = window.user_data().get::<Urgent>();
        flag.is_some_and(|u| {
            let next = if on {
                NEXT_URGENT.fetch_add(1, Relaxed)
            } else {
                0
            };
            (u.0.swap(next, Relaxed) != 0) != on
        })
    }

    /// Process id of the client that owns `window`, if the socket can tell.
    pub(crate) fn window_pid(&self, window: &Window) -> Option<u32> {
        // The pid of a client does not change, and asking the socket is a system call.
        if let Some(known) = window.user_data().get::<KnownPid>() {
            return Some(known.0);
        }
        let surface = window.toplevel()?.wl_surface();
        let client = surface.client()?;
        let pid = self.client_pid(&client)?;
        window.user_data().insert_if_missing(|| KnownPid(pid));
        Some(pid)
    }

    /// Every monitor, as `watch` and `outputs` describe them.
    pub(super) fn output_list(&self) -> Vec<OutputInfo> {
        self.outputs
            .iter()
            .map(|output| {
                let (x, y, width, height) = output_rect(output);
                OutputInfo {
                    name: output.name(),
                    x,
                    y,
                    width,
                    height,
                    workspace: self.desk.current_on(&output.name()) + 1,
                    scanout: match &self.backend {
                        Backend::Tty(tty) => tty.scanning_out(output),
                        _ => false,
                    },
                    adaptive_sync: match &self.backend {
                        Backend::Tty(tty) => tty.adaptive_sync(output),
                        _ => false,
                    },
                    powered: self.output_powered(output),
                    idle_held: self.output_power.is_held(&output.name()),
                    color: self.output_color(&output.name()),
                    hdr: match (self.transient_outputs.hdr_peak(output), &self.backend) {
                        (Some(peak), _) => events::OutputHdr::virtual_monitor(peak),
                        (None, Backend::Tty(tty)) => tty.output_hdr(output, &self.config),
                        (None, Backend::Winit(_)) => self.winit_output_hdr(output),
                    },
                }
            })
            .collect()
    }

    /// The colors of the monitor `name`: its ICC profile (the config's) and what jff took from
    /// it. Without a profile, or with one that can't be read, that is sRGB.
    fn output_color(&self, name: &str) -> OutputColor {
        let profile = self
            .config
            .output(name)
            .and_then(|config| config.icc_profile.as_deref());
        let readable = profile.is_some() && self.color_management.monitor_has_profile(name);
        OutputColor::new(
            profile.map(|path| path.to_string_lossy().into_owned()),
            &self.color_management.monitor_description(name),
            readable,
        )
    }

    /// Everything `watch` reports, right now. The focus is the keyboard's (`focused_window()`),
    /// not the `focused_window` field, which only says what the user picked last.
    pub fn take_snapshot(&mut self) -> Snapshot {
        let keyboard = self.keyboard_info();
        let windows = self.window_list();
        // A window that has the keyboard but isn't in `windows` yet (no size) isn't announced
        // either, so a `focus` event never names a window the client hasn't been told about.
        let focused = windows.iter().find(|v| v.focused).map(|v| v.id);
        let outputs = self.output_list();
        Snapshot {
            windows,
            workspace: self.current_workspace() + 1,
            count: self.workspace_count(),
            focused,
            outputs,
            overview: self.overview_active(),
            overview_output: self.overview_output_name(),
            screenshot: self.screenshot.is_some(),
            locked: self.session_locked(),
            popups: self.popup_list(),
            layers: self.layer_list(),
            dbus_annotations: self.dbus_annotation_list(),
            keyboard,
            dragging: self
                .dragging_window
                .or_else(|| self.overview_dragged_view()),
        }
    }

    /// The layouts of the seat's keymap and the one in use. `code` and `variant` come from the
    /// config, so they're left out while a client's keymap is on the seat.
    pub(crate) fn keyboard_info(&mut self) -> KeyboardInfo {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return KeyboardInfo::default();
        };
        let (names, active) = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap_or_else(|e| e.into_inner());
            let names: Vec<String> = xkb
                .layouts()
                .map(|layout| xkb.layout_name(layout).to_owned())
                .collect();
            (names, xkb.active_layout().0 as usize)
        });
        let config = self.config.keyboard();
        let (layout, variant) = match self.active_virtual_keymap {
            Some(_) => ("", ""),
            None => (config.layout.as_str(), config.variant.as_str()),
        };
        KeyboardInfo::new(names, active, layout, variant)
    }

    /// Every DBus annotation of a window, then those of apps that annotated themselves.
    fn dbus_annotation_list(&self) -> Vec<DbusAnnotationInfo> {
        use crate::protocol::xdg_dbus_annotation::{surface_annotations, DbusAnnotation};

        let info = |annotation: DbusAnnotation, window: Option<u64>, pid: Option<u32>| {
            let (service_name, object_path) = match annotation.address {
                Some(address) => (Some(address.service_name), Some(address.object_path)),
                None => (None, None),
            };
            DbusAnnotationInfo {
                id: annotation.id,
                window,
                pid,
                interface: annotation.interface,
                service_name,
                object_path,
            }
        };
        let mut out = Vec::new();
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            let window = entry.window.user_data().get::<WindowId>().map(|id| id.0);
            let pid = self.window_pid(&entry.window);
            for annotation in surface_annotations(toplevel.wl_surface()) {
                out.push(info(annotation, window, pid));
            }
        }
        for (client, annotations) in self.dbus_annotation.all_client_annotations() {
            // `get_client` takes an object id, not a client id, so ask the backend directly.
            let backend = self.display_handle.backend_handle();
            let kept = backend.get_client_data(client.clone()).ok();
            let kept =
                kept.and_then(|data| data.downcast_ref::<crate::state::ClientState>()?.kept_pid);
            let pid = kept.or_else(|| {
                let creds = backend.get_client_credentials(client).ok()?;
                u32::try_from(creds.pid).ok()
            });
            for annotation in annotations {
                out.push(info(annotation, None, pid));
            }
        }
        out
    }

    /// Every mapped menu, of windows and of panels. Position is the menu's own top-left in the
    /// shared space.
    fn popup_list(&self) -> Vec<PopupInfo> {
        let mut out = Vec::new();
        let mut add = |root: &WlSurface,
                       origin: (i32, i32),
                       window,
                       layer,
                       layer_namespace: Option<String>| {
            for (popup, offset) in PopupManager::popups_for_surface(root) {
                if !is_mapped(popup.wl_surface()) {
                    continue;
                }
                let size = popup.geometry().size;
                out.push(PopupInfo {
                    id: surface_id(popup.wl_surface()),
                    window,
                    layer,
                    layer_namespace: layer_namespace.clone(),
                    x: origin.0 + offset.x,
                    y: origin.1 + offset.y,
                    width: size.w,
                    height: size.h,
                });
            }
        };
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            let window = entry.window.user_data().get::<WindowId>().map(|id| id.0);
            add(toplevel.wl_surface(), entry.pos, window, None, None);
        }
        for output in &self.outputs {
            let (ox, oy, _, _) = output_rect(output);
            let map = layer_map_for_output(output);
            for surface in map.layers() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                let layer = Some(surface_id(surface.wl_surface()));
                let origin = (ox + geo.loc.x, oy + geo.loc.y);
                add(
                    surface.wl_surface(),
                    origin,
                    None,
                    layer,
                    Some(surface.namespace().to_string()),
                );
            }
        }
        out.sort_by_key(|p| p.id);
        out
    }

    /// Every mapped panel, bar, launcher and wallpaper, and the ones `layer-all hide` put aside.
    pub(super) fn layer_list(&self) -> Vec<LayerInfo> {
        let mut out = Vec::new();
        for output in &self.outputs {
            let (ox, oy, _, _) = output_rect(output);
            let map = layer_map_for_output(output);
            for surface in map.layers() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                if !is_mapped(surface.wl_surface()) {
                    continue;
                }
                out.push(LayerInfo {
                    id: surface_id(surface.wl_surface()),
                    namespace: surface.namespace().to_string(),
                    layer: match surface.layer() {
                        Layer::Background => "background",
                        Layer::Bottom => "bottom",
                        Layer::Top => "top",
                        Layer::Overlay => "overlay",
                    }
                    .to_string(),
                    output: output.name(),
                    x: ox + geo.loc.x,
                    y: oy + geo.loc.y,
                    width: geo.size.w,
                    height: geo.size.h,
                    hidden: false,
                });
            }
        }
        for hidden in &self.hidden_layers {
            let (ox, oy, _, _) = output_rect(&hidden.output);
            let geo = hidden.geometry;
            out.push(LayerInfo {
                id: surface_id(hidden.layer.wl_surface()),
                namespace: hidden.layer.namespace().to_string(),
                layer: match hidden.layer.layer() {
                    Layer::Background => "background",
                    Layer::Bottom => "bottom",
                    Layer::Top => "top",
                    Layer::Overlay => "overlay",
                }
                .to_string(),
                output: hidden.output.name(),
                x: ox + geo.loc.x,
                y: oy + geo.loc.y,
                width: geo.size.w,
                height: geo.size.h,
                hidden: true,
            });
        }
        out.sort_by_key(|l| l.id);
        out
    }
}
