use std::time::Duration;

use jff_wm::primitives::startup::{process_start, Startup, StartupInfo};
use jff_wm::primitives::stats::startup_text;

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn startup() -> Startup {
    Startup {
        launched: Some(ms(1000)),
        by_jff: true,
        connected: ms(1120),
        first_frame: Some(ms(1400)),
        on_screen: None,
    }
}

#[test]
fn the_steps_add_up_to_the_total() {
    let mut s = startup();
    assert_eq!(s.total(), Some(ms(400)));
    s.shown(ms(1412));
    assert_eq!(s.total(), Some(ms(412)));
    let steps = [s.connecting(), s.drawing(), s.presenting()];
    assert_eq!(steps, [Some(ms(120)), Some(ms(280)), Some(ms(12))]);
    assert_eq!(
        startup_text(&s),
        "412 ms from launch to screen, \
         120 ms to connect + 280 ms to first frame + 12 ms to screen"
    );
}

#[test]
fn a_window_opened_out_of_sight_ends_at_its_first_frame() {
    let mut s = startup();
    s.shown(ms(60_000));
    assert_eq!(s.on_screen, None);
    assert_eq!(s.total(), Some(ms(400)));
}

#[test]
fn without_the_process_it_starts_at_the_connection() {
    let mut s = startup();
    s.launched = None;
    s.shown(ms(1412));
    assert_eq!(s.total(), Some(ms(292)));
    assert!(startup_text(&s).starts_with("292 ms from connecting to screen"));
    s = Startup {
        first_frame: None,
        ..startup()
    };
    assert_eq!(s.total(), None);
    assert_ne!(StartupInfo::First(s), StartupInfo::AlreadyRunning);
}

#[test]
fn reads_the_start_of_a_process_with_any_name() {
    let fields = "S 1 2 2 0 -1 4194560 1 0 0 0 3 1 0 0 20 0 1 0 12345 999 1";
    let stat = format!("77 (a) b (c) {fields}");
    assert_eq!(process_start(&stat, 100), Some(ms(123_450)));
    assert_eq!(process_start("77 (cut", 100), None);
    assert_eq!(process_start("77 (cut) S 1", 100), None);
}
