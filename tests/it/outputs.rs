//! Tests for `jff_wm::feature::outputs`.

use jff_wm::config::{Config, ModeRequest, OutputTransform};
use jff_wm::feature::outputs::{
    mhz_to_hz, same_pixel, upright_point, Monitor, MonitorMode, Retirement, GLOBAL_GRACE,
};
use jff_wm::primitives::tile_tree::Axis;
use smithay::utils::{Logical, Point, Size, Transform};
use std::collections::HashSet;
use std::time::Instant;

fn monitor() -> Monitor {
    Monitor {
        name: "DP-1".into(),
        size_mm: (600, 340),
        modes: vec![
            MonitorMode {
                width: 2560,
                height: 1440,
                refresh: 143_912,
                preferred: true,
            },
            MonitorMode {
                width: 1920,
                height: 1080,
                refresh: 60_000,
                preferred: false,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn has_mode_compares_size_and_whole_hz() {
    let m = monitor();
    let req = |width, height, refresh| ModeRequest {
        width,
        height,
        refresh,
    };
    assert!(m.has_mode(&req(2560, 1440, Some(144))));
    assert!(m.has_mode(&req(1920, 1080, None)));
    assert!(!m.has_mode(&req(2560, 1440, Some(60))));
    assert!(!m.has_mode(&req(1280, 720, None)));
}

#[test]
fn mhz_rounds_to_nearest_hz() {
    assert_eq!(mhz_to_hz(59_940), 60);
    assert_eq!(mhz_to_hz(143_912), 144);
}

#[test]
fn transform_names_round_trip() {
    for name in OutputTransform::NAMES {
        let transform = OutputTransform::from_name(name).unwrap();
        assert_eq!(transform.name(), name);
        assert_eq!(
            OutputTransform::from_smithay(transform.to_smithay()),
            transform
        );
    }
    assert!(OutputTransform::from_name("45").is_none());
}

#[test]
fn a_touch_on_a_turned_panel_lands_where_the_frame_was_drawn() {
    // A 1920x1080 frame, turned onto the panel by each transform, and a few points in it.
    let frame: Size<f64, Logical> = (1920.0, 1080.0).into();
    for name in OutputTransform::NAMES {
        let transform = OutputTransform::from_name(name).unwrap().to_smithay();
        let native = transform.transform_size(Size::<i32, Logical>::from((1920, 1080)));
        for point in [(0.0, 0.0), (1920.0, 1080.0), (100.0, 900.0), (960.0, 540.0)] {
            let on_panel: Point<f64, Logical> =
                transform.transform_point_in(Point::from(point), &frame);
            let back = upright_point(transform, (native.w, native.h), (on_panel.x, on_panel.y));
            assert!(
                (back.0 - point.0).abs() < 1e-9 && (back.1 - point.1).abs() < 1e-9,
                "{name}: {point:?} came back as {back:?}"
            );
        }
    }
}

#[test]
fn a_quarter_turn_swaps_the_sides_of_the_frame() {
    assert_eq!(
        Transform::_90.transform_size(Size::<i32, Logical>::from((1920, 1080))),
        Size::from((1080, 1920))
    );
    assert_eq!(
        Transform::Flipped180.transform_size(Size::<i32, Logical>::from((1920, 1080))),
        Size::from((1920, 1080))
    );
}

fn clients(ids: &[u32]) -> HashSet<u32> {
    ids.iter().copied().collect()
}

#[test]
fn a_removed_global_waits_for_the_grace() {
    let start = Instant::now();
    let retirement = Retirement::new(start, clients(&[1, 2]));
    assert!(!retirement.ready(start, &clients(&[1, 2, 3])));
    assert!(retirement.ready(start + GLOBAL_GRACE, &clients(&[1, 2, 3])));
}

#[test]
fn a_client_that_left_is_not_waited_for() {
    let start = Instant::now();
    let retirement = Retirement::new(start, clients(&[1, 2]));
    assert!(!retirement.ready(start, &clients(&[2])));
    // Client 3 came later and never saw the global.
    assert!(retirement.ready(start, &clients(&[3])));
}

#[test]
fn nobody_connected_means_nothing_to_wait_for() {
    let start = Instant::now();
    assert!(Retirement::new(start, clients(&[])).ready(start, &clients(&[])));
}

#[test]
fn split_is_read_per_output() {
    let config = Config::parse(
        r#"outputs {
            output "DP-1" { split "vertical"; }
            output "DP-2" { split "horizontal"; }
            output "DP-3" { split "auto"; }
            output "DP-4" { transform "90"; }
        }"#,
    )
    .unwrap();
    assert_eq!(config.output("DP-1").unwrap().split, Some(Axis::Vertical));
    assert_eq!(config.output("DP-2").unwrap().split, Some(Axis::Horizontal));
    assert_eq!(config.output("DP-3").unwrap().split, None);
    assert_eq!(config.output("DP-4").unwrap().split, None);
    let splits = config.output_splits();
    assert_eq!(splits.len(), 2);
    assert_eq!(splits["DP-1"], Axis::Vertical);
    assert_eq!(splits["DP-2"], Axis::Horizontal);
}

#[test]
fn split_takes_one_known_name() {
    for bad in [
        r#"outputs { output "DP-1" { split; } }"#,
        r#"outputs { output "DP-1" { split "diagonal"; } }"#,
        r#"outputs { output "DP-1" { split 1; } }"#,
        r#"outputs { output "DP-1" { split "vertical" "auto"; } }"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_cursor_that_stays_on_its_pixel_needs_no_frame() {
    assert!(same_pixel((10.1, 5.0), (10.4, 5.2), 1.0));
    assert!(!same_pixel((10.4, 5.0), (10.6, 5.0), 1.0));
    // the same place on the screen, but over the next window
    assert!(!same_pixel((9.9, 5.0), (10.1, 5.0), 1.0));
    // half a logical pixel is a whole one on a monitor with scale 2
    assert!(!same_pixel((10.1, 5.0), (10.4, 5.0), 2.0));
    assert!(same_pixel((10.1, 5.0), (10.2, 5.0), 2.0));
    // not known, so a frame is drawn
    assert!(!same_pixel((10.1, 5.0), (10.2, 5.0), 1.25));
    assert!(same_pixel((10.1, 5.0), (10.1, 5.0), 1.25));
}

#[test]
fn the_safety_redraw_leaves_a_monitor_alone_that_keeps_drawing() {
    use jff_wm::feature::outputs::{safety_need, SafetyNeed};
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    // it drew after the request
    assert_eq!(
        safety_need(at(10), Some(at(12)), at(60)),
        SafetyNeed::Nothing
    );
    // a request comes after each frame of a game
    assert_eq!(safety_need(at(58), Some(at(55)), at(60)), SafetyNeed::Wait);
    // the game stopped
    assert_eq!(
        safety_need(at(58), Some(at(55)), at(110)),
        SafetyNeed::Frame
    );
    assert_eq!(safety_need(at(10), None, at(60)), SafetyNeed::Frame);
}

#[test]
fn the_cursor_waits_for_a_game_that_keeps_drawing() {
    use jff_wm::feature::outputs::GamePace;
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let refresh = Duration::from_millis(6);
    let paced = |gap: u64| {
        let mut pace = GamePace::default();
        pace.commit(at(100 - gap));
        pace.commit(at(100));
        pace
    };
    assert!(!GamePace::default().brings_cursor(refresh, true, at(100)));
    assert!(paced(6).brings_cursor(refresh, false, at(105)));
    // the game stopped
    assert!(!paced(6).brings_cursor(refresh, false, at(120)));
    // one picture now and then is not a game
    assert!(!paced(90).brings_cursor(refresh, true, at(101)));
    // 60 fps: the cursor is smoother on its own, unless the game sets the pace
    assert!(!paced(17).brings_cursor(refresh, false, at(101)));
    assert!(paced(17).brings_cursor(refresh, true, at(101)));
}

#[test]
fn a_monitor_is_redrawn_only_for_a_cursor_that_reaches_it() {
    use jff_wm::feature::outputs::cursor_touches;
    use smithay::utils::Rectangle;
    let arrow = Rectangle::<i32, Logical>::new((-4, -4).into(), (24, 24).into());
    let right = (0, 0, 2560, 1080);
    let touches = |x: f64| cursor_touches(arrow, (x, 500.0).into(), right);
    assert!(!touches(-200.0));
    assert!(!touches(-30.0));
    assert!(touches(-10.0));
    assert!(touches(100.0));
    assert!(touches(2562.0));
    assert!(!touches(2600.0));
}
