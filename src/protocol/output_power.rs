//! wlr-output-power-management-v1: lets wlopm and idle daemons switch a monitor on and off.
//! The hardware side is `JffState::set_output_power` in `app/tty`. `jff msg dpms` (`dpms` here)
//! switches monitors the same way, and tells the clients that hold a power control about it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use smithay::backend::input::{Device, Event, InputBackend, InputEvent};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

use crate::ipc::DpmsOp;
use crate::primitives::touch::touch_output_mapped;
use crate::state::JffState;

/// Input that comes this soon after `dpms off` does not switch the monitors on again: it is
/// the release of the key or button the command was bound to, or its auto-repeat.
const WAKE_GRACE: Duration = Duration::from_millis(500);

pub struct OutputPower {
    controls: Vec<(ZwlrOutputPowerV1, Output)>,
    /// The monitors `dpms off` switched off and when: the next real input switches them on
    /// again, so a screen that went dark can always be brought back. Monitors that a client
    /// of the protocol switched off are not here, those clients bring them back themselves.
    wake: Option<(Instant, Vec<Output>)>,
    /// When a real input device (not `jff msg`, not a virtual device) was last used on each
    /// monitor, by name: `dpms-timeout` counts from here, monitor by monitor. A monitor that is
    /// not here yet starts counting at the next pass of the idle tick.
    last_input: HashMap<String, Instant>,
    /// The monitors `dpms-timeout` switched off, and when. Only input on such a monitor
    /// switches it on again, input on the others leaves it dark.
    idle_off: Vec<(Output, Instant)>,
    /// The monitors a shown window with an idle inhibitor is on: they are not switched off.
    inhibited: HashSet<String>,
    /// The timer that switches the monitors off after `dpms-timeout` is running.
    idle_armed: bool,
    _global: Option<GlobalId>,
}

impl OutputPower {
    /// Without `supported` (winit) there is no global, so clients see no support.
    pub fn new(display: &DisplayHandle, supported: bool) -> Self {
        Self {
            controls: Vec::new(),
            wake: None,
            last_input: HashMap::new(),
            idle_off: Vec::new(),
            inhibited: HashSet::new(),
            idle_armed: false,
            _global: supported
                .then(|| display.create_global::<JffState, ZwlrOutputPowerManagerV1, ()>(1, ())),
        }
    }
}

impl OutputPower {
    /// Tell every client with a power control for `output` what it is now.
    fn notify(&self, output: &Output, on: bool) {
        for (control, other) in &self.controls {
            if other == output && control.is_alive() {
                control.mode(to_mode(on));
            }
        }
    }

    /// Some monitor waits for input to be switched on again.
    pub fn waits_for_input(&self) -> bool {
        self.wake.is_some()
    }

    /// How long nothing was used on the monitor `name`. Zero for one that is not counted yet.
    fn idle_for(&self, name: &str) -> Duration {
        self.last_input
            .get(name)
            .map_or(Duration::ZERO, Instant::elapsed)
    }

    /// Whether `dpms-timeout` switched `output` off and it has not been switched on since.
    fn is_idle_off(&self, output: &Output) -> bool {
        self.idle_off.iter().any(|(other, _)| other == output)
    }

    /// Whether an inhibitor or a fullscreen window keeps the monitor `name` from `dpms-timeout`.
    pub fn is_held(&self, name: &str) -> bool {
        self.inhibited.contains(name)
    }

    /// Whether no monitor is held awake by an inhibitor or a fullscreen window.
    pub fn inhibited_is_empty(&self) -> bool {
        self.inhibited.is_empty()
    }

    /// The monitors an idle inhibitor keeps awake are now `held`. One that was held and is not
    /// any more counts its idle time again from now.
    pub fn set_inhibited(&mut self, held: HashSet<String>) {
        if held == self.inhibited {
            return;
        }
        let now = Instant::now();
        for name in self.inhibited.difference(&held) {
            self.last_input.insert(name.clone(), now);
        }
        self.inhibited = held;
    }
}

/// `jff msg dpms` and its wake-up. `Ok` has every monitor asked about with its state now, and
/// the names of those that could not be switched.
pub struct DpmsReport {
    pub outputs: Vec<(String, bool)>,
    pub failed: Vec<String>,
}

impl JffState {
    /// `dpms [on|off|toggle|get] [MONITOR]`: `monitor` is one monitor, every monitor without it.
    /// `toggle` switches everything off when any monitor of the choice is on, else everything on.
    /// `Err` is a sentence for the user.
    pub fn dpms(&mut self, op: DpmsOp, monitor: Option<&str>) -> Result<DpmsReport, String> {
        let targets: Vec<Output> = match monitor {
            Some(name) => vec![self
                .outputs
                .iter()
                .find(|output| output.name() == name)
                .cloned()
                .ok_or_else(|| format!("there is no monitor {name:?}"))?],
            None => self.outputs.clone(),
        };
        if targets.is_empty() {
            return Err("there is no monitor".to_string());
        }
        let on = match op {
            DpmsOp::Get => None,
            DpmsOp::On => Some(true),
            DpmsOp::Off => Some(false),
            DpmsOp::Toggle => Some(!targets.iter().any(|output| self.output_powered(output))),
        };
        let mut failed = Vec::new();
        if let Some(on) = on {
            for output in &targets {
                if !self.set_output_power(output, on) {
                    failed.push(output.name());
                    continue;
                }
                self.output_power.notify(output, on);
                self.track_dpms_wake(output, on);
            }
            if failed.len() == targets.len() {
                return Err(format!(
                    "cannot switch {} {}: jff does not drive it directly, another VT is in front or the monitor has no DPMS property",
                    failed.join(", "),
                    if on { "on" } else { "off" },
                ));
            }
            self.queue_redraw_all();
        }
        let outputs = targets
            .iter()
            .map(|output| (output.name(), self.output_powered(output)))
            .collect();
        Ok(DpmsReport { outputs, failed })
    }

    /// Remember a monitor `dpms off` switched off so that input wakes it, forget it once it is on.
    fn track_dpms_wake(&mut self, output: &Output, on: bool) {
        let wake = &mut self.output_power.wake;
        if on {
            if let Some((_, outputs)) = wake.as_mut() {
                outputs.retain(|other| other != output);
                if outputs.is_empty() {
                    *wake = None;
                }
            }
            return;
        }
        let (since, outputs) = wake.get_or_insert_with(|| (Instant::now(), Vec::new()));
        *since = Instant::now();
        if !outputs.contains(output) {
            outputs.push(output.clone());
        }
    }

    /// A real input device was used: the idle time of `dpms-timeout` starts again on the monitor
    /// the input is for, and that monitor is switched on if the timeout had switched it off. The
    /// libinput and winit sources call it, `jff msg`, virtual devices and window streams do not.
    pub fn note_physical_input<B: InputBackend>(&mut self, event: &InputEvent<B>) {
        if matches!(
            event,
            InputEvent::DeviceAdded { .. }
                | InputEvent::DeviceRemoved { .. }
                | InputEvent::Special(_)
        ) {
            return;
        }
        // Nothing to keep track of with the default config.
        if self.config.dpms_timeout().is_none() && self.output_power.idle_off.is_empty() {
            return;
        }
        let wakes = crate::input::wakes_monitors(event);
        if !self.config.dpms_timeout_per_output() {
            // One clock for all: input anywhere keeps every monitor awake and wakes them all.
            let now = Instant::now();
            for output in &self.outputs {
                self.output_power.last_input.insert(output.name(), now);
            }
            if wakes && !self.output_power.idle_off.is_empty() {
                for output in self
                    .output_power
                    .idle_off
                    .iter()
                    .map(|(o, _)| o.clone())
                    .collect::<Vec<_>>()
                {
                    self.wake_idle_output(&output);
                }
            }
            return;
        }
        let Some(output) = self.input_output(event) else {
            return;
        };
        let name = output.name();
        match self.output_power.last_input.get_mut(&name) {
            Some(last) => *last = Instant::now(),
            None => {
                self.output_power.last_input.insert(name, Instant::now());
            }
        }
        if wakes && self.output_power.is_idle_off(&output) {
            self.wake_idle_output(&output);
        }
    }

    /// A gamepad was used (libinput does not see them): idle tools and `dpms-timeout` count it
    /// like any input. A button press also switches on a monitor `dpms-timeout` switched off.
    /// A pad belongs to no monitor, so it is the one of the focused window.
    pub fn note_gamepad_input(&mut self, pressed: bool) {
        self.idle_notifier_state.notify_activity(&self.seat);
        if self.config.dpms_timeout().is_none() && self.output_power.idle_off.is_empty() {
            return;
        }
        let targets: Vec<Output> = if self.config.dpms_timeout_per_output() {
            self.focused_window()
                .and_then(|window| self.window_monitor(&window))
                .or_else(|| self.output_at_pointer())
                .into_iter()
                .collect()
        } else {
            self.outputs.iter().cloned().collect()
        };
        let now = Instant::now();
        for output in targets {
            self.output_power.last_input.insert(output.name(), now);
            if pressed && self.output_power.is_idle_off(&output) {
                self.wake_idle_output(&output);
            }
        }
    }

    /// The monitor an input event is for: the one under the pointer for a mouse, touchpad or pen,
    /// the one a touchscreen is mapped to, and for a key the one the focused window is on (the
    /// one under the pointer when no window has the keyboard).
    fn input_output<B: InputBackend>(&self, event: &InputEvent<B>) -> Option<Output> {
        let touch = |device: String| {
            let names: Vec<String> = self.outputs.iter().map(|output| output.name()).collect();
            let wanted = self.config.input().touch_output_for(&device);
            let index = touch_output_mapped(&names, wanted)?;
            self.outputs.get(index).cloned()
        };
        match event {
            InputEvent::TouchDown { event } => touch(event.device().name()),
            InputEvent::TouchMotion { event } => touch(event.device().name()),
            InputEvent::TouchUp { event } => touch(event.device().name()),
            InputEvent::TouchCancel { event } => touch(event.device().name()),
            InputEvent::TouchFrame { event } => touch(event.device().name()),
            InputEvent::Keyboard { .. } => self
                .focused_window()
                .and_then(|window| self.window_monitor(&window))
                .or_else(|| self.output_at_pointer()),
            _ => self.output_at_pointer(),
        }
    }

    /// Switch on `output`, which `dpms-timeout` switched off. Input right after it went dark
    /// (a touchpad settling, the release of a key) does not count.
    fn wake_idle_output(&mut self, output: &Output) {
        let Some(index) = self
            .output_power
            .idle_off
            .iter()
            .position(|(other, _)| other == output)
        else {
            return;
        };
        if self.output_power.idle_off[index].1.elapsed() < WAKE_GRACE {
            return;
        }
        // already lit by a client or `dpms on`: nothing to switch on
        if self.output_powered(output) {
            self.output_power.idle_off.remove(index);
            return;
        }
        if self.set_output_power(output, true) {
            self.output_power.idle_off.remove(index);
            self.output_power.notify(output, true);
            self.queue_redraw_all();
        } else {
            // keep it for the next input, at most once per WAKE_GRACE
            self.output_power.idle_off[index].1 = Instant::now();
            tracing::warn!(
                "monitor {}: could not be switched on by input, trying again with the next",
                output.name()
            );
        }
    }

    /// Whether `dpms-timeout` may switch `output` off: it is lit, and no shown window that holds
    /// an idle inhibitor is on it. (Virtual monitors have no panel to switch off.)
    fn idle_eligible(&self, output: &Output) -> bool {
        !self.transient_outputs.contains(output)
            && !self.output_power.inhibited.contains(&output.name())
            && !self.output_power.is_idle_off(output)
            && self.output_powered(output)
    }

    /// A monitor `dpms-timeout` switched off that was lit some other way (`dpms on`, a client of
    /// the protocol) is counted again from now, one that is gone is forgotten.
    fn forget_idle_off_lit(&mut self) {
        let now = Instant::now();
        let mut keep = Vec::new();
        let mut lit = Vec::new();
        for (output, since) in std::mem::take(&mut self.output_power.idle_off) {
            if !self.outputs.contains(&output) {
                continue;
            }
            if self.output_powered(&output) {
                lit.push(output.name());
            } else {
                keep.push((output, since));
            }
        }
        self.output_power.idle_off = keep;
        for name in lit {
            self.output_power.last_input.insert(name, now);
        }
    }

    /// Start the timer that switches the monitors off, once per loop pass, cheap when there is
    /// nothing to start. It waits for the monitor that is idle for `dpms-timeout` first.
    pub fn idle_dpms_tick(&mut self) {
        if !self.output_power.idle_off.is_empty() {
            self.forget_idle_off_lit();
        }
        if self.output_power.idle_armed {
            return;
        }
        let Some(timeout) = self.config.dpms_timeout() else {
            self.output_power.last_input.clear();
            return;
        };
        // Count from now for a monitor that just appeared, forget one that is gone.
        let now = Instant::now();
        let outputs = &self.outputs;
        self.output_power
            .last_input
            .retain(|name, _| outputs.iter().any(|output| output.name() == *name));
        for output in &self.outputs {
            let name = output.name();
            self.output_power.last_input.entry(name).or_insert(now);
        }
        let Some(wait) = self
            .outputs
            .iter()
            .filter(|output| self.idle_eligible(output))
            .map(|output| timeout.saturating_sub(self.output_power.idle_for(&output.name())))
            .min()
        else {
            return;
        };
        match self
            .loop_handle
            .insert_source(Timer::from_duration(wait), |_, _, state| {
                state.idle_dpms_fired()
            }) {
            Ok(_) => self.output_power.idle_armed = true,
            Err(err) => tracing::warn!("no idle timer for dpms-timeout: {err}"),
        }
    }

    /// The idle timer went off: switch off the monitors that were idle long enough. The tick
    /// starts the timer again for the others.
    fn idle_dpms_fired(&mut self) -> TimeoutAction {
        crate::zone!("idle_dpms_fired");
        self.output_power.idle_armed = false;
        let Some(timeout) = self.config.dpms_timeout() else {
            return TimeoutAction::Drop;
        };
        let per_output = self.config.dpms_timeout_per_output();
        let eligible: Vec<Output> = self
            .outputs
            .iter()
            .filter(|output| self.idle_eligible(output))
            .cloned()
            .collect();
        let any_due = eligible
            .iter()
            .any(|output| self.output_power.idle_for(&output.name()) >= timeout);
        // Without `dpms-timeout-per-output` the monitors go dark together.
        let due: Vec<Output> = if per_output {
            eligible
                .into_iter()
                .filter(|output| self.output_power.idle_for(&output.name()) >= timeout)
                .collect()
        } else if any_due {
            eligible
        } else {
            Vec::new()
        };
        let mut switched = false;
        for output in due {
            let idle = self.output_power.idle_for(&output.name());
            if self.set_output_power(&output, false) {
                self.output_power.notify(&output, false);
                self.output_power
                    .idle_off
                    .push((output.clone(), Instant::now()));
                tracing::info!(
                    "no input on {} for {}s: monitor switched off",
                    output.name(),
                    idle.as_secs()
                );
                switched = true;
            } else {
                // jff does not drive it, another VT is in front, no DPMS property: try again
                // after another timeout, not on every pass
                tracing::debug!("idle: cannot switch {} off", output.name());
                self.output_power
                    .last_input
                    .insert(output.name(), Instant::now());
            }
        }
        if switched {
            self.queue_redraw_all();
        }
        TimeoutAction::Drop
    }

    /// A key, button, motion or touch: switch on the monitors `dpms off` switched off. Called
    /// for input only while `waits_for_input`.
    pub fn wake_dpms_outputs(&mut self) {
        let Some((since, _)) = &self.output_power.wake else {
            return;
        };
        if since.elapsed() < WAKE_GRACE {
            return;
        }
        let Some((_, outputs)) = self.output_power.wake.take() else {
            return;
        };
        // A monitor that could not be switched on stays on the list, so the next input tries
        // again (at most once per `WAKE_GRACE`: the time restarts, and the log is not flooded
        // by pointer motion). Only a monitor that is gone is forgotten.
        let mut pending = Vec::new();
        for output in outputs {
            if !self.outputs.contains(&output) {
                continue;
            }
            // one a client of the protocol already switched on is nothing to do
            if self.output_powered(&output) {
                continue;
            }
            if self.set_output_power(&output, true) {
                self.output_power.notify(&output, true);
            } else {
                tracing::warn!(
                    "monitor {}: could not be switched on by input, trying again with the next",
                    output.name()
                );
                pending.push(output);
            }
        }
        if !pending.is_empty() {
            self.output_power.wake = Some((Instant::now(), pending));
        }
        self.queue_redraw_all();
    }
}

/// `None` for a control that got `failed` right away.
pub struct PowerData {
    output: Option<Output>,
}

fn to_mode(on: bool) -> Mode {
    if on {
        Mode::On
    } else {
        Mode::Off
    }
}

impl GlobalDispatch<ZwlrOutputPowerManagerV1, ()> for JffState {
    // Sandboxed apps must not see this.
    fn can_view(client: smithay::reexports::wayland_server::Client, _: &()) -> bool {
        !crate::state::is_sandboxed(&client)
    }

    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        _resource: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request else {
            return;
        };
        let output = Output::from_resource(&output);
        let taken = output.as_ref().is_some_and(|output| {
            let controls = &state.output_power.controls;
            controls
                .iter()
                .any(|(c, other)| c.is_alive() && other == output)
        });
        match output.filter(|_| !taken) {
            Some(output) => {
                let control = data_init.init(
                    id,
                    PowerData {
                        output: Some(output.clone()),
                    },
                );
                control.mode(to_mode(state.output_powered(&output)));
                state.output_power.controls.push((control, output));
            }
            None => data_init.init(id, PowerData { output: None }).failed(),
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, PowerData> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        data: &PowerData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        state.redraw_all_after_batch();
        let zwlr_output_power_v1::Request::SetMode { mode } = request else {
            return;
        };
        let Some(output) = &data.output else {
            return;
        };
        let on = match mode {
            WEnum::Value(Mode::On) => true,
            WEnum::Value(Mode::Off) => false,
            _ => {
                resource.post_error(zwlr_output_power_v1::Error::InvalidMode, "unknown mode");
                return;
            }
        };
        if state.set_output_power(output, on) {
            resource.mode(to_mode(on));
        } else {
            resource.failed();
            state
                .output_power
                .controls
                .retain(|(control, _)| control != resource);
        }
    }

    fn destroyed(
        state: &mut JffState,
        _client: ClientId,
        resource: &ZwlrOutputPowerV1,
        _data: &PowerData,
    ) {
        state
            .output_power
            .controls
            .retain(|(control, _)| control != resource);
    }
}
