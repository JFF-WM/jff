//! Explicit sync: the timelines an app shares with jff, and the points a jff that died never
//! reached.

use std::fs::File;
use std::io;
use std::os::fd::AsFd;

use drm_ffi::syncobj;

use crate::object::{Args, Ref, Request};
use crate::wire::Arg;

/// A place on a timeline.
#[derive(Clone)]
pub struct Point {
    pub timeline: Ref,
    pub value: u64,
}

impl Point {
    /// What `set_acquire_point` and `set_release_point` say.
    pub fn of(request: &Request) -> Option<Self> {
        let [Arg::Object(Some(timeline)), Arg::Word(high), Arg::Word(low)] =
            request.args.as_slice()
        else {
            return None;
        };
        Some(Self {
            timeline: timeline.clone(),
            value: u64::from(*high) << 32 | u64::from(*low),
        })
    }

    pub fn args(&self) -> Args {
        vec![
            Arg::Object(Some(self.timeline.clone())),
            Arg::Word((self.value >> 32) as u32),
            Arg::Word(self.value as u32),
        ]
    }
}

/// The points that go with a picture, set on `owner`.
#[derive(Clone)]
pub struct Points {
    pub owner: Ref,
    pub acquire: Option<Point>,
    pub release: Option<Point>,
}

/// Tell the app that the pictures behind `points` are free.
pub fn release(points: &[Point]) -> io::Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    // A syncobj belongs to no device, any that knows timelines will do.
    let mut result = Err(io::ErrorKind::NotFound.into());
    for entry in std::fs::read_dir("/dev/dri")?.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("renderD") {
            continue;
        }
        let Ok(device) = File::options().read(true).write(true).open(entry.path()) else {
            continue;
        };
        result = points.iter().try_for_each(|point| signal(&device, point));
        if result.is_ok() {
            break;
        }
    }
    result
}

fn signal(device: &File, point: &Point) -> io::Result<()> {
    let made_by = point.timeline.made_by.borrow();
    let fd = made_by.iter().flat_map(|(_, request)| request.args.iter());
    let Some(fd) = fd.into_iter().find_map(|arg| match arg {
        Arg::Fd(fd) => Some(fd),
        _ => None,
    }) else {
        return Ok(());
    };
    let device = device.as_fd();
    let handle = syncobj::fd_to_handle(device, fd.as_fd(), false)?.handle;
    let mut reached = [0];
    let result = syncobj::query(device, &[handle], &mut reached, false).and_then(|_| {
        // Never twice, a timeline only goes forward.
        if reached[0] < point.value {
            syncobj::timeline_signal(device, &[handle], &[point.value])?;
        }
        Ok(())
    });
    let _ = syncobj::destroy(device, handle);
    result
}
