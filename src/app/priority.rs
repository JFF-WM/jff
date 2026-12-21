//! Raises jff's scheduling priority so a heavy job (a build, say) doesn't make it stutter.
//! Real-time first, then a low nice value, directly or through rtkit. Children of jff start
//! at normal priority again. `JFF_NO_PRIORITY=1` turns it off. Call `raise` before any thread
//! starts and `raise_threads` once the renderer is up: the kernel resets the policy of every
//! new thread, so the ones the GL driver started need it set again.

use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `SCHED_RR`, set by jff.
    Realtime(i32),
    /// `SCHED_RR`, granted by rtkit.
    RealtimeViaRtkit(i32),
    /// Nice value set by jff.
    Nice(i32),
    /// Nice value granted by rtkit.
    NiceViaRtkit(i32),
    /// Everything was refused.
    Unchanged,
    /// `JFF_NO_PRIORITY` is set.
    Disabled,
}

static OUTCOME: OnceLock<Outcome> = OnceLock::new();

pub fn raise() -> Outcome {
    let outcome = try_raise();
    let _ = OUTCOME.set(outcome);
    outcome
}

fn try_raise() -> Outcome {
    if std::env::var_os("JFF_NO_PRIORITY").is_some_and(|v| v != "0") {
        return Outcome::Disabled;
    }
    let tid = thread_id();
    if let Some(priority) = realtime(0) {
        return Outcome::Realtime(priority);
    }
    if let Some(priority) = rtkit_realtime(tid) {
        return Outcome::RealtimeViaRtkit(priority);
    }
    if let Some(nice) = nice(0) {
        return Outcome::Nice(nice);
    }
    if let Some(nice) = rtkit_nice(tid) {
        return Outcome::NiceViaRtkit(nice);
    }
    Outcome::Unchanged
}

pub fn log(outcome: Outcome) {
    match outcome {
        Outcome::Realtime(p) => tracing::info!("priority: real-time (SCHED_RR {p})"),
        Outcome::RealtimeViaRtkit(p) => {
            tracing::info!("priority: real-time (SCHED_RR {p}, through rtkit)")
        }
        Outcome::Nice(n) => tracing::info!("priority: nice {n}"),
        Outcome::NiceViaRtkit(n) => tracing::info!("priority: nice {n} (through rtkit)"),
        Outcome::Disabled => tracing::info!("priority: left alone (JFF_NO_PRIORITY)"),
        Outcome::Unchanged => tracing::warn!(
            "priority: could not be raised, so a heavy job (a build, say) can make jff stutter. \
             Let it: install rtkit, or give your user `- rtprio 99` and `- nice -20` in \
             /etc/security/limits.d/, or `sudo setcap cap_sys_nice+ep` on the jff binary"
        ),
    }
}

/// Gives the threads that exist now, the GL driver's workers mostly, the priority `raise` got.
/// The disk cache writer stays as it is, it is meant to be last in line.
pub fn raise_threads() {
    let Some(outcome) = OUTCOME.get().copied() else {
        return;
    };
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    let main = std::process::id() as i64;
    for task in tasks.flatten() {
        let Some(tid) = task
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i64>().ok())
        else {
            continue;
        };
        let name = std::fs::read_to_string(task.path().join("comm")).unwrap_or_default();
        if tid == main || name.starts_with("jff:disk") {
            continue;
        }
        match outcome {
            Outcome::Realtime(priority) => {
                set_realtime(tid as i32, priority);
            }
            Outcome::Nice(n) => {
                if set_nice(tid as i32, n) {
                    children_start_normal(tid as i32);
                }
            }
            Outcome::RealtimeViaRtkit(priority) => {
                rtkit(
                    "MakeThreadRealtimeWithPID",
                    tid,
                    &format!("uint32:{priority}"),
                );
            }
            Outcome::NiceViaRtkit(n) => {
                if rtkit("MakeThreadHighPriorityWithPID", tid, &format!("int32:{n}")) {
                    children_start_normal(tid as i32);
                }
            }
            Outcome::Unchanged | Outcome::Disabled => {}
        }
    }
}

fn set_realtime(tid: i32, priority: i32) -> bool {
    let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
    param.sched_priority = priority;
    let done = unsafe {
        libc::sched_setscheduler(tid, libc::SCHED_RR | libc::SCHED_RESET_ON_FORK, &param)
    };
    done == 0
}

fn realtime(tid: i32) -> Option<i32> {
    let max = unsafe { libc::sched_get_priority_max(libc::SCHED_RR) };
    (max >= 1 && set_realtime(tid, max)).then_some(max)
}

fn set_nice(tid: i32, nice: i32) -> bool {
    unsafe { libc::setpriority(libc::PRIO_PROCESS as _, tid as _, nice) == 0 }
}

fn nice(tid: i32) -> Option<i32> {
    let nice = [-20, -15, -10, -5]
        .into_iter()
        .find(|nice| set_nice(tid, *nice))?;
    children_start_normal(tid);
    Some(nice)
}

/// Keeps the nice value but makes children start normal.
fn children_start_normal(tid: i32) {
    let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
    param.sched_priority = 0;
    unsafe {
        libc::sched_setscheduler(tid, libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK, &param);
    }
}

fn thread_id() -> i64 {
    unsafe { libc::syscall(libc::SYS_gettid) as i64 }
}

/// Asks rtkit over the system bus. `dbus-send` because jff has no D-Bus client.
fn rtkit(method: &str, tid: i64, value: &str) -> bool {
    Command::new("dbus-send")
        .args([
            "--system",
            "--print-reply",
            "--dest=org.freedesktop.RealtimeKit1",
            "/org/freedesktop/RealtimeKit1",
            format!("org.freedesktop.RealtimeKit1.{method}").as_str(),
            format!("uint64:{}", std::process::id()).as_str(),
            format!("uint64:{tid}").as_str(),
            value,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// rtkit wants `RLIMIT_RTTIME` set before it grants real-time.
fn rtkit_realtime(tid: i64) -> Option<i32> {
    let limit = libc::rlimit {
        rlim_cur: 200_000,
        rlim_max: 200_000,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) } != 0 {
        return None;
    }
    [20, 15, 10, 5].into_iter().find(|priority| {
        rtkit(
            "MakeThreadRealtimeWithPID",
            tid,
            &format!("uint32:{priority}"),
        )
    })
}

fn rtkit_nice(tid: i64) -> Option<i32> {
    let nice = [-15, -10, -5].into_iter().find(|nice| {
        rtkit(
            "MakeThreadHighPriorityWithPID",
            tid,
            &format!("int32:{nice}"),
        )
    })?;
    children_start_normal(0);
    Some(nice)
}
