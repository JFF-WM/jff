//! The kernel calls jff makes itself, safe: the unsafe part is `rustix`'s.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use rustix::event::{poll, PollFd, PollFlags, Timespec};

/// A pipe whose ends close when the process execs (`pipe2(2)` with `O_CLOEXEC`).
pub fn pipe_cloexec() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?)
}

/// A pidfd for the process `pid` (`pidfd_open(2)`). A pid that is not a valid process id is
/// `InvalidInput`, a process that is gone is `ESRCH`.
pub fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    Ok(rustix::process::pidfd_open(
        pid,
        rustix::process::PidfdFlags::empty(),
    )?)
}

/// The inode of an open descriptor (`fstat(2)`).
pub fn inode(fd: impl AsFd) -> io::Result<u64> {
    Ok(rustix::fs::fstat(fd)?.st_ino as u64)
}

/// Wait up to `timeout` for `fd` to be readable and say what happened: empty on a timeout,
/// `IN` when there is data (or, for a pidfd, the process exited), `HUP` when the other end
/// closed. One call: an interrupted wait is an `Interrupted` error for the caller to retry.
pub fn poll_in(fd: impl AsFd, timeout: Duration) -> io::Result<PollFlags> {
    let timeout = Timespec {
        tv_sec: timeout.as_secs() as _,
        tv_nsec: timeout.subsec_nanos() as _,
    };
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    poll(&mut fds, Some(&timeout))?;
    Ok(fds[0].revents())
}
