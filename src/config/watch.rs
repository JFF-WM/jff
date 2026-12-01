//! inotify on the directories of the config file and of the files it includes. It says when
//! something happened to one of them, at no cost while nothing does, deciding when the file has
//! been saved for good is [`super::ConfigWatch`]'s job.
//!
//! The directory is watched, not the file: an editor that saves by writing a temporary file and
//! renaming it over the real one leaves a watch on the file looking at a file that is gone.

use std::collections::HashMap;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// What happens in a directory that is of interest: a file is written, created, deleted, moved
/// in or out, or touched, and the directory itself goes away.
const MASK: u32 = libc::IN_CLOSE_WRITE
    | libc::IN_MODIFY
    | libc::IN_ATTRIB
    | libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

/// What [`DirWatcher::drain`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// One of the files was touched, or events were lost: have a look at them.
    pub changed: bool,
    /// A watched directory went away, or events were lost: [`DirWatcher::watch`] again.
    pub rewatch: bool,
}

pub struct DirWatcher {
    fd: OwnedFd,
    /// Watch descriptor, to the names in that directory that matter.
    watches: HashMap<i32, Vec<OsString>>,
}

impl DirWatcher {
    pub fn new() -> io::Result<Self> {
        // SAFETY: a plain syscall. The descriptor it returns is ours and is owned right away.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a new, valid descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self {
            fd,
            watches: HashMap::new(),
        })
    }

    /// Another handle on the same inotify instance, for the event loop to wait on. It becomes
    /// readable when [`Self::drain`] has something to read.
    pub fn poll_fd(&self) -> io::Result<OwnedFd> {
        self.fd.try_clone()
    }

    /// Watch the directories of `files`, and nothing else. A file kept elsewhere and linked in
    /// is watched where it really is as well, since that is where it gets saved. Returns how
    /// many directories are watched: none means that the files can't be followed this way.
    pub fn watch(&mut self, files: &[PathBuf]) -> usize {
        let mut wanted: Vec<(PathBuf, Vec<OsString>)> = Vec::new();
        for file in files {
            for path in [Some(file.clone()), file.canonicalize().ok()]
                .into_iter()
                .flatten()
            {
                let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                    continue;
                };
                let dir = if dir.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    dir
                };
                match wanted.iter_mut().find(|(d, _)| d == dir) {
                    Some((_, names)) => {
                        if !names.iter().any(|n| n == name) {
                            names.push(name.to_os_string());
                        }
                    }
                    None => wanted.push((dir.to_path_buf(), vec![name.to_os_string()])),
                }
            }
        }
        let mut now: HashMap<i32, Vec<OsString>> = HashMap::new();
        for (dir, names) in wanted {
            let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
                continue;
            };
            // SAFETY: `path` is a valid C string and the descriptor is an inotify instance.
            // A directory that is watched already keeps its descriptor, with the new mask.
            let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), path.as_ptr(), MASK) };
            if wd < 0 {
                tracing::warn!(
                    "cannot watch {}: {}",
                    dir.display(),
                    io::Error::last_os_error()
                );
                continue;
            }
            now.insert(wd, names);
        }
        // The directories that no file is in any more. Their `IN_IGNORED` is not looked at.
        for wd in self.watches.keys().filter(|wd| !now.contains_key(*wd)) {
            // SAFETY: a plain syscall. It fails for a watch that is gone already, which is fine.
            unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), *wd) };
        }
        self.watches = now;
        self.watches.len()
    }

    /// Read everything that is queued, and say what it comes to. Events of other files in the
    /// directories are dropped here.
    pub fn drain(&mut self) -> Drained {
        let mut drained = Drained::default();
        let header = std::mem::size_of::<libc::inotify_event>();
        // Room for whole events: the kernel does not split them, and refuses a buffer that is
        // too small for the next one.
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: `buf` is valid for `buf.len()` bytes.
            let read =
                unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if read < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                // `WouldBlock`: all of it was read. Anything else is not going to get better.
                break;
            }
            if read == 0 {
                break;
            }
            let read = read as usize;
            let mut at = 0;
            while at + header <= read {
                let wd = i32::from_ne_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
                let mask = u32::from_ne_bytes([buf[at + 4], buf[at + 5], buf[at + 6], buf[at + 7]]);
                let len =
                    u32::from_ne_bytes([buf[at + 12], buf[at + 13], buf[at + 14], buf[at + 15]])
                        as usize;
                let name_end = (at + header + len).min(read);
                let name = &buf[(at + header).min(name_end)..name_end];
                // the name is padded with NULs
                let name = name.split(|b| *b == 0).next().unwrap_or(&[]);
                at += header + len;

                if mask & libc::IN_Q_OVERFLOW != 0 {
                    // events were lost: any of the files may have changed
                    drained.changed = true;
                    drained.rewatch = true;
                } else if mask & libc::IN_IGNORED != 0 {
                    // a watch that was removed, here or by the kernel with its directory
                } else if mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                    drained.changed = true;
                    drained.rewatch = true;
                } else if self
                    .watches
                    .get(&wd)
                    .is_some_and(|names| names.iter().any(|n| n == OsStr::from_bytes(name)))
                {
                    drained.changed = true;
                }
            }
        }
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jff-watch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sees_a_save_that_replaces_the_file() {
        let dir = scratch("replace");
        let file = dir.join("config.kdl");
        std::fs::write(&file, "a").unwrap();
        let mut watcher = DirWatcher::new().unwrap();
        assert!(watcher.watch(&[file.clone()]) >= 1);

        // another file of the directory
        std::fs::write(dir.join(".config.kdl.swp"), "b").unwrap();
        assert!(!watcher.drain().changed);

        // an editor that writes a temporary file and renames it over the real one
        std::fs::rename(dir.join(".config.kdl.swp"), &file).unwrap();
        assert!(watcher.drain().changed);
        assert!(!watcher.drain().changed, "nothing is queued any more");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sees_a_file_that_appears_and_one_written_in_place() {
        let dir = scratch("appear");
        let file = dir.join("config.kdl");
        let mut watcher = DirWatcher::new().unwrap();
        assert!(watcher.watch(&[file.clone()]) >= 1);
        std::fs::write(&file, "a").unwrap();
        assert!(watcher.drain().changed);
        std::fs::write(&file, "b").unwrap();
        assert!(watcher.drain().changed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_is_not_there_is_not_watched() {
        let mut watcher = DirWatcher::new().unwrap();
        assert_eq!(
            watcher.watch(&[PathBuf::from("/nonexistent-jff/config.kdl")]),
            0
        );
    }
}
