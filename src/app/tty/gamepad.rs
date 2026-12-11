//! Gamepad activity for idle tools and `dpms-timeout`. libinput skips gamepads and joysticks
//! (games read them straight from evdev), so without this a game played on a pad counted as
//! idle time and the monitors went dark. The pads are opened through the session (read only,
//! never grabbed, so games still get every event) and a button press or a stick or trigger
//! pushed out of its dead zone counts as input.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::Session;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::rustix::fs::OFlags;

use crate::state::JffState;

/// How often `/dev/input` is looked at for a pad that was plugged in.
const RESCAN: Duration = Duration::from_secs(3);
/// A stick or trigger counts as used past this part of its half range from the centre.
const DEAD_ZONE: f32 = 0.25;

const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const BTN_JOYSTICK: usize = 0x120;
const BTN_GAMEPAD: usize = 0x130;

/// `EVIOCGABS(axis)`: the range of an absolute axis (`struct input_absinfo`, 24 bytes).
const fn eviocgabs(axis: u32) -> u32 {
    (2 << 30) | (24 << 16) | (0x45 << 8) | (0x40 + axis)
}

#[repr(C)]
#[derive(Default)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

/// Whether `/dev/input/<name>` has gamepad or joystick buttons, from sysfs (no need to open
/// every input device to ask).
fn is_gamepad(name: &str) -> bool {
    let path = format!("/sys/class/input/{name}/device/capabilities/key");
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    // Words of the key bitmap, the highest first.
    let words: Vec<usize> = text
        .split_whitespace()
        .rev()
        .map(|word| usize::from_str_radix(word, 16).unwrap_or(0))
        .collect();
    let has = |bit: usize| {
        words
            .get(bit / usize::BITS as usize)
            .is_some_and(|word| word & (1 << (bit % usize::BITS as usize)) != 0)
    };
    has(BTN_GAMEPAD) || has(BTN_JOYSTICK)
}

/// The centre and half range of each absolute axis the device has.
fn axes_of(fd: RawFd) -> HashMap<u16, (i32, i32)> {
    let mut axes = HashMap::new();
    for axis in 0u16..0x40 {
        let mut info = AbsInfo::default();
        // SAFETY: `info` is a `struct input_absinfo`, which is what this request fills.
        let rc = unsafe { libc::ioctl(fd, eviocgabs(axis as u32) as _, &mut info as *mut AbsInfo) };
        if rc == 0 && info.maximum > info.minimum {
            let range = (info.maximum - info.minimum) / 2;
            axes.insert(axis, (info.minimum + range, range));
        }
    }
    axes
}

/// Read what the pad has sent. `Ok(None)` is no real use, `Ok(Some(pressed))` is use, with
/// `pressed` when a button went down. `Err` when the device is gone.
fn drain(fd: RawFd, axes: &HashMap<u16, (i32, i32)>) -> Result<Option<bool>, ()> {
    // SAFETY: `input_event` is plain data, all zeros is a valid value.
    let mut buf: [libc::input_event; 32] = unsafe { std::mem::zeroed() };
    let mut used = None;
    loop {
        // SAFETY: the buffer is valid for `size_of_val` bytes.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf)) };
        if n < 0 {
            match io::Error::last_os_error().kind() {
                io::ErrorKind::WouldBlock => break,
                io::ErrorKind::Interrupted => continue,
                _ => return Err(()),
            }
        }
        if n == 0 {
            return Err(());
        }
        let count = n as usize / std::mem::size_of::<libc::input_event>();
        for event in &buf[..count] {
            match event.type_ {
                EV_KEY if event.value == 1 => used = Some(true),
                EV_ABS => {
                    if let Some(&(centre, range)) = axes.get(&event.code) {
                        let off = (event.value - centre).abs() as f32;
                        if off > range as f32 * DEAD_ZONE && used.is_none() {
                            used = Some(false);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(used)
}

/// Watch every gamepad on the seat, now and as they are plugged in.
pub(super) fn start(handle: &LoopHandle<'static, JffState>, session: LibSeatSession) {
    let open: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let loop_handle = handle.clone();
    let mut session = session;
    let timer = Timer::immediate();
    if let Err(err) = handle.insert_source(timer, move |_, _, _| {
        let Ok(entries) = std::fs::read_dir("/dev/input") else {
            return TimeoutAction::ToDuration(RESCAN);
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("event") || open.borrow().contains(&name) || !is_gamepad(&name) {
                continue;
            }
            let path: PathBuf = entry.path();
            let Ok(fd) = session.open(
                &path,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            ) else {
                continue;
            };
            let axes = axes_of(fd.as_raw_fd());
            let known = open.clone();
            let id = name.clone();
            let source = Generic::new(fd, Interest::READ, Mode::Level);
            let inserted = loop_handle.insert_source(source, move |_, fd, state| {
                match drain(fd.as_raw_fd(), &axes) {
                    Ok(used) => {
                        if let Some(pressed) = used {
                            state.note_gamepad_input(pressed);
                        }
                        Ok(PostAction::Continue)
                    }
                    Err(()) => {
                        known.borrow_mut().remove(&id);
                        Ok(PostAction::Remove)
                    }
                }
            });
            match inserted {
                Ok(_) => {
                    tracing::info!("watching gamepad {path:?} for idle time");
                    open.borrow_mut().insert(name);
                }
                Err(err) => tracing::warn!("gamepad {path:?} is not watched: {}", err.error),
            }
        }
        TimeoutAction::ToDuration(RESCAN)
    }) {
        tracing::warn!("no gamepad watch for idle time: {}", err.error);
    }
}
