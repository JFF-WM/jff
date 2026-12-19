//! Tests for what makes a directory fit to hold the ipc socket (`primitives::private_dir`).

use jff_wm::primitives::private_dir::problem;

#[test]
fn only_our_own_real_directory_with_mode_0700_is_fine() {
    assert_eq!(problem(true, 1000, 0o40700, 1000), None);
    assert_eq!(problem(true, 1000, 0o700, 1000), None);
}

#[test]
fn anything_else_is_refused() {
    // A file, or a link (symlink_metadata does not follow it).
    assert!(problem(false, 1000, 0o700, 1000).is_some());
    // Somebody else's.
    assert!(problem(true, 1001, 0o700, 1000).is_some());
    // Open to the group or others, or closed to us, or sticky.
    assert!(problem(true, 1000, 0o750, 1000).is_some());
    assert!(problem(true, 1000, 0o701, 1000).is_some());
    assert!(problem(true, 1000, 0o755, 1000).is_some());
    assert!(problem(true, 1000, 0o500, 1000).is_some());
    assert!(problem(true, 1000, 0o1700, 1000).is_some());
}
