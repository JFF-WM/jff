//! Brightness keys: the backlight of the built-in panel.
//!
//! The kernel lists a laptop's panel under `/sys/class/backlight/`. jff writes `brightness`
//! there when the session user may (a udev rule or the `video` group), and otherwise asks
//! logind through `busctl`, which lets the active session set it without any privilege. That
//! starts a process, so it runs on a worker thread (presses that pile up are folded into the
//! last level) and the next press starts from the level on its way, not the one sysfs still
//! shows. The maths of a step and the choice of device are the pure [`crate::primitives::brightness`].
//!
//! External monitors have no backlight device. When the machine has none, jff drives the
//! monitor under the pointer over DDC/CI with `ddcutil` (VCP feature 0x10) instead. That is slow
//! (a call takes a fraction of a second to seconds), so it runs on one worker thread that
//! answers on a calloop channel, and presses that pile up while it works are folded into one
//! write. The monitor is found by matching its DRM connector in `ddcutil detect` with the
//! output's name.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

use smithay::reexports::calloop::channel::{channel, Event, Sender as LoopSender};

use crate::primitives::brightness::{self, Direction};
use crate::state::JffState;

/// Where the kernel lists backlight devices.
const BACKLIGHT_DIR: &str = "/sys/class/backlight";

/// The panel's backlight, and what it can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backlight {
    /// The device's name under [`BACKLIGHT_DIR`] (`intel_backlight`).
    pub name: String,
    /// The highest raw level.
    pub max: u32,
    /// The raw level now.
    pub current: u32,
}

impl Backlight {
    /// The level now, in percent of the range.
    pub fn percent(&self) -> u32 {
        brightness::percent(self.current, self.max)
    }
}

/// The workers' way in, started on the first use.
#[derive(Default)]
pub struct Brightness {
    jobs: Option<mpsc::Sender<Job>>,
    /// The backlight worker, for when sysfs is not writable.
    logind: Option<mpsc::Sender<(String, u32)>>,
    /// The level last asked of the backlight worker, until it reports. The next key press
    /// starts from it, as sysfs still shows the old level.
    pending: Option<(String, u32)>,
    /// The percent every monitor was last found at over DDC/CI, by output name.
    known: HashMap<String, u32>,
}

/// What the backlight worker did.
struct Written {
    name: String,
    level: u32,
    result: Result<(), String>,
}

/// One request for the DDC worker.
struct Job {
    /// The output whose monitor to change.
    output: String,
    /// `None` only reads the level.
    change: Option<Change>,
    /// Show the new level in a toast. Only for the keys, a client has its own slider.
    toast: bool,
}

/// What the DDC worker did.
struct Reading {
    output: String,
    percent: u32,
    toast: bool,
}

/// What a request came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Done now: the panel's backlight as it is.
    Done(Backlight),
    /// Handed to the DDC worker for this output, last found at this percent.
    Queued(String, Option<u32>),
}

/// A change asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// One step of this many percent.
    Step(Direction, u32),
    /// This many percent of the range.
    Set(u32),
}

fn read_number(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The device to drive, or an error sentence for a toast when the machine has none.
pub fn find() -> Result<Backlight, String> {
    let entries = fs::read_dir(BACKLIGHT_DIR)
        .map_err(|_| "this machine has no backlight to control".to_string())?;
    let found: Vec<(PathBuf, String, u32)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let kind = fs::read_to_string(path.join("type")).ok()?;
            let max = read_number(&path.join("max_brightness"))?;
            Some((path, kind.trim().to_owned(), max))
        })
        .collect();
    let index = brightness::pick_device(found.iter().map(|(_, kind, max)| (kind.as_str(), *max)))
        .ok_or_else(|| "this machine has no backlight to control".to_string())?;
    let (path, _, max) = &found[index];
    let current = read_number(&path.join("brightness"))
        .ok_or_else(|| "could not read the backlight level".to_string())?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Backlight {
        name,
        max: *max,
        current,
    })
}

/// Write `level` straight to sysfs. False when the session user may not.
fn write_sysfs(name: &str, level: u32) -> bool {
    let path = Path::new(BACKLIGHT_DIR).join(name).join("brightness");
    fs::write(&path, level.to_string()).is_ok()
}

/// Write `level` to the device through logind. Starts a process and waits for it, so it runs
/// on the backlight worker, never on the event loop.
fn write_logind(name: &str, level: u32) -> Result<(), String> {
    let status = Command::new("busctl")
        .args([
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            "backlight",
            name,
            &level.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("could not ask logind to set the backlight: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("neither sysfs nor logind let jff set the backlight".to_string())
    }
}

/// The backlight worker: writes through logind one at a time. Writes that piled up while one
/// ran are folded into the last level asked for, so a held key does not queue up a process per
/// repeat.
fn logind_worker(jobs: mpsc::Receiver<(String, u32)>, done: LoopSender<Written>) {
    loop {
        let Ok(mut latest) = jobs.recv() else {
            return;
        };
        while let Ok(next) = jobs.try_recv() {
            latest = next;
        }
        let (name, level) = latest;
        let result = write_logind(&name, level);
        let written = Written {
            name,
            level,
            result,
        };
        if done.send(written).is_err() {
            return;
        }
    }
}

/// Run `ddcutil` with `args` and give its output.
fn ddcutil(args: &[&str]) -> Result<String, String> {
    let output = Command::new("ddcutil")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => "ddcutil is not installed".to_string(),
            _ => format!("could not run ddcutil: {err}"),
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err("ddcutil failed (is i2c-dev loaded and /dev/i2c-* readable?)".to_string())
    }
}

/// Carry out `changes` on the monitor of `output`, reading the level once and writing once.
fn run_ddc(
    displays: &mut Vec<(String, u32)>,
    output: &str,
    changes: &[Change],
    toast: bool,
) -> Result<Reading, String> {
    let mut bus = brightness::pick_display(displays, output);
    if bus.is_none() {
        *displays = brightness::parse_detect(&ddcutil(&["detect"])?);
        bus = brightness::pick_display(displays, output);
    }
    let bus = bus
        .ok_or_else(|| format!("no monitor on {output} answers DDC/CI"))?
        .to_string();
    let reply = ddcutil(&["--bus", &bus, "--brief", "getvcp", "10"])?;
    let (start, max) = brightness::parse_vcp_brief(&reply)
        .ok_or_else(|| format!("{output} did not report its brightness"))?;
    let mut level = start;
    for change in changes {
        level = match *change {
            Change::Step(direction, step) => brightness::stepped(level, max, direction, step),
            Change::Set(percent) => brightness::level_for(percent, max),
        };
    }
    if level != start {
        ddcutil(&[
            "--bus",
            &bus,
            "--noverify",
            "setvcp",
            "10",
            &level.to_string(),
        ])?;
    }
    Ok(Reading {
        output: output.to_owned(),
        percent: brightness::percent(level, max),
        toast,
    })
}

/// The DDC worker: one request at a time, so two `ddcutil` never talk to the same bus. Requests
/// for the same output that arrived while one ran are folded into the next.
fn ddc_worker(jobs: mpsc::Receiver<Job>, done: LoopSender<Result<Reading, String>>) {
    let mut displays: Vec<(String, u32)> = Vec::new();
    let mut waiting: Option<Job> = None;
    loop {
        let first = match waiting.take() {
            Some(job) => job,
            None => match jobs.recv() {
                Ok(job) => job,
                Err(_) => return,
            },
        };
        let mut changes: Vec<Change> = first.change.into_iter().collect();
        let mut toast = first.toast;
        while let Ok(next) = jobs.try_recv() {
            if next.output == first.output {
                changes.extend(next.change);
                toast |= next.toast;
            } else {
                waiting = Some(next);
                break;
            }
        }
        if done
            .send(run_ddc(&mut displays, &first.output, &changes, toast))
            .is_err()
        {
            return;
        }
    }
}

impl JffState {
    /// Change (or with `None`, read) the brightness: the panel's backlight now, else the monitor
    /// under the pointer (or `monitor`, an output name) through the DDC worker, which shows the
    /// new level in a toast with `toast`.
    pub fn brightness_change(
        &mut self,
        change: Option<Change>,
        monitor: Option<String>,
        toast: bool,
    ) -> Result<Outcome, String> {
        match find() {
            Ok(device) => {
                let device = self.with_pending(device);
                match change {
                    Some(change) => self.apply_backlight(device, change),
                    None => Ok(device),
                }
                .map(Outcome::Done)
            }
            Err(_) => {
                let output = self.ddc_queue(change, monitor, toast)?;
                let known = self.brightness.known.get(&output).copied();
                Ok(Outcome::Queued(output, known))
            }
        }
    }

    /// `device` at the level a write still on its way will leave it at.
    fn with_pending(&self, mut device: Backlight) -> Backlight {
        if let Some((name, level)) = &self.brightness.pending {
            if *name == device.name {
                device.current = *level;
            }
        }
        device
    }

    /// Apply `change` to the panel's backlight and return it as it will be.
    fn apply_backlight(
        &mut self,
        mut device: Backlight,
        change: Change,
    ) -> Result<Backlight, String> {
        let target = match change {
            Change::Step(direction, step) => {
                brightness::stepped(device.current, device.max, direction, step)
            }
            Change::Set(percent) => brightness::level_for(percent, device.max),
        };
        if target != device.current {
            self.write_backlight(&device.name, target)?;
            device.current = target;
        }
        Ok(device)
    }

    /// Write `level`: straight to sysfs when the user may, else hand it to the backlight worker
    /// (logind), which answers when it is done.
    fn write_backlight(&mut self, name: &str, level: u32) -> Result<(), String> {
        if write_sysfs(name, level) {
            self.brightness.pending = None;
            return Ok(());
        }
        if self.brightness.logind.is_none() {
            let (done, results) = channel::<Written>();
            self.loop_handle
                .insert_source(results, |event, _, state| {
                    if let Event::Msg(written) = event {
                        state.backlight_written(written);
                    }
                })
                .map_err(|err| format!("no event source for the backlight: {err}"))?;
            let (jobs, queue) = mpsc::channel();
            std::thread::Builder::new()
                .name("jff-backlight".into())
                .spawn(move || logind_worker(queue, done))
                .map_err(|err| format!("could not start the backlight worker: {err}"))?;
            self.brightness.logind = Some(jobs);
        }
        let jobs = self
            .brightness
            .logind
            .as_ref()
            .ok_or_else(|| "the backlight worker is not running".to_string())?;
        jobs.send((name.to_owned(), level))
            .map_err(|_| "the backlight worker stopped".to_string())?;
        self.brightness.pending = Some((name.to_owned(), level));
        Ok(())
    }

    /// The backlight worker wrote a level, or could not.
    fn backlight_written(&mut self, written: Written) {
        // A newer request may be on its way already: only the last one ends the wait.
        if self.brightness.pending == Some((written.name, written.level)) {
            self.brightness.pending = None;
        }
        if let Err(why) = written.result {
            self.brightness.pending = None;
            self.show_error("Brightness", &why);
        }
    }

    /// Change the brightness and show the new level in a toast. For key bindings.
    pub fn brightness_bind(&mut self, change: Change) {
        match self.brightness_change(Some(change), None, true) {
            Ok(Outcome::Done(device)) => {
                self.show_info("Brightness", &format!("{}%", device.percent()));
            }
            Ok(Outcome::Queued(..)) => {}
            Err(why) => self.show_error("Brightness", &why),
        }
    }

    /// Hand a request for `monitor`, else the monitor under the pointer, to the DDC worker.
    fn ddc_queue(
        &mut self,
        change: Option<Change>,
        monitor: Option<String>,
        toast: bool,
    ) -> Result<String, String> {
        let output = match monitor {
            Some(name) => self
                .outputs
                .iter()
                .map(|output| output.name())
                .find(|known| *known == name)
                .ok_or_else(|| format!("no monitor named {name:?}"))?,
            None => self
                .output_at_pointer()
                .map(|output| output.name())
                .ok_or_else(|| "no monitor to set the brightness of".to_string())?,
        };
        if self.brightness.jobs.is_none() {
            let (done, results) = channel::<Result<Reading, String>>();
            self.loop_handle
                .insert_source(results, |event, _, state| {
                    if let Event::Msg(result) = event {
                        state.brightness_done(result);
                    }
                })
                .map_err(|err| format!("no event source for DDC/CI: {err}"))?;
            let (jobs, queue) = mpsc::channel();
            std::thread::Builder::new()
                .name("jff-ddc".into())
                .spawn(move || ddc_worker(queue, done))
                .map_err(|err| format!("could not start the DDC/CI worker: {err}"))?;
            self.brightness.jobs = Some(jobs);
        }
        let jobs = self
            .brightness
            .jobs
            .as_ref()
            .ok_or_else(|| "the DDC/CI worker is not running".to_string())?;
        jobs.send(Job {
            output: output.clone(),
            change,
            toast,
        })
        .map_err(|_| "the DDC/CI worker stopped".to_string())?;
        Ok(output)
    }

    /// The DDC worker is done with a request: say where the monitor is now when a key asked for
    /// it, and why not whoever asked.
    fn brightness_done(&mut self, result: Result<Reading, String>) {
        match result {
            Ok(reading) => {
                if reading.toast {
                    self.show_info(
                        "Brightness",
                        &format!("{}: {}%", reading.output, reading.percent),
                    );
                }
                self.brightness
                    .known
                    .insert(reading.output, reading.percent);
            }
            Err(why) => self.show_error("Brightness", &why),
        }
    }
}
