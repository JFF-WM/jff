//! When a stopped main loop counts as a deadlock (`jff_wm::app::watchdog`).

use jff_wm::app::watchdog::{LockWait, Sample};

fn in_lock() -> Sample {
    Sample {
        state: "S".to_string(),
        cpu: 40,
        switches: 900,
        syscall: format!("{} 0x7f10 0x80 0x2", libc::SYS_futex),
    }
}

#[test]
fn proc_files_are_read() {
    let stat = "42 (jff (x) y) S 1 42 42 0 -1 4194560 9 0 0 0 30 10 0 0 -100 0 5 0 7";
    let status = "Name:\tjff\nvoluntary_ctxt_switches:\t800\nnonvoluntary_ctxt_switches:\t100\n";
    let syscall = format!("{} 0x7f10 0x80 0x2\n", libc::SYS_futex);
    assert_eq!(Sample::parse(stat, status, &syscall), in_lock());
}

#[test]
fn one_lock_wait_that_never_moves_adds_up() {
    let mut wait = LockWait::default();
    assert_eq!(wait.look(in_lock()), 1);
    assert_eq!(wait.look(in_lock()), 2);
    assert_eq!(wait.look(in_lock()), 3);
}

#[test]
fn any_progress_starts_over() {
    let mut wait = LockWait::default();
    wait.look(in_lock());
    wait.look(in_lock());
    let woke = Sample {
        switches: 901,
        ..in_lock()
    };
    assert_eq!(wait.look(woke), 1);
}

#[test]
fn a_slow_or_busy_thread_is_no_deadlock() {
    let disk = Sample {
        state: "D".to_string(),
        ..in_lock()
    };
    let busy = Sample {
        state: "R".to_string(),
        syscall: "running".to_string(),
        ..in_lock()
    };
    let ioctl = Sample {
        syscall: format!("{} 0x5 0x6", libc::SYS_ioctl),
        ..in_lock()
    };
    let unreadable = Sample {
        syscall: String::new(),
        ..in_lock()
    };
    for sample in [disk, busy, ioctl, unreadable] {
        let mut wait = LockWait::default();
        assert_eq!(wait.look(sample.clone()), 0);
        assert_eq!(wait.look(sample), 0);
    }
}
