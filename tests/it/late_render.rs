use std::time::Duration;

use jff_wm::primitives::late_render::{Cycle, LateRender};

const REFRESH: Duration = Duration::from_micros(16_667);
const BLANK: Duration = Duration::from_micros(600);

fn us(us: u64) -> Duration {
    Duration::from_micros(us)
}

fn cycle(last_vblank: Duration) -> Cycle {
    Cycle {
        last_vblank,
        refresh: REFRESH,
        blank: BLANK,
    }
}

fn measured(cost: Duration) -> LateRender {
    let mut late = LateRender::default();
    for _ in 0..120 {
        late.note_cost(cost);
    }
    late
}

#[test]
fn draws_right_away_until_frames_were_measured() {
    let mut late = LateRender::default();
    let last = us(1_000_000);
    assert_eq!(late.start_at(cycle(last), last), None);
    for _ in 0..20 {
        late.note_cost(us(2000));
    }
    assert!(late.start_at(cycle(last), last).is_some());
}

#[test]
fn starts_the_slowest_frame_before_the_blank() {
    let mut late = measured(us(1000));
    late.note_cost(us(3000));
    let last = us(1_000_000);
    let start = late.start_at(cycle(last), last + us(100)).unwrap();
    assert_eq!(start, last + REFRESH - BLANK - us(3000) - us(1500));
}

#[test]
fn does_not_wait_when_there_is_no_time_or_no_recent_vblank() {
    let last = us(1_000_000);
    // too expensive to be held back
    assert_eq!(measured(us(16_000)).start_at(cycle(last), last), None);
    assert_eq!(measured(us(60_000)).start_at(cycle(last), last), None);
    let late = measured(us(2000));
    // the start is past already
    assert_eq!(late.start_at(cycle(last), last + us(15_000)), None);
    // the monitor was idle
    assert_eq!(late.start_at(cycle(last), last + us(600_000)), None);
}

#[test]
fn a_late_frame_turns_it_off_for_a_while_and_adds_room() {
    let mut late = measured(us(2000));
    let last = us(1_000_000);
    let before = late.start_at(cycle(last), last).unwrap();
    late.note_held(true);
    for _ in 0..120 {
        assert_eq!(late.start_at(cycle(last), last), None);
        late.note_plain();
    }
    let after = late.start_at(cycle(last), last).unwrap();
    assert_eq!(before - after, us(1000));
    for _ in 0..1000 {
        late.note_held(false);
    }
    let forgiven = late.start_at(cycle(last), last).unwrap();
    assert_eq!(before - forgiven, us(500));
}

/// A scene that gets heavier all of a sudden costs one late frame, not a row of them.
#[test]
fn a_heavier_scene_costs_one_late_frame() {
    let mut late = measured(us(2000));
    let mut last = us(1_000_000);
    let mut missed = 0;
    for _ in 0..600 {
        let cost = us(9000);
        let held = late.start_at(cycle(last), last);
        let done = held.unwrap_or(last) + cost;
        let in_time = done <= last + REFRESH - BLANK;
        last += if in_time { REFRESH } else { REFRESH * 2 };
        missed += u32::from(!in_time);
        match held {
            Some(_) => late.note_held(!in_time),
            None => late.note_plain(),
        }
        late.note_cost(cost);
    }
    assert_eq!(missed, 1);
}
