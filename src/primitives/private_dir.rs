//! When a directory can be trusted to hold a socket that only its owner may reach.

/// What is wrong with a directory that is meant to be private to the user with id `uid`, or
/// `None` when it is fine. The arguments are what `symlink_metadata` says of it (not of what a
/// link points to): whether it is a real directory, who owns it, and its permission bits.
pub fn problem(is_dir: bool, owner: u32, mode: u32, uid: u32) -> Option<&'static str> {
    if !is_dir {
        Some("it is not a directory (or it is a symbolic link)")
    } else if owner != uid {
        Some("it belongs to another user")
    } else if mode & 0o7777 != 0o700 {
        Some("its mode is not 0700")
    } else {
        None
    }
}
