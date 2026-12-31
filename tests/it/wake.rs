//! Whether the machine has just come back from suspend.

use std::time::{Duration, Instant};

use jff_wm::primitives::wake::Wake;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn the_time_asleep_before_jff_started_is_no_wake() {
    let t0 = Instant::now();
    let mut wake = Wake::default();
    wake.look(s(5000), t0);
    assert!(!wake.just_woke(t0));
    // the clocks are read one after the other
    wake.look(s(5000) + Duration::from_millis(5), t0 + s(1));
    assert!(!wake.just_woke(t0 + s(1)));
}

#[test]
fn a_suspend_is_seen_and_forgotten_after_a_while() {
    let t0 = Instant::now();
    let mut wake = Wake::default();
    wake.look(s(0), t0);
    wake.look(s(60), t0 + s(10));
    assert!(wake.just_woke(t0 + s(10)));
    wake.look(s(60), t0 + s(11));
    assert!(wake.just_woke(t0 + s(12)));
    assert!(!wake.just_woke(t0 + s(14)));
    // and the next one again
    wake.look(s(90), t0 + s(20));
    assert!(wake.just_woke(t0 + s(20)));
}
