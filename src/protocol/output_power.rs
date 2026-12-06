//! wlr-output-power-management-v1: lets wlopm and idle daemons switch a monitor on and off.
//! The hardware side is `JffState::set_output_power` in `app/tty`. `jff msg dpms` (`dpms` here)
//! switches monitors the same way, and tells the clients that hold a power control about it.

use std::time::{Duration, Instant};

use smithay::output::Output;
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
    _global: Option<GlobalId>,
}

impl OutputPower {
    /// Without `supported` (winit) there is no global, so clients see no support.
    pub fn new(display: &DisplayHandle, supported: bool) -> Self {
        Self {
            controls: Vec::new(),
            wake: None,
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
