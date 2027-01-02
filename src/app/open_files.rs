//! The limit on open files. Every client and every buffer of a window is an open file of jff,
//! and the usual limit of 1024 is not enough for a big session: no app could open any more.

use std::process::{Child, Command};
use std::sync::Mutex;

use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

/// The limit jff was started with, once it was raised.
static STARTED_WITH: Mutex<Option<Rlimit>> = Mutex::new(None);

/// Take all that is allowed.
pub fn raise() {
    let mut started_with = STARTED_WITH.lock().unwrap();
    let old = getrlimit(Resource::Nofile);
    if started_with.is_some() || old.current == old.maximum {
        return;
    }
    let all = Rlimit {
        current: old.maximum,
        maximum: old.maximum,
    };
    match setrlimit(Resource::Nofile, all) {
        Ok(()) => *started_with = Some(old),
        Err(err) => tracing::warn!("could not raise the limit on open files: {err}"),
    }
}

/// Start an app with the limit jff was started with: some old programs can not use more.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    let started_with = STARTED_WITH.lock().unwrap();
    let Some(old) = started_with.as_ref() else {
        return command.spawn();
    };
    let raised = getrlimit(Resource::Nofile);
    let _ = setrlimit(Resource::Nofile, *old);
    let child = command.spawn();
    let _ = setrlimit(Resource::Nofile, raised);
    child
}
