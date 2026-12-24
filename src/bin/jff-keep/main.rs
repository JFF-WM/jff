//! jff-keep: stands between an app and jff, and keeps the app running when jff dies. When jff
//! is back it makes the app's objects again, so the same window returns.
//!
//! jff starts one for each app a `keep-alive` rule fits (`feature/keep.rs`), with the app's
//! connection as its stdin.

mod app;
mod object;
mod protocols;
mod sync;
mod wire;

use std::io::Write;
use std::os::fd::AsFd;
use std::process::ExitCode;

use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(jff), None) = (args.next(), args.next()) else {
        let _ = writeln!(std::io::stderr(), "jff-keep is started by jff");
        return ExitCode::from(2);
    };
    // Every buffer of the app is an open file here for as long as the app has it.
    let limit = getrlimit(Resource::Nofile);
    let all = Rlimit {
        current: limit.maximum,
        ..limit
    };
    let _ = setrlimit(Resource::Nofile, all);
    let result = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(anyhow::Error::from)
        .and_then(|stream| app::run(stream.into(), jff.into()));
    if let Err(err) = result {
        // The jff that had the other end of stderr may be gone.
        let _ = writeln!(std::io::stderr(), "jff-keep: {err:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
