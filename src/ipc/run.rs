//! Carries out a request.

use smithay::backend::input::{ButtonState, InputTime};
use smithay::desktop::Window;
use smithay::input::keyboard::Layout;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;

use super::events::{ContainerInfo, KeyboardInfo, LayerInfo};
use super::lists::WindowId;
use super::request::{
    ClickButton, CursorSizeOp, HwgaOp, LayerAllOp, LayoutTarget, Maximize, OnTop, Request, Stick,
    TagOp,
};
use crate::desk::Goto;
use crate::feature::outputs::output_rect;
use crate::input::shared_pointer::PointerUser;
use crate::input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::primitives::hwga;
use crate::primitives::json::{json_opt, json_str};
use crate::protocol::xx_hotkey::HotkeyInfo;
use crate::state::JffState;

/// The slot tags of `template` as a JSON array, `null` for a free slot.
fn layout_slots_json(template: &crate::primitives::layout_template::Template) -> String {
    let slots: Vec<String> = template.slots().into_iter().map(json_opt).collect();
    format!("[{}]", slots.join(","))
}

/// The reply of `keyboard-layouts` and `switch-layout`.
fn keyboard_reply(keyboard: &KeyboardInfo) -> String {
    format!("{{\"ok\":true,{}}}\n", keyboard.members())
}

/// The reply of the commands that change HDR: what the monitor is set to now.
fn hdr_report_json(report: &crate::feature::hdr_control::HdrReport) -> String {
    format!(
        "{{\"ok\":true,\"output\":{},\"hdr\":{},\"active\":{},\"sdr_white\":{}}}\n",
        json_str(&report.output),
        report.requested,
        report.active,
        report.sdr_white,
    )
}

pub(crate) fn error_reply(message: &str) -> String {
    format!("{{\"ok\":false,\"error\":{}}}\n", json_str(message))
}

/// The command line that runs `program` on the seat `name`, once its X server is there.
pub(super) fn on_seat_command(
    name: &str,
    display: Option<&str>,
    program: Vec<String>,
) -> Vec<String> {
    const WAIT: &str =
        "n=0; while [ ! -S \"$0\" ] && [ $n -lt 50 ]; do sleep 0.1; n=$((n+1)); done; exec \"$@\"";
    let mut words = Vec::new();
    if let Some(display) = display {
        let socket = format!("/tmp/.X11-unix/X{}", display.trim_start_matches(':'));
        words.extend(["sh".to_string(), "-c".to_string(), WAIT.to_string(), socket]);
    }
    words.push("env".to_string());
    words.push(format!("{}={name}", crate::input::player_seat::SEAT_VAR));
    words.extend(display.map(|display| format!("DISPLAY={display}")));
    words.extend(program);
    words
}

impl JffState {
    /// Carry out one request, return the reply line.
    /// Move the pointer by `dx`, `dy` from where it is now (clamped to the monitors) and return
    /// where it ended up. It starts from the exact position, not the rounded one, so many small
    /// steps do not drift.
    pub(super) fn move_cursor_rel(&mut self, dx: f64, dy: f64) -> (i32, i32) {
        let from = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        if dx == 0.0 && dy == 0.0 {
            // Nothing to move: do not send the clients a motion event that changes nothing.
            return (from.x.round() as i32, from.y.round() as i32);
        }
        self.injected_pointer_activity();
        self.move_cursor_injected((from.x + dx, from.y + dy))
    }

    pub(crate) fn ipc_reply(&mut self, request: Request) -> String {
        match self.run_request(request) {
            Ok(reply) => reply,
            Err(message) => error_reply(&message),
        }
    }

    fn run_request(&mut self, request: Request) -> Result<String, String> {
        crate::zone!("run_request");
        match request {
            Request::Windows => {
                let windows = self.windows_json();
                Ok(format!(
                    "{{\"ok\":true,\"windows\":[{}]}}\n",
                    windows.join(",")
                ))
            }
            Request::Status => {
                let windows = self.windows_json();
                Ok(format!(
                    "{{\"ok\":true,\"windows\":[{}],\"workspace\":{},\"count\":{}}}\n",
                    windows.join(","),
                    self.current_workspace() + 1,
                    self.workspace_count(),
                ))
            }
            Request::Outputs => {
                let active = self.active_output_name();
                let outputs: Vec<String> = self
                    .output_list()
                    .iter()
                    .map(|info| info.to_json_focused(info.name == active))
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"outputs\":[{}]}}\n",
                    outputs.join(",")
                ))
            }
            Request::Theme => Ok(format!(
                "{{\"ok\":true,\"theme\":{}}}\n",
                self.config.theme().json()
            )),
            Request::Hotkeys => {
                let hotkeys: Vec<String> =
                    self.hotkey_list().iter().map(HotkeyInfo::to_json).collect();
                Ok(format!(
                    "{{\"ok\":true,\"enabled\":{},\"hotkeys\":[{}]}}\n",
                    self.hotkeys_enabled(),
                    hotkeys.join(",")
                ))
            }
            Request::KeyboardLayouts => Ok(keyboard_reply(&self.keyboard_info())),
            Request::SwitchLayout(target) => {
                let keyboard = self.switch_keyboard_layout(&target)?;
                Ok(keyboard_reply(&keyboard))
            }
            Request::KeyPopupPick(index) => {
                self.key_popup_pick(index);
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::PickList(list) => {
                self.pick_list_open(list)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::PickListStep(by) => {
                self.pick_list_step(by)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::KeyPopupDismiss => {
                self.key_popup_dismiss();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Focused => Ok(match self.focused_window() {
                Some(window) => {
                    format!("{{\"ok\":true,\"window\":{}}}\n", self.window_json(&window))
                }
                None => "{\"ok\":true,\"window\":null}\n".to_string(),
            }),
            Request::Containers => Ok(format!(
                "{{\"ok\":true,\"workspace\":{},\"containers\":[{}]}}\n",
                self.current_workspace() + 1,
                self.container_list()
                    .iter()
                    .map(ContainerInfo::to_json)
                    .collect::<Vec<_>>()
                    .join(",")
            )),
            Request::MoveToContainer(container, id) => {
                let window = self.target_window(id)?;
                let target = self
                    .desk
                    .containers()
                    .map(|c| c.id())
                    .find(|c| c.get() == container)
                    .ok_or_else(|| format!("there is no container {container}"))?;
                self.move_to_container(&window, target)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::ContainerWith(other, id) => {
                let window = self.target_window(id)?;
                let other = self.target_window(Some(other))?;
                self.container_with(&window, &other)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::LeaveContainer(id) => {
                let window = self.target_window(id)?;
                self.leave_container(&window)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::LayoutSave(name, id) => {
                let window = self.layout_target(id)?;
                let template = self.save_container_layout(&name, &window)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"layout\":{},\"slots\":{}}}\n",
                    json_str(&name),
                    json_str(&template.to_text()),
                    layout_slots_json(&template),
                ))
            }
            Request::LayoutApply(name, id) => {
                let window = self.layout_target(id)?;
                let applied = self.apply_container_layout(&name, &window)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"slots\":{},\"empty\":{},\"extra\":{}}}\n",
                    json_str(&name),
                    applied.slots,
                    applied.empty,
                    applied.extra,
                ))
            }
            Request::LayoutList => {
                let layouts: Vec<String> = crate::desk::layout_store::load_layouts()
                    .iter()
                    .map(|(name, template)| {
                        format!(
                            "{{\"name\":{},\"layout\":{},\"slots\":{}}}",
                            json_str(name),
                            json_str(&template.to_text()),
                            layout_slots_json(template),
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"layouts\":[{}]}}\n",
                    layouts.join(",")
                ))
            }
            Request::LayoutDelete(name) => {
                self.delete_container_layout(&name)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ClipboardHistory => Ok(self.clipboard_history_json()),
            Request::ClipboardSelect(id) => {
                self.clipboard_select(id)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ClipboardClear => {
                self.clipboard_clear();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Info(id) => {
                let window = self.target_window(id)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Tag(id, op) => {
                let window = self.target_window(id)?;
                let surface = window
                    .toplevel()
                    .map(|toplevel| toplevel.wl_surface().clone())
                    .ok_or("the window cannot be tagged")?;
                match op {
                    TagOp::Show => {}
                    TagOp::Set(name) => {
                        crate::protocol::toplevel_tag::set_user_tag(&surface, Some(name));
                    }
                    TagOp::Clear => crate::protocol::toplevel_tag::set_user_tag(&surface, None),
                }
                let window = window.user_data().get::<WindowId>().map_or(0, |id| id.0);
                // `tag` is what rules see, `app_tag` is what the app set itself, if it did.
                Ok(format!(
                    "{{\"ok\":true,\"id\":{window},\"tag\":{},\"app_tag\":{}}}\n",
                    json_opt(crate::protocol::toplevel_tag::tag_of(&surface).as_deref()),
                    json_opt(crate::protocol::toplevel_tag::app_tag_of(&surface).as_deref()),
                ))
            }
            Request::Close(id) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be closed")?;
                self.request_close(&toplevel);
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ToggleFreeze(id) => {
                let window = self.target_window(id)?;
                let outcome = self.toggle_freeze(&window)?;
                self.show_info(&outcome.title, &outcome.detail);
                Ok(format!(
                    "{{\"ok\":true,\"frozen\":{},\"method\":\"{}\"}}\n",
                    outcome.frozen, outcome.method
                ))
            }
            Request::Maximize(id, how) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be maximized")?;
                let now = self.desk.is_maximized(|w| *w == window);
                let want = match how {
                    Maximize::On => true,
                    Maximize::Off => false,
                    Maximize::Toggle => !now,
                };
                if want != now {
                    self.set_maximized(&toplevel, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Minimize(id, true) => {
                let window = self.target_window(id)?;
                self.minimize_window(&window);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Minimize(Some(id), false) => {
                let window = self.target_window(Some(id))?;
                self.unminimize_window(&window);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            // Without an ID: the window minimized last, as the `unminimize` bind does.
            Request::Minimize(None, false) => {
                let last = self
                    .desk
                    .newest_hidden(false)
                    .map(|entry| entry.window.clone())
                    .ok_or("there is no minimized window")?;
                self.unminimize_window(&last);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&last)
                ))
            }
            Request::MoveToScratchpad(id) => {
                let window = self.target_window(id)?;
                if !self.move_to_scratchpad_window(&window) {
                    return Err(
                        "the window cannot go into the scratchpad (it is hidden already, or a fullscreen member of a container)"
                            .to_string(),
                    );
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            // Without an ID: what the `scratchpad` bind does.
            Request::Scratchpad(None) => {
                if !self.scratchpad_has_windows() {
                    return Err("the scratchpad is empty".to_string());
                }
                self.toggle_scratchpad();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Scratchpad(Some(id)) => {
                let window = self.target_window(Some(id))?;
                if !self.toggle_scratchpad_window(&window) {
                    return Err(format!("window {id} is not in the scratchpad"));
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Fullscreen(id, want) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot go fullscreen")?;
                let now = toplevel.with_pending_state(|state| {
                    state.states.contains(xdg_toplevel::State::Fullscreen)
                });
                if want != now {
                    self.set_filled(&toplevel, xdg_toplevel::State::Fullscreen, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::WindowScale(id, view, enter) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be scaled")?;
                self.desk.set_view_where(|w| *w == window, view);
                // A window that is fullscreen already is told its new size at once.
                let fullscreen = toplevel.with_pending_state(|state| {
                    state.states.contains(xdg_toplevel::State::Fullscreen)
                });
                if fullscreen || enter {
                    self.set_filled(&toplevel, xdg_toplevel::State::Fullscreen, true);
                }
                self.queue_redraw_all();
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::WindowFps(id, fps) => {
                let window = self.target_window(id)?;
                self.desk.set_fps_limit_where(|w| *w == window, fps);
                // A held window may be waiting on a cycle that is not coming any more.
                self.queue_redraw_all();
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::AlwaysOnTop(id, how) => {
                let window = self.target_window(id)?;
                let now = self.desk.is_above(|w| *w == window);
                let want = match how {
                    OnTop::On => true,
                    OnTop::Off => false,
                    OnTop::Toggle => !now,
                };
                if want != now {
                    self.set_always_on_top(&window, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Sticky(id, how) => {
                let window = self.target_window(id)?;
                let now = self.desk.is_sticky(|w| *w == window);
                let want = match how {
                    Stick::On => true,
                    Stick::Off => false,
                    Stick::Toggle => !now,
                };
                if want != now {
                    if self.desk.container_of(|w| *w == window).is_some() {
                        return Err(
                            "the window is in a container, which is on one workspace: take it out first"
                                .to_string(),
                        );
                    }
                    self.set_sticky(&window, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::FocusUrgent => {
                let window = self.focus_urgent().ok_or("no window is urgent")?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Focus(id) => {
                let window = self.target_window(Some(id))?;
                self.show_workspace_of(&window);
                // With the overview open, pick the window right away and close the overview
                // (a plain focus would be taken back on the next frame).
                if self.overview_active() {
                    self.end_overview(Some(window.clone()));
                } else {
                    self.focus_window(&window);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Workspaces => Ok(self.workspace_reply()),
            Request::Workspace(goto) => {
                let count = self.workspace_count();
                if let Goto::To(n) = goto {
                    if n >= count {
                        return Err(format!("there are only {count} workspaces"));
                    }
                }
                self.goto_workspace(goto);
                Ok(self.workspace_reply())
            }
            Request::MoveToWorkspace(id, number) => {
                let count = self.workspace_count();
                if number > count {
                    return Err(format!("there are only {count} workspaces"));
                }
                let window = self.target_window(id)?;
                self.send_to_workspace(&window, number - 1);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::FocusMonitor(target) => {
                let output = self.focus_monitor(&target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{}}}\n",
                    json_str(&output)
                ))
            }
            Request::MoveToMonitor(id, target) => {
                let window = self.target_window(id)?;
                let output = self.move_to_monitor(&window, &target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"window\":{}}}\n",
                    json_str(&output),
                    self.window_json(&window)
                ))
            }
            Request::MoveWorkspaceToMonitor(target) => {
                let output = self.move_workspace_to_monitor(&target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"workspace\":{},\"count\":{}}}\n",
                    json_str(&output),
                    self.current_workspace() + 1,
                    self.workspace_count()
                ))
            }
            Request::SpawnShell(line) => {
                let argv = vec!["sh".to_string(), "-c".to_string(), line];
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start sh: {err}"))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::Spawn(argv) => {
                if argv.is_empty() {
                    return Err("spawn needs a program".to_string());
                }
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start {}: {err}", argv[0]))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::RunOnSeat(name, argv) => {
                self.ready_player_seat(&name)?;
                let program = argv[0].clone();
                let display = self.seat_x_display(&name);
                let argv = on_seat_command(&name, display.as_deref(), argv);
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start {program}: {err}"))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::Seat(name, op) => self.seat_request(&name, op),
            Request::NestedX(spec) => {
                if let Some(name) = &spec.seat {
                    self.ready_player_seat(name)?;
                }
                let launched = crate::feature::nested_x::launch(&spec)?;
                // Same turn of the event loop as the launch: the window cannot show up
                // before this.
                self.nested_x.register(
                    launched.xwayland_pid,
                    spec.view,
                    spec.fps,
                    &launched.display,
                );
                Ok(format!(
                    "{{\"ok\":true,\"pid\":{},\"display\":{}}}\n",
                    launched.xwayland_pid,
                    json_str(&launched.display)
                ))
            }
            Request::ScreenshotArea => self
                .start_screenshot_area()
                .map(|()| "{\"ok\":true}\n".to_string()),
            Request::ScreenshotFullscreen => self
                .screenshot_fullscreen()
                .map(|()| "{\"ok\":true}\n".to_string()),
            Request::ScreenshotWindow(id) => {
                let window = id.map(|id| self.target_window(Some(id))).transpose()?;
                self.screenshot_window(window)
                    .map(|()| "{\"ok\":true}\n".to_string())
            }
            Request::WindowThumbnail(id, max, own, raw) => {
                let window = self.target_window(Some(id))?;
                let (max_w, max_h) = max.unwrap_or((320, 200));
                use crate::feature::screenshot::save;
                // For a panel, whose previews a capture shows.
                let _private = crate::render::private::enter(self.private_now());
                let picture = self.capture_window_thumbnail(&window, max_w, max_h, own)?;
                let dir = save::thumbnail_dir()
                    .ok_or("there is no $XDG_RUNTIME_DIR to put the picture in")?;
                let (width, height) = (picture.width, picture.height);
                let (path, format) = if raw {
                    let path = save::write_raw_thumbnail(&dir, id, &picture.rgba)?;
                    (path, "rgba")
                } else {
                    let path = save::write_thumbnail(&dir, id, picture.rgba, width, height)?;
                    (path, "png")
                };
                Ok(format!(
                    "{{\"ok\":true,\"path\":{},\"width\":{width},\"height\":{height},\"format\":\"{format}\"}}\n",
                    json_str(&path.to_string_lossy())
                ))
            }
            Request::WindowStreams => Ok(self.window_streams.list_json()),
            Request::WindowStreamStop(id) => {
                let stopped = self.stop_window_streams_matching(id);
                Ok(format!("{{\"ok\":true,\"stopped\":{stopped}}}\n"))
            }
            Request::PhoneCasts => Ok(self.phone_casts.list_json()),
            Request::PhoneCastStop(id) => {
                let stopped = self.stop_phone_casts_matching(id);
                Ok(format!("{{\"ok\":true,\"stopped\":{stopped}}}\n"))
            }
            Request::ShowDesktop => {
                // Same as the key binding, the reply says whether windows are put away now on
                // the monitor it acted on.
                self.toggle_show_desktop();
                let windows = self.show_desktop_windows_on(&self.active_output_name());
                Ok(format!(
                    "{{\"ok\":true,\"active\":{},\"windows\":{}}}\n",
                    windows > 0,
                    windows
                ))
            }
            Request::ToggleOnScreenKeyboard => {
                let shown = self.toggle_osk()?;
                Ok(format!("{{\"ok\":true,\"shown\":{shown}}}\n"))
            }
            Request::ToggleOverview => {
                // Same as the key binding. It can decline (a move or resize is going on), so the
                // reply says what state it ended in.
                self.toggle_overview();
                Ok(format!(
                    "{{\"ok\":true,\"open\":{},\"output\":{}}}\n",
                    self.overview_active(),
                    self.overview_output_name()
                        .map_or("null".to_owned(), |name| json_str(&name))
                ))
            }
            Request::Hdr(change, output) => {
                let report = self.change_hdr(output.as_deref(), change)?;
                Ok(hdr_report_json(&report))
            }
            Request::HdrSet(output, setting) => {
                let report = self.set_hdr_setting(&output, setting)?;
                Ok(hdr_report_json(&report))
            }
            Request::HdrGet(output) => self.hdr_get(&output),
            Request::HdrReset(output) => {
                let report = self.reset_hdr(&output)?;
                Ok(hdr_report_json(&report))
            }
            Request::OutputCreate(size, fps, hdr) => {
                let output = self.create_manual_transient_output(size, fps, hdr)?;
                let (_, _, width, height) = output_rect(&output);
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"width\":{width},\"height\":{height},\"fps\":{},\"hdr\":{}}}\n",
                    json_str(&output.name()),
                    output.current_mode().map_or(0, |mode| mode.refresh / 1000),
                    self.transient_outputs.hdr_peak(&output).is_some(),
                ))
            }
            Request::OutputEnable(op, name) => {
                let enabled = self.set_output_enabled(op, &name)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"enabled\":{enabled}}}\n",
                    json_str(&name),
                ))
            }
            Request::OutputScale(name, scale) => {
                let scale =
                    self.set_output_scale(&name, scale.map(|units| f64::from(units) / 120.0))?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"scale\":{scale}}}\n",
                    json_str(&name),
                ))
            }
            Request::OpenOnSeat(monitor, mark, seat) => {
                if self.outputs.iter().all(|output| output.name() != monitor) {
                    return Err(format!("no monitor {monitor:?}"));
                }
                self.open_on.add(&monitor, &mark, Some(&seat))?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::SeatAuto(pid) => Ok(self.seat_auto(pid)),
            Request::OpenOn(monitor, mark) => {
                if self.outputs.iter().all(|output| output.name() != monitor) {
                    return Err(format!("no monitor {monitor:?}"));
                }
                match mark {
                    Some(mark) => self.open_on.add(&monitor, &mark, None)?,
                    None => self.open_on.forget(&monitor),
                }
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::OutputRemove(name) => {
                self.remove_manual_transient_output(&name)?;
                Ok(format!("{{\"ok\":true,\"output\":{}}}\n", json_str(&name)))
            }
            Request::Stats => {
                // Counts for a few seconds after this request, drawing nothing. The first
                // answer can be empty: there is nothing measured yet.
                self.stats.request_collect(std::time::Instant::now());
                self.arm_stats_timer();
                self.queue_redraw_all();
                Ok(self.stats.json())
            }
            Request::Hwga(op) => {
                match op {
                    HwgaOp::Get => return Ok(hwga::to_json(&hwga::snapshot(), &hwga::slowest())),
                    HwgaOp::Last => return Ok(crate::primitives::hwga_frames::last_json()),
                    HwgaOp::On => hwga::set_on(true),
                    HwgaOp::Off => hwga::set_on(false),
                    HwgaOp::Reset => hwga::reset(),
                }
                self.watch_hwga_passes();
                Ok(format!("{{\"ok\":true,\"on\":{}}}\n", hwga::is_on()))
            }
            Request::Zoom(cmd) => {
                let (level, max) = self.zoom_command(cmd);
                Ok(format!(
                    "{{\"ok\":true,\"zoom\":{},\"max\":{}}}\n",
                    (level * 100.0).round() as i64,
                    (max * 100.0).round() as i64
                ))
            }
            Request::ToggleDamageView => {
                self.toggle_damage_view();
                Ok(format!(
                    "{{\"ok\":true,\"shown\":{}}}\n",
                    self.damage_view.on()
                ))
            }
            Request::ToggleStats => {
                self.toggle_stats();
                Ok(format!(
                    "{{\"ok\":true,\"shown\":{}}}\n",
                    self.stats.drawn()
                ))
            }
            Request::Quit => {
                // Same as the `quit` bind. Stopping the loop only takes effect once this
                // callback returns, so the reply still goes out first.
                self.loop_signal.stop();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Restart => {
                if self.session_locked() {
                    return Err("the session is locked".to_string());
                }
                if !crate::app::supervise::can_restart() {
                    return Err(
                        "only the jff of a session can restart, not a nested one".to_string()
                    );
                }
                // After the reply is out.
                let timer = smithay::reexports::calloop::timer::Timer::from_duration(
                    std::time::Duration::from_millis(50),
                );
                self.loop_handle
                    .insert_source(
                        timer,
                        |_, _, _| -> smithay::reexports::calloop::timer::TimeoutAction {
                            crate::app::supervise::restart()
                        },
                    )
                    .map_err(|err| err.to_string())?;
                // The windows as they are now, not as they go away.
                self.app_restore_finish();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Brightness(change, monitor) => {
                match self.brightness_change(change, monitor, false)? {
                    crate::feature::brightness::Outcome::Done(device) => Ok(format!(
                        "{{\"ok\":true,\"device\":{},\"percent\":{},\"level\":{},\"max\":{}}}\n",
                        json_str(&device.name),
                        device.percent(),
                        device.current,
                        device.max,
                    )),
                    crate::feature::brightness::Outcome::Queued(output, known) => Ok(format!(
                        "{{\"ok\":true,\"backend\":\"ddc\",\"output\":{},\"pending\":true{}}}\n",
                        json_str(&output),
                        known.map_or(String::new(), |p| format!(",\"last_percent\":{p}")),
                    )),
                }
            }
            Request::LayerAll(op) => {
                let changed = match op {
                    LayerAllOp::Hide => Some(self.hide_all_layers()?),
                    LayerAllOp::Unhide => Some(self.unhide_all_layers()),
                    LayerAllOp::Get => None,
                };
                let layers: Vec<String> =
                    self.layer_list().iter().map(LayerInfo::to_json).collect();
                let changed = changed.map_or(String::new(), |n| format!("\"changed\":{n},"));
                Ok(format!(
                    "{{\"ok\":true,{changed}\"layers\":[{}]}}\n",
                    layers.join(",")
                ))
            }
            Request::Dpms(op, monitor) => {
                let report = self.dpms(op, monitor.as_deref())?;
                let outputs: Vec<String> = report
                    .outputs
                    .iter()
                    .map(|(name, powered)| {
                        format!("{{\"name\":{},\"powered\":{powered}}}", json_str(name))
                    })
                    .collect();
                let failed: Vec<String> = report.failed.iter().map(|n| json_str(n)).collect();
                Ok(format!(
                    "{{\"ok\":true,\"outputs\":[{}],\"failed\":[{}]}}\n",
                    outputs.join(","),
                    failed.join(","),
                ))
            }
            Request::CursorSize(op) => {
                let max = crate::config::MAX_CURSOR_SIZE;
                let current = self.cursor.size();
                let target = match op {
                    CursorSizeOp::Get => None,
                    CursorSizeOp::Set(size) => Some(Some(size)),
                    CursorSizeOp::By(delta) => Some(Some((current + delta).clamp(1, max))),
                    CursorSizeOp::Reset => Some(None),
                };
                if let Some(size) = target {
                    let was_size = self.cursor.size();
                    self.cursor.set_size_override(self.config.cursor(), size);
                    if self.cursor.size() != was_size {
                        // The drawn cursor, a screencast's and the pointer plane's picture
                        // all change.
                        self.queue_redraw_all();
                    }
                }
                Ok(format!(
                    "{{\"ok\":true,\"size\":{},\"theme\":{},\"overridden\":{}}}\n",
                    self.cursor.size(),
                    json_str(self.cursor.theme_name()),
                    self.cursor.size_overridden(),
                ))
            }
            Request::MoveCursor(x, y) => {
                self.injected_pointer_activity();
                let (x, y) = self.move_cursor_injected((f64::from(x), f64::from(y)));
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::MoveCursorRel(dx, dy) => {
                let (x, y) = self.move_cursor_rel(f64::from(dx), f64::from(dy));
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::Control(cmd) => self.control_request(cmd, None),
            Request::Ping => Ok("{\"ok\":true,\"pong\":true}\n".to_string()),
            Request::CursorPosition => {
                let (x, y) = self.move_cursor_rel(0.0, 0.0);
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::CursorImage(known) => self.cursor_image_json(known),
            Request::Click(button) => {
                let (code, name) = match button {
                    ClickButton::Left => (BTN_LEFT, "left"),
                    ClickButton::Right => (BTN_RIGHT, "right"),
                    ClickButton::Middle => (BTN_MIDDLE, "middle"),
                };
                self.injected_pointer_activity();
                if !self.take_pointer_button(PointerUser::Player, ButtonState::Pressed) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                // The same path a real mouse takes, so focus, panels, grabs and `click`
                // events for watchers all behave as for a physical click.
                self.pointer_button(code, ButtonState::Pressed, InputTime::now());
                self.pointer_button(code, ButtonState::Released, InputTime::now());
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"button\":\"{name}\",\"x\":{},\"y\":{}}}\n",
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::ClickHold(button, ms) => {
                self.injected_pointer_activity();
                if !self.take_pointer_button(PointerUser::Player, ButtonState::Pressed) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                self.inject_click_hold(button.code(), ms)?;
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"button\":\"{}\",\"ms\":{},\"x\":{},\"y\":{}}}\n",
                    button.name(),
                    ms.map_or_else(|| "null".to_string(), |ms| ms.to_string()),
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::ClickRelease(button) => {
                let released = self.inject_click_release(button.map(ClickButton::code));
                let names: Vec<String> = released
                    .iter()
                    .map(|&code| match code {
                        BTN_LEFT => json_str("left"),
                        BTN_RIGHT => json_str("right"),
                        _ => json_str("middle"),
                    })
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"released\":[{}]}}\n",
                    names.join(",")
                ))
            }
            Request::Scroll(direction, clicks) => {
                self.injected_pointer_activity();
                if !self.take_pointer(PointerUser::Player) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                self.inject_scroll(direction, clicks);
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"direction\":\"{}\",\"clicks\":{clicks},\"x\":{},\"y\":{}}}\n",
                    direction.name(),
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::TypeKey(key) => {
                self.inject_key(&key, None)?;
                Ok(format!("{{\"ok\":true,\"key\":{}}}\n", json_str(&key)))
            }
            Request::TypeKeyOnly(key, times) => {
                self.inject_key_only(&key, times)?;
                Ok(format!("{{\"ok\":true,\"key\":{}}}\n", json_str(&key)))
            }
            Request::HoldKey(key, ms) => {
                match ms {
                    Some(ms) => self.inject_key(&key, Some(ms))?,
                    None => self.inject_key_hold(&key)?,
                }
                Ok(format!(
                    "{{\"ok\":true,\"key\":{},\"ms\":{}}}\n",
                    json_str(&key),
                    ms.map_or_else(|| "null".to_string(), |ms| ms.to_string()),
                ))
            }
            Request::ReleaseKey(key) => {
                let released: Vec<String> = self
                    .inject_key_release_held(key.as_deref())
                    .iter()
                    .map(|name| json_str(name))
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"released\":[{}]}}\n",
                    released.join(",")
                ))
            }
            // The connection has to stay open, which a reply can't express. `serve` handles
            // `watch` before it gets here.
            Request::Watch(_) => {
                Err("watch keeps the connection open, it has no single reply".to_string())
            }
            // Likewise, `serve` starts the stream before it gets here.
            Request::PointerStream => {
                Err("pointer-stream keeps the connection open, it has no single reply".to_string())
            }
            Request::WindowStream(_) => {
                Err("window-stream keeps the connection open, it has no single reply".to_string())
            }
            Request::PhoneCast(_) => {
                Err("phone-cast keeps the connection open, it has no single reply".to_string())
            }
        }
    }

    /// The window a request is about: the one with `id`, else the focused one.
    pub(crate) fn target_window(&self, id: Option<u64>) -> Result<Window, String> {
        match id {
            Some(id) => self
                .desk
                .find_by(|w| w.user_data().get::<WindowId>() == Some(&WindowId(id)))
                .map(|entry| entry.window.clone())
                .ok_or_else(|| format!("no window with id {id}")),
            None => self
                .focused_window()
                .ok_or_else(|| "no focused window".to_string()),
        }
    }

    /// The window a layout request is about: the window `id`, else the focused one when it is in a container, else the focused window of the only container on the shown workspace.
    fn layout_target(&self, id: Option<u64>) -> Result<Window, String> {
        if id.is_some() {
            return self.target_window(id);
        }
        let focused = self.focused_window();
        if focused
            .as_ref()
            .is_some_and(|w| self.desk.container_of(|c| c == w).is_some())
        {
            return self.target_window(None);
        }
        let containers = self.desk.containers_on(self.current_workspace());
        match containers.as_slice() {
            [only] => self
                .desk
                .find_by_id(only.focused())
                .map(|entry| entry.window.clone())
                .ok_or_else(|| "the container has no windows".to_string()),
            [] => Err("there is no tiling container on this workspace".to_string()),
            _ => Err("the focused window is not in a container and there are several: pass the id of a window of the one you mean".to_string()),
        }
    }

    /// Make the layout `target` names the one in use, and say what the keyboard looks like
    /// after. The focused client hears about it through the modifiers event.
    fn switch_keyboard_layout(&mut self, target: &LayoutTarget) -> Result<KeyboardInfo, String> {
        let keyboard = self.seat.get_keyboard().ok_or("there is no keyboard")?;
        let info = self.keyboard_info();
        let count = info.layouts.len();
        if count == 0 {
            return Err("the keyboard has no layouts".to_string());
        }
        let current = info.active.map_or(0, |index| index - 1);
        let next = match target {
            LayoutTarget::Next => (current + 1) % count,
            LayoutTarget::Prev => (current + count - 1) % count,
            LayoutTarget::Number(n) if (1..=count).contains(n) => n - 1,
            LayoutTarget::Number(n) => {
                return Err(format!("there is no layout {n}, there are {count}"));
            }
            LayoutTarget::Code(code) => info
                .layouts
                .iter()
                .position(|layout| {
                    layout
                        .code
                        .as_deref()
                        .is_some_and(|known| known.eq_ignore_ascii_case(code))
                })
                .ok_or_else(|| {
                    let codes: Vec<&str> = info
                        .layouts
                        .iter()
                        .filter_map(|layout| layout.code.as_deref())
                        .collect();
                    format!(
                        "{code:?} is not a layout of the keyboard, codes: {}",
                        codes.join(", ")
                    )
                })?,
        };
        keyboard.with_xkb_state(self, |mut context| context.set_layout(Layout(next as u32)));
        Ok(self.keyboard_info())
    }
}
