//! Raises jff's scheduling priority so a heavy job (a build, say) doesn't make it stutter.
//! Real-time first, then a low nice value, directly or through rtkit. Children of jff start
//! at normal priority again. `JFF_NO_PRIORITY=1` turns it off. Call it before any thread starts.

use std::process::{Command, Stdio};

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

pub fn raise() -> Outcome {
    if std::env::var_os("JFF_NO_PRIORITY").is_some_and(|v| v != "0") {
        return Outcome::Disabled;
    }
    if let Some(priority) = realtime() {
        return Outcome::Realtime(priority);
    }
    if let Some(priority) = rtkit_realtime() {
        return Outcome::RealtimeViaRtkit(priority);
    }
    if let Some(nice) = nice() {
        return Outcome::Nice(nice);
    }
    if let Some(nice) = rtkit_nice() {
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

fn realtime() -> Option<i32> {
    let max = unsafe { libc::sched_get_priority_max(libc::SCHED_RR) };
    if max < 1 {
        return None;
    }
    let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
    param.sched_priority = max;
    let done =
        unsafe { libc::sched_setscheduler(0, libc::SCHED_RR | libc::SCHED_RESET_ON_FORK, &param) };
    (done == 0).then_some(max)
}

fn nice() -> Option<i32> {
    for nice in [-20, -15, -10, -5] {
        let done = unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, nice) };
        if done == 0 {
            children_start_normal();
            return Some(nice);
        }
    }
    None
}

/// Keeps the nice value but makes children start normal.
fn children_start_normal() {
    let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
    param.sched_priority = 0;
    unsafe {
        libc::sched_setscheduler(0, libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK, &param);
    }
}

fn thread_id() -> i64 {
    unsafe { libc::syscall(libc::SYS_gettid) as i64 }
}

/// Asks rtkit over the system bus. `dbus-send` because jff has no D-Bus client.
fn rtkit(method: &str, value: &str) -> bool {
    Command::new("dbus-send")
        .args([
            "--system",
            "--print-reply",
            "--dest=org.freedesktop.RealtimeKit1",
            "/org/freedesktop/RealtimeKit1",
            format!("org.freedesktop.RealtimeKit1.{method}").as_str(),
            format!("uint64:{}", std::process::id()).as_str(),
            format!("uint64:{}", thread_id()).as_str(),
            value,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// rtkit wants `RLIMIT_RTTIME` set before it grants real-time.
fn rtkit_realtime() -> Option<i32> {
    let limit = libc::rlimit {
        rlim_cur: 200_000,
        rlim_max: 200_000,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) } != 0 {
        return None;
    }
    [20, 15, 10, 5]
        .into_iter()
        .find(|priority| rtkit("MakeThreadRealtimeWithPID", &format!("uint32:{priority}")))
}

fn rtkit_nice() -> Option<i32> {
    let nice = [-15, -10, -5]
        .into_iter()
        .find(|nice| rtkit("MakeThreadHighPriorityWithPID", &format!("int32:{nice}")))?;
    children_start_normal();
    Some(nice)
}
