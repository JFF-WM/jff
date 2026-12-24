//! jff on a monitor runs as two processes: one that only waits, and the compositor. When the
//! compositor crashes the first one starts it again, the apps with `keep-alive` come back to
//! the new one and `restore-apps` does the rest.
//!
//! A session that was locked is not started again, nobody would have locked the new one: it
//! ends, like it did without this.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

/// Tells the compositor process that it is one, and where its [`OPEN`] file is.
const CHILD_ENV: &str = "JFF_SUPERVISED";
/// As [`CHILD_ENV`], for one that was started after a crash.
const AGAIN_ENV: &str = "JFF_STARTED_AGAIN";
/// More crashes than this within [`CRASH_SPAN`] end the session.
const MAX_CRASHES: usize = 2;
const CRASH_SPAN: Duration = Duration::from_secs(60);
/// A new compositor that gives up this early may only have been too fast for the old one's
/// monitors to be free.
const EARLY: Duration = Duration::from_secs(5);
/// The exit code of a Rust process that panicked.
const PANICKED: i32 = 101;

/// The file that is there while the session is not locked. Gone counts as locked.
static OPEN: OnceLock<PathBuf> = OnceLock::new();

/// Whether this process should only start the compositor and watch it: on a monitor, unless
/// `JFF_SUPERVISE` says otherwise.
pub fn wanted() -> bool {
    if std::env::var_os(CHILD_ENV).is_some() || runtime_dir().is_none() {
        return false;
    }
    match std::env::var("JFF_SUPERVISE").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => !super::uses_winit(),
    }
}

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

/// In the compositor process, before it starts a thread: whether it was started after a crash.
/// Takes the variables out of the environment, a jff started from an app is not this one.
pub fn adopt() -> bool {
    let Some(open) = std::env::var_os(CHILD_ENV) else {
        return false;
    };
    let again = std::env::var_os(AGAIN_ENV).is_some();
    std::env::remove_var(CHILD_ENV);
    std::env::remove_var(AGAIN_ENV);
    let _ = OPEN.set(open.into());
    // It must not outlive the process the login manager knows.
    if let Err(err) = rustix::process::set_parent_process_death_signal(Some(Signal::TERM)) {
        eprintln!("jff: cannot follow the process that started it: {err}");
    }
    again
}

/// The session was locked or unlocked.
pub fn note_locked(locked: bool) {
    let Some(open) = OPEN.get() else { return };
    let result = if locked {
        std::fs::remove_file(open)
    } else {
        std::fs::write(open, "")
    };
    if let Err(err) = result {
        tracing::warn!("{}: {err}, a crash will end the session", open.display());
    }
}

/// Start the compositor and start it again when it crashes. Returns the exit code.
pub fn run(args: &[String]) -> anyhow::Result<i32> {
    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP, SIGCHLD])?;
    // Asked now: an update may replace the file later, and then the new one is started.
    let exe = std::env::current_exe()?;
    let dir = runtime_dir().unwrap_or_default();
    let open = dir.join(format!("jff-unlocked.{}", std::process::id()));
    let mut crashes: Vec<Instant> = Vec::new();
    let mut again = false;
    let code = loop {
        std::fs::write(&open, "")?;
        let started = Instant::now();
        let mut child = start(&exe, &open, if again { &[] } else { args }, again)?;
        let (status, told_to_stop) = wait(&mut child, &mut signals)?;
        let crash = crashed(status, again && started.elapsed() < EARLY);
        let code = status.code().or(status.signal().map(|s| 128 + s));
        let code = code.unwrap_or(1);
        if !crash || told_to_stop {
            break code;
        }
        if !open.exists() {
            eprintln!("jff: crashed ({status}) while the session was locked, it ends");
            break code;
        }
        crashes.retain(|at| at.elapsed() < CRASH_SPAN);
        crashes.push(Instant::now());
        if crashes.len() > MAX_CRASHES {
            eprintln!("jff: crashed ({status}) too often, the session ends");
            break code;
        }
        eprintln!("jff: crashed ({status}), starting it again");
        again = true;
        // The kernel and the seat manager let go of the monitors and the keyboard meanwhile.
        std::thread::sleep(Duration::from_millis(300));
    };
    let _ = std::fs::remove_file(&open);
    Ok(code)
}

fn start(exe: &Path, open: &Path, args: &[String], again: bool) -> std::io::Result<Child> {
    let mut command = Command::new(if exe.exists() {
        exe
    } else {
        Path::new("/proc/self/exe")
    });
    command.args(args).env(CHILD_ENV, open);
    if again {
        command.env(AGAIN_ENV, "1");
    }
    command.spawn()
}

/// Wait for `child`, handing on what this process is told. Also returns whether that was to
/// stop.
fn wait(child: &mut Child, signals: &mut Signals) -> std::io::Result<(ExitStatus, bool)> {
    let mut told_to_stop = false;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status, told_to_stop));
        }
        for signal in signals.wait() {
            let signal = match signal {
                SIGTERM => Signal::TERM,
                SIGINT => Signal::INT,
                SIGHUP => Signal::HUP,
                _ => continue,
            };
            told_to_stop = true;
            // Not waited for yet, so the pid is still its own.
            if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
                let _ = rustix::process::kill_process(pid, signal);
            }
        }
    }
}

/// Whether `status` is that of a compositor that died, not of one that ended. `early`: a new
/// one that did not get going counts too.
pub fn crashed(status: ExitStatus, early: bool) -> bool {
    match (status.signal(), status.code()) {
        (Some(signal), _) => ![SIGTERM, SIGINT, SIGHUP].contains(&signal),
        (None, Some(PANICKED)) => true,
        (None, Some(code)) => early && code != 0,
        (None, None) => false,
    }
}
