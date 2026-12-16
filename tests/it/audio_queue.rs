//! Tests for `jff_wm::primitives::audio_queue`.

use jff_wm::primitives::audio_queue::{millis, Backlog, MAX_BACKLOG_BYTES};

fn chunk(len: usize, fill: u8) -> Vec<u8> {
    vec![fill; len]
}

#[test]
fn keeps_everything_under_the_limit_in_order() {
    let mut b = Backlog::new(1000);
    assert_eq!(b.push(chunk(400, 1)), 0);
    assert_eq!(b.push(chunk(400, 2)), 0);
    assert_eq!(b.bytes(), 800);
    assert_eq!(b.pop().unwrap()[0], 1);
    assert_eq!(b.pop().unwrap()[0], 2);
    assert!(b.pop().is_none());
    assert_eq!(b.bytes(), 0);
}

#[test]
fn going_over_the_limit_cuts_down_to_a_third_keeping_the_newest() {
    let mut b = Backlog::new(1000);
    b.push(chunk(400, 1));
    b.push(chunk(400, 2));
    let dropped = b.push(chunk(400, 3));
    // the newest chunk always stays, even when it alone is over a third of the limit
    assert_eq!(dropped, 800);
    assert_eq!(b.bytes(), 400);
    assert_eq!(b.pop().unwrap()[0], 3);
    assert!(b.pop().is_none());
}

#[test]
fn small_chunks_leave_about_a_third_after_an_overflow() {
    let mut b = Backlog::new(100); // third: 32
    let mut dropped = 0;
    for i in 0..7u8 {
        dropped += b.push(chunk(16, i)); // the 7th makes 112 > 100
    }
    assert_eq!(b.bytes(), 32);
    assert_eq!(dropped, 80);
    assert_eq!(b.pop().unwrap()[0], 5);
    assert_eq!(b.pop().unwrap()[0], 6);
}

#[test]
fn under_the_limit_nothing_is_dropped() {
    let mut b = Backlog::new(100);
    for i in 0..6u8 {
        assert_eq!(b.push(chunk(16, i)), 0); // 96 <= 100
    }
    assert_eq!(b.bytes(), 96);
}

#[test]
fn a_chunk_bigger_than_the_limit_keeps_its_newest_part() {
    let mut b = Backlog::new(100);
    let mut big = chunk(160, 7);
    big[159] = 9;
    let dropped = b.push(big);
    assert_eq!(dropped, 60);
    let got = b.pop().unwrap();
    assert_eq!(got.len(), 100);
    assert_eq!(got[99], 9);
}

#[test]
fn a_big_chunk_pushes_out_everything_older() {
    let mut b = Backlog::new(100);
    b.push(chunk(40, 1));
    let dropped = b.push(chunk(160, 2));
    assert_eq!(dropped, 40 + 60);
    assert_eq!(b.bytes(), 100);
    assert_eq!(b.pop().unwrap()[0], 2);
}

#[test]
fn the_limit_is_whole_sample_pairs() {
    let mut b = Backlog::new(102);
    assert_eq!(b.push(chunk(104, 1)), 4); // limit 100, not 102
    assert_eq!(b.bytes(), 100);
}

#[test]
fn the_default_limit_is_60_ms() {
    assert_eq!(millis(MAX_BACKLOG_BYTES), 60);
    assert_eq!(millis(3840), 20);
    assert_eq!(millis(0), 0);
}
