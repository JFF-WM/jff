//! The frame policy: which display planes may take a frame, and whether it tears or waits for
//! the vblank.

use jff_wm::app::tty::render::policy::{frame_policy, PolicyInput};
use smithay::backend::drm::compositor::FrameFlags;
use smithay::backend::renderer::PresentationMode;

const NONE: PolicyInput = PolicyInput {
    direct_scanout: false,
    hdr_scanout_try: false,
    flush_scanout: false,
    hdr: false,
    hdr_cursor_plane: false,
    tearing: false,
    vrr: false,
    cursor: false,
    software_scale: false,
};

fn flags(input: PolicyInput) -> u32 {
    frame_policy(&input).flags.bits()
}

#[test]
fn a_covering_window_may_take_the_primary_plane_in_any_format() {
    let input = PolicyInput {
        direct_scanout: true,
        ..NONE
    };
    assert_eq!(
        flags(input),
        (FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT)
            .bits()
    );
}

#[test]
fn an_hdr_window_on_the_plane_keeps_the_cursor_off_its_plane() {
    let input = PolicyInput {
        hdr: true,
        hdr_scanout_try: true,
        hdr_cursor_plane: true,
        ..NONE
    };
    assert_eq!(flags(input), FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT.bits());
}

#[test]
fn direct_scanout_wins_over_the_other_cases() {
    let input = PolicyInput {
        direct_scanout: true,
        hdr_scanout_try: true,
        flush_scanout: true,
        ..NONE
    };
    assert_eq!(
        flags(input),
        (FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT)
            .bits()
    );
}

#[test]
fn a_maximized_window_on_an_sdr_monitor_may_use_every_plane() {
    let input = PolicyInput {
        flush_scanout: true,
        ..NONE
    };
    assert_eq!(
        flags(input),
        (FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
            | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT
            | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT)
            .bits()
    );
}

#[test]
fn a_composited_sdr_frame_uses_the_primary_overlay_and_cursor_planes() {
    assert_eq!(
        flags(NONE),
        (FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
            | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT
            | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT)
            .bits()
    );
}

#[test]
fn an_hdr_frame_gives_a_plane_to_a_cursor_coded_on_its_own_only() {
    let coded = PolicyInput {
        hdr: true,
        hdr_cursor_plane: true,
        ..NONE
    };
    assert_eq!(flags(coded), FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT.bits());
    let drawn = PolicyInput { hdr: true, ..NONE };
    assert_eq!(flags(drawn), FrameFlags::empty().bits());
}

#[test]
fn tearing_is_asynchronous_and_everything_else_waits_for_the_vblank() {
    let tearing = PolicyInput {
        tearing: true,
        ..NONE
    };
    assert!(matches!(
        frame_policy(&tearing).presentation,
        PresentationMode::Async
    ));
    assert!(matches!(
        frame_policy(&NONE).presentation,
        PresentationMode::VSync
    ));
}

#[test]
fn a_scaled_window_with_nearest_sampling_leaves_only_the_cursor_to_the_planes() {
    let input = PolicyInput {
        direct_scanout: true,
        software_scale: true,
        ..NONE
    };
    assert_eq!(flags(input), FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT.bits());
}

#[test]
fn a_cursor_with_vrr_goes_to_its_plane_instead_of_tearing() {
    let vsync =
        |input: PolicyInput| matches!(frame_policy(&input).presentation, PresentationMode::VSync);
    let game = PolicyInput {
        direct_scanout: true,
        tearing: true,
        vrr: true,
        ..NONE
    };
    assert!(!vsync(game));
    let with_cursor = PolicyInput {
        cursor: true,
        ..game
    };
    assert!(vsync(with_cursor));
    // without VRR a normal flip would wait for the vblank
    assert!(!vsync(PolicyInput {
        vrr: false,
        ..with_cursor
    }));
    // composited anyway
    assert!(!vsync(PolicyInput {
        direct_scanout: false,
        ..with_cursor
    }));
}
