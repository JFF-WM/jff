//! Tests for `jff_wm::primitives::hwga`. The switch is shared by all tests, so only one uses it.

use std::time::Duration;

use jff_wm::primitives::hwga::{self, Probe};

const MS: u64 = 1_000_000;

#[test]
fn a_probe_counts_calls_and_times() {
    static PROBE: Probe = Probe::new("test: counts");
    for ms in 1..=100 {
        PROBE.record(ms * MS, MS);
    }
    let stats = PROBE.stats();
    assert_eq!(stats.calls, 100);
    assert_eq!(stats.total, Duration::from_millis(5050));
    assert_eq!(stats.own, Duration::from_millis(100));
    assert_eq!(stats.max, Duration::from_millis(100));
    // never too low, at most a quarter too high
    let near = |got: Duration, ms: f64| (ms..=ms * 1.25).contains(&(got.as_secs_f64() * 1000.0));
    assert!(near(stats.p50, 50.0), "{stats:?}");
    assert!(near(stats.p95, 95.0) || stats.p95 == stats.max, "{stats:?}");
}

#[test]
fn very_short_and_very_long_calls_are_kept() {
    static PROBE: Probe = Probe::new("test: extremes");
    PROBE.record(0, 0);
    assert_eq!(PROBE.stats().p50, Duration::ZERO);
    PROBE.record(u64::MAX / 4, 0);
    let stats = PROBE.stats();
    assert_eq!(stats.calls, 2);
    assert_eq!(stats.p95, stats.max);
}

#[test]
fn the_switch_and_the_time_of_inner_zones() {
    fn inner() {
        jff_wm::zone!("test: inner");
        std::thread::sleep(Duration::from_millis(20));
    }
    fn outer() {
        jff_wm::zone!("test: outer");
        std::thread::sleep(Duration::from_millis(5));
        inner();
        inner();
    }
    outer();
    assert_eq!(hwga::calls("test: outer"), 0);

    hwga::set_on(true);
    outer();
    hwga::set_on(false);
    outer();
    assert_eq!(hwga::calls("test: outer"), 1);
    assert_eq!(hwga::calls("test: inner"), 2);
    let all = hwga::snapshot();
    let find = |name| all.iter().find(|stats| stats.name == name).unwrap();
    let (outer_stats, inner_stats) = (find("test: outer"), find("test: inner"));
    assert!(outer_stats.total >= Duration::from_millis(45));
    assert_eq!(outer_stats.own, outer_stats.total - inner_stats.total);

    // on again starts over
    hwga::set_on(true);
    assert_eq!(hwga::calls("test: outer"), 0);
    hwga::set_on(false);
}

#[test]
fn the_reply_reads_back_as_a_table() {
    static PROBE: Probe = Probe::new("test: table");
    PROBE.record(1_500_000, 900);
    let reply = hwga::to_json(&[PROBE.stats()]);
    let table = hwga::table(&reply).unwrap();
    let row = table.lines().last().unwrap();
    assert!(row.ends_with("test: table"), "{table}");
    assert!(row.contains("1.50 ms") && row.contains("0.9 µs"), "{table}");
    assert!(hwga::table(&hwga::to_json(&[])).is_some());
    assert!(hwga::table("{\"ok\":false,\"error\":\"no\"}").is_none());
}
