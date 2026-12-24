//! When a compositor that is gone is started again: `jff_wm::app::supervise`.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use jff_wm::app::supervise::crashed;

fn code(code: i32) -> ExitStatus {
    ExitStatus::from_raw(code << 8)
}

#[test]
fn only_a_crash_starts_it_again() {
    for signal in [libc::SIGSEGV, libc::SIGABRT, libc::SIGKILL, libc::SIGBUS] {
        assert!(crashed(ExitStatus::from_raw(signal), false), "{signal}");
    }
    assert!(crashed(code(101), false));
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        assert!(!crashed(ExitStatus::from_raw(signal), true), "{signal}");
    }
    assert!(!crashed(code(0), true));
    // It could not start: no use trying again, unless one ran here a moment ago.
    assert!(!crashed(code(1), false));
    assert!(crashed(code(1), true));
}
