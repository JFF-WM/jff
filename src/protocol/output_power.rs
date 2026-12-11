//! wlr-output-power-management-v1: lets wlopm and idle daemons switch a monitor on and off.
//! The hardware side is `JffState::set_output_power` in `app/tty`. `jff msg dpms` (`dpms` here)
//! switches monitors the same way, and tells the clients that hold a power control about it.

use std::time::{Duration, Instant};

use smithay::backend::input::{InputBackend, InputEvent};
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
    /// When a real input device (not `jff msg`, not a virtual device) was last used.
    last_input: Instant,
    /// The timer that switches the monitors off after `dpms-timeout` is running.
    idle_armed: bool,
    /// The monitors were switched off for being idle (or that was tried): nothing more until input.
    idle_fired: bool,
    _global: Option<GlobalId>,
}

impl OutputPower {
    /// Without `supported` (winit) there is no global, so clients see no support.
    pub fn new(display: &DisplayHandle, supported: bool) -> Self {
        Self {
            controls: Vec::new(),
            wake: None,
            last_input: Instant::now(),
            idle_armed: false,
            idle_fired: false,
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

    /// A real input device was used: the idle time of `dpms-timeout` starts again. The libinput
    /// and winit sources call it, `jff msg`, virtual devices and window streams do not.
    pub fn note_physical_input<B: InputBackend>(&mut self, event: &InputEvent<B>) {
        if matches!(
            event,
            InputEvent::DeviceAdded { .. }
                | InputEvent::DeviceRemoved { .. }
                | InputEvent::Special(_)
        ) {
            return;
        }
        self.output_power.last_input = Instant::now();
        self.output_power.idle_fired = false;
    }

    /// Count the idle time of `dpms-timeout` from now (an idle inhibitor let go).
    pub fn restart_idle_dpms(&mut self) {
        self.output_power.last_input = Instant::now();
        self.output_power.idle_fired = false;
    }

    /// Start the timer that switches the monitors off, once per loop pass, cheap when there is
    /// nothing to start. It stays off while an inhibitor holds, and after it fired until input.
    pub fn idle_dpms_tick(&mut self) {
        if self.config.dpms_timeout().is_none() || self.output_power.idle_armed {
            return;
        }
        if self.output_power.idle_fired {
            // Still dark. Lit again by `dpms on` or a client: the idle time counts from now.
            if !self
                .outputs
                .iter()
                .any(|output| self.output_powered(output))
            {
                return;
            }
            self.restart_idle_dpms();
        }
        if self.idle_inhibited {
            return;
        }
        let Some(timeout) = self.config.dpms_timeout() else {
            return;
        };
        let wait = timeout.saturating_sub(self.output_power.last_input.elapsed());
        match self
            .loop_handle
            .insert_source(Timer::from_duration(wait), |_, _, state| {
                state.idle_dpms_fired()
            }) {
            Ok(_) => self.output_power.idle_armed = true,
            Err(err) => tracing::warn!("no idle timer for dpms-timeout: {err}"),
        }
    }

    /// The idle timer went off: switch the monitors off when it has been long enough, wait for
    /// the rest when input came meanwhile.
    fn idle_dpms_fired(&mut self) -> TimeoutAction {
        let timeout = match self.config.dpms_timeout() {
            Some(timeout) if !self.idle_inhibited => timeout,
            // Not wanted any more, or an inhibitor holds: the tick starts it again when it can.
            _ => {
                self.output_power.idle_armed = false;
                return TimeoutAction::Drop;
            }
        };
        let idle = self.output_power.last_input.elapsed();
        if idle < timeout {
            return TimeoutAction::ToDuration(timeout - idle);
        }
        self.output_power.idle_armed = false;
        self.output_power.idle_fired = true;
        if self
            .outputs
            .iter()
            .any(|output| self.output_powered(output))
        {
            match self.dpms(DpmsOp::Off, None) {
                Ok(_) => tracing::info!("no input for {}s: monitors switched off", idle.as_secs()),
                Err(err) => tracing::debug!("idle: {err}"),
            }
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
        for output in outputs {
            // one a client of the protocol already switched on is nothing to do
            if !self.output_powered(&output) && self.set_output_power(&output, true) {
                self.output_power.notify(&output, true);
            }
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
