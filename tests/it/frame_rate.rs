//! The content frame rate and the display mode chosen for it.

use jff_wm::primitives::frame_rate::{best_mode, nearest_multiple, Candidate, FrameRate};

fn rate(num: u32, den: u32) -> FrameRate {
    FrameRate::new(num, den).unwrap()
}

fn modes(mhz: &[u32]) -> Vec<Candidate> {
    mhz.iter()
        .enumerate()
        .map(|(id, &refresh_mhz)| Candidate { id, refresh_mhz })
        .collect()
}

#[test]
fn zero_numerator_or_denominator_is_no_rate() {
    assert_eq!(FrameRate::new(0, 1), None);
    assert_eq!(FrameRate::new(24, 0), None);
    assert!(FrameRate::new(24000, 1001).is_some());
}

#[test]
fn film_rate_takes_the_lowest_exact_multiple() {
    // 24 fps on 24, 48, 60 and 120 Hz modes: 24 Hz, not the 2:1 of 48.
    assert_eq!(
        best_mode(rate(24, 1), &modes(&[60000, 48000, 24000, 120000])),
        Some(2)
    );
    // Without a 24 Hz mode, 48.
    assert_eq!(
        best_mode(rate(24, 1), &modes(&[60000, 48000, 120000])),
        Some(1)
    );
    // 120 Hz is a multiple of 24 (k = 5) when nothing else is.
    assert_eq!(best_mode(rate(24, 1), &modes(&[60000, 120000])), Some(1));
}

#[test]
fn ntsc_rate_is_not_confused_with_its_integer_twin() {
    let m = modes(&[24000, 23976]);
    assert_eq!(best_mode(rate(24000, 1001), &m), Some(1));
    assert_eq!(best_mode(rate(24, 1), &m), Some(0));
}

#[test]
fn a_close_mode_is_used_when_no_exact_one_exists() {
    // 23.976 fps on a panel with only 24.000 and 60 Hz: 24.000 (1001 ppm away).
    assert_eq!(
        best_mode(rate(24000, 1001), &modes(&[60000, 24000])),
        Some(1)
    );
}

#[test]
fn exact_beats_close_even_at_a_higher_multiple() {
    // 23.976 fps: 24.000 is close at k = 1, 47.952 exact at k = 2.
    assert_eq!(
        best_mode(rate(24000, 1001), &modes(&[24000, 47952])),
        Some(1)
    );
}

#[test]
fn thirty_fps_on_a_sixty_hz_panel_is_two_scanouts() {
    assert_eq!(nearest_multiple(rate(30, 1), 60000), Some((2, 0)));
    assert_eq!(best_mode(rate(30, 1), &modes(&[60000])), Some(0));
}

#[test]
fn no_multiple_no_mode() {
    // 25 fps on a 60 Hz only panel, and 50 fps on 60 Hz, are not multiples.
    assert_eq!(best_mode(rate(25, 1), &modes(&[60000])), None);
    assert_eq!(best_mode(rate(50, 1), &modes(&[60000])), None);
    // Too slow a source (k above the cap).
    assert_eq!(best_mode(rate(5, 1), &modes(&[60000])), None);
    assert_eq!(best_mode(rate(24, 1), &[]), None);
}

#[test]
fn the_precision_of_the_rational_is_kept() {
    // 1312499997/54687499 is what a float round trip of 24 fps produced: still ~24 Hz.
    assert_eq!(
        best_mode(rate(1312499997, 54687499), &modes(&[60000, 24000])),
        Some(1)
    );
}

use jff_wm::primitives::edid::vertical_range;
use jff_wm::primitives::frame_rate::{stretch_front_porch, vrr_target, Timing};

/// The AOC AG323FWG3R3's 1920x1080@165 mode, as the kernel logs it.
fn aoc_165() -> Timing {
    Timing {
        clock_khz: 380960,
        htotal: 2080,
        vdisplay: 1080,
        vsync_start: 1083,
        vsync_end: 1088,
        vtotal: 1110,
    }
}

#[test]
fn vrr_target_is_the_lowest_multiple_inside_the_range() {
    // Panel 48-165 Hz.
    assert_eq!(vrr_target(rate(30, 1), 48, 165003), Some((2, 60000)));
    assert_eq!(vrr_target(rate(24, 1), 48, 165003), Some((2, 48000)));
    assert_eq!(vrr_target(rate(24000, 1001), 48, 165003), Some((3, 71928)));
    assert_eq!(vrr_target(rate(60, 1), 48, 165003), Some((1, 60000)));
    assert_eq!(vrr_target(rate(25, 1), 48, 165003), Some((2, 50000)));
}

#[test]
fn vrr_target_refuses_content_faster_than_the_panel() {
    assert_eq!(vrr_target(rate(200, 1), 48, 165003), None);
    assert_eq!(vrr_target(rate(165, 1), 48, 165003), Some((1, 165000)));
}

#[test]
fn front_porch_stretch_keeps_clock_and_sync_width() {
    let base = aoc_165();
    assert_eq!(base.refresh_mhz(), 165003);
    let slow = stretch_front_porch(base, 60000).unwrap();
    assert_eq!(slow.clock_khz, base.clock_khz);
    assert_eq!(slow.htotal, base.htotal);
    assert_eq!(slow.vdisplay, base.vdisplay);
    // sync width and back porch stay, only the front porch grows
    assert_eq!(
        slow.vsync_end - slow.vsync_start,
        base.vsync_end - base.vsync_start
    );
    assert_eq!(slow.vtotal - slow.vsync_end, base.vtotal - base.vsync_end);
    assert!(slow.vsync_start > base.vsync_start);
    // within one line of the target: ~160 ppm at 3053 lines
    let err = (slow.refresh_mhz() as i64 - 60000).abs();
    assert!(err < 30, "{} mHz off", err);
}

#[test]
fn front_porch_stretch_only_slows_down() {
    let base = aoc_165();
    assert_eq!(stretch_front_porch(base, 200000), None);
    assert_eq!(stretch_front_porch(base, 0), None);
    assert_eq!(stretch_front_porch(base, base.refresh_mhz()), Some(base));
}

/// An EDID base block with one Display Range Limits descriptor.
fn edid_with_range(flags: u8, min: u8, max: u8) -> Vec<u8> {
    let mut b = vec![0u8; 128];
    b[..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
    let d = &mut b[72..90];
    d[3] = 0xfd;
    d[4] = flags;
    d[5] = min;
    d[6] = max;
    b
}

#[test]
fn edid_range_limits_are_read() {
    assert_eq!(
        vertical_range(&edid_with_range(0, 48, 165)),
        Some((48, 165))
    );
    // EDID 1.4 offsets: +255 on the maximum, then on both
    assert_eq!(
        vertical_range(&edid_with_range(0b10, 48, 10)),
        Some((48, 265))
    );
    assert_eq!(
        vertical_range(&edid_with_range(0b11, 10, 20)),
        Some((265, 275))
    );
}

#[test]
fn edid_without_a_usable_range_gives_none() {
    let mut none = edid_with_range(0, 48, 165);
    none[75] = 0xfc; // a name descriptor, not range limits
    assert_eq!(vertical_range(&none), None);
    assert_eq!(vertical_range(&edid_with_range(0, 0, 0)), None);
    assert_eq!(vertical_range(&edid_with_range(0, 100, 50)), None);
    assert_eq!(vertical_range(&[0u8; 10]), None);
}
