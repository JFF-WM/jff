//! Watches the main loop from a thread of its own. When the loop stops answering, what the main
//! thread is doing goes to `freeze.log`, next to `panic.log`. With `end-session-on-deadlock` jff
//! aborts when the main thread waits for a lock nobody will give back, and `supervise` starts it
//! again.
//!
//! Only that ends it. A slow disk, a GPU reset, heavy swapping or a busy loop can also hold the
//! loop up and then be over: the main thread is not in a futex wait then, or its counters move.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use smithay::reexports::calloop::ping::make_ping;
use smithay::reexports::calloop::LoopHandle;

use crate::state::JffState;

/// Time between two questions to a loop that answers.
const REST: Duration = Duration::from_secs(5);
/// Time between two looks at a loop that has not answered. Slept, not read off a clock: a
/// suspend or a debugger stops this thread along with the main one.
const TICK: Duration = Duration::from_secs(1);
/// Looks without an answer before it is written down.
const REPORT_AFTER: u32 = 5;
/// Looks in a row that must find the main thread in the same lock before the session ends.
const END_AFTER: u32 = 10;

static ANSWERED: AtomicU64 = AtomicU64::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static MAY_END: AtomicBool = AtomicBool::new(false);
static LOG: OnceLock<PathBuf> = OnceLock::new();

/// What `/proc` says about a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// `R` running, `S` sleeping, `D` in the kernel...
    pub state: String,
    /// CPU time used, in clock ticks.
    pub cpu: u64,
    /// Times it was put to sleep or taken off the CPU.
    pub switches: u64,
    /// The system call it is in, with its arguments. Empty when it can't be read.
    pub syscall: String,
}

impl Sample {
    fn of(tid: i32) -> Self {
        let read = |file: &str| {
            std::fs::read_to_string(format!("/proc/self/task/{tid}/{file}")).unwrap_or_default()
        };
        Self::parse(&read("stat"), &read("status"), &read("syscall"))
    }

    pub fn parse(stat: &str, status: &str, syscall: &str) -> Self {
        // The name in the second field may hold spaces and brackets.
        let after_name = stat.rsplit_once(')').map_or("", |(_, rest)| rest);
        let fields: Vec<&str> = after_name.split_whitespace().collect();
        let number = |at: usize| fields.get(at).and_then(|f| f.parse().ok()).unwrap_or(0u64);
        let switches = status
            .lines()
            .filter(|line| line.contains("ctxt_switches"))
            .filter_map(|line| line.split_whitespace().last()?.parse::<u64>().ok())
            .sum();
        Self {
            state: fields.first().unwrap_or(&"").to_string(),
            cpu: number(11) + number(12),
            switches,
            syscall: syscall.trim().to_string(),
        }
    }

    /// Asleep in the wait of a lock.
    pub fn waits_for_lock(&self) -> bool {
        self.state == "S"
            && self.syscall.split_whitespace().next() == Some(&libc::SYS_futex.to_string())
    }
}

/// Counts the looks in a row that found the thread in one and the same lock wait.
#[derive(Default)]
pub struct LockWait {
    last: Option<Sample>,
    looks: u32,
}

impl LockWait {
    pub fn look(&mut self, sample: Sample) -> u32 {
        self.looks = if !sample.waits_for_lock() {
            0
        } else if self.last.as_ref() == Some(&sample) {
            self.looks + 1
        } else {
            1
        };
        self.last = Some(sample);
        self.looks
    }
}

/// Ends the watch when dropped, so a slow shutdown is not taken for a hang.
pub struct Watch(());

impl Drop for Watch {
    fn drop(&mut self) {
        STOP.store(true, Ordering::Relaxed);
    }
}

/// Start watching the loop of the calling thread, the main one.
pub fn start(handle: &LoopHandle<'static, JffState>) -> Option<Watch> {
    if let Some(path) = crate::desk::session_store::state_file("freeze.log") {
        let _ = LOG.set(path);
    }
    let (ping, source) = match make_ping() {
        Ok(pair) => pair,
        Err(err) => {
            tracing::warn!("no watchdog: {err}");
            return None;
        }
    };
    let inserted = handle.insert_source(source, |_, _, state| {
        MAY_END.store(state.config.end_session_on_deadlock(), Ordering::Relaxed);
        ANSWERED.fetch_add(1, Ordering::Relaxed);
    });
    if inserted.is_err() {
        return None;
    }
    install_backtrace_signal();
    let main = std::process::id() as i32;
    let spawned = std::thread::Builder::new()
        .name("jff-watchdog".to_string())
        .spawn(move || {
            while !STOP.load(Ordering::Relaxed) {
                let before = ANSWERED.load(Ordering::Relaxed);
                ping.ping();
                std::thread::sleep(TICK);
                if ANSWERED.load(Ordering::Relaxed) == before {
                    wait_out(main, before);
                }
                std::thread::sleep(REST);
            }
        });
    match spawned {
        Ok(_) => Some(Watch(())),
        Err(err) => {
            tracing::warn!("no watchdog: {err}");
            None
        }
    }
}

/// The loop did not answer: look at it until it does. Nothing is logged through `tracing` in
/// here, the main thread may be the one that holds its lock.
fn wait_out(main: i32, before: u64) {
    let mut lock = LockWait::default();
    let mut looks = 1;
    while ANSWERED.load(Ordering::Relaxed) == before && !STOP.load(Ordering::Relaxed) {
        let sample = Sample::of(main);
        if looks == REPORT_AFTER {
            note(&format!("the main loop does not answer: {sample:?}"));
            // The signal cuts a system call short, which only a lock wait is sure to survive.
            if sample.waits_for_lock() {
                // SAFETY: a thread of this process, and the handler is installed.
                unsafe { libc::syscall(libc::SYS_tgkill, main, main, backtrace_signal()) };
            }
        }
        if lock.look(sample) >= END_AFTER && looks > REPORT_AFTER && MAY_END.load(Ordering::Relaxed)
        {
            note("the main thread waits for a lock nobody gives back, aborting");
            // Leaves a core dump where the system keeps them.
            std::process::abort();
        }
        looks += 1;
        std::thread::sleep(TICK);
    }
    if looks > REPORT_AFTER && !STOP.load(Ordering::Relaxed) {
        note(&format!("the main loop answers again after {looks} s"));
        tracing::warn!("the main loop stood still for {looks} s, see freeze.log");
    }
}

/// Add a line to `freeze.log`.
fn note(text: &str) {
    let Some(path) = LOG.get() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = format!(
        "{} {} {text}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        env!("JFF_REV"),
    );
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
}

fn backtrace_signal() -> i32 {
    libc::SIGRTMIN() + 7
}

/// Runs on the main thread while it is stuck. It allocates, which a signal handler should not:
/// at worst it gets stuck too, in a thread that already is.
extern "C" fn write_backtrace(_: i32) {
    // SAFETY: reads and restores this thread's errno.
    let errno = unsafe { *libc::__errno_location() };
    note(&format!(
        "backtrace of the main thread:\n{}",
        std::backtrace::Backtrace::force_capture()
    ));
    unsafe { *libc::__errno_location() = errno };
}

fn install_backtrace_signal() {
    // SAFETY: a zeroed sigaction is valid, and the handler has the signature it asks for.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = write_backtrace as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(backtrace_signal(), &action, std::ptr::null_mut());
    }
}
