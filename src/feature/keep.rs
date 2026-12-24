//! Apps with `keep-alive` in a `window-rule`: they talk to jff through `jff-keep`, which holds
//! them when jff dies and brings them to the next one.
//!
//! `jff-keep` connects to a socket of its own and sends the app's connection along once, so jff
//! still knows whose windows they are.

use std::io::IoSliceMut;
use std::mem::MaybeUninit;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use anyhow::Context;
use rustix::net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::state::JffState;

/// The socket `jff-keep` connects to.
static SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// Listen for `jff-keep`. Always, an app may wait for this jff though its rule is gone.
pub fn init(handle: &LoopHandle<'static, JffState>, display: &str) -> anyhow::Result<()> {
    let path = crate::ipc::socket_dir(true)?.join(format!("jff-keep.{display}.sock"));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)
        .with_context(|| format!("cannot listen on {}", path.display()))?;
    listener.set_nonblocking(true)?;
    let clients = handle.clone();
    handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _| {
                while let Ok((stream, _)) = listener.accept() {
                    if let Err(err) = greet(&clients, stream) {
                        tracing::warn!("keep-alive: {err:#}");
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to watch the jff-keep socket: {}", e.error))?;
    let _ = SOCKET.set(path);
    Ok(())
}

/// Wait for the byte that carries the app's connection, the rest is plain Wayland.
fn greet(handle: &LoopHandle<'static, JffState>, stream: UnixStream) -> anyhow::Result<()> {
    stream.set_nonblocking(true)?;
    handle
        .insert_source(
            Generic::new(stream, Interest::READ, Mode::Level),
            |_, stream, state| {
                match app_behind(stream) {
                    Ok(Some((app, returning))) => {
                        state.insert_kept_client(stream.try_clone()?, app, returning);
                    }
                    Ok(None) => return Ok(PostAction::Continue),
                    Err(err) => tracing::warn!("keep-alive: {err:#}"),
                }
                Ok(PostAction::Remove)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to watch a connection: {}", e.error))?;
    Ok(())
}

/// The app's own connection, and whether the app comes from an earlier jff.
fn app_behind(stream: &UnixStream) -> anyhow::Result<Option<(UnixStream, bool)>> {
    let mut byte = [0u8];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let got = recvmsg(
        stream,
        &mut [IoSliceMut::new(&mut byte)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    );
    match got {
        Ok(got) => anyhow::ensure!(got.bytes == 1, "closed before it said which app it is"),
        Err(rustix::io::Errno::AGAIN) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let app = control
        .drain()
        .find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
            _ => None,
        })
        .context("no app came along")?;
    Ok(Some((app.into(), byte[0] == b'r')))
}

/// Put `jff-keep` between the app at the other end of `stream` and jff.
fn spawn(stream: &UnixStream) -> anyhow::Result<()> {
    let socket = SOCKET.get().context("no jff-keep socket")?;
    // Installed next to jff.
    let program = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("jff-keep"))
        .filter(|path| path.exists())
        .unwrap_or_else(|| "jff-keep".into());
    let mut child = Command::new(&program)
        .arg(socket)
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(stream.try_clone()?)))
        .stdout(Stdio::null())
        .current_dir("/")
        .process_group(0)
        .spawn()
        .with_context(|| format!("cannot start {}", program.display()))?;
    std::thread::Builder::new()
        .name("jff-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

impl JffState {
    /// An app connected: directly, or through `jff-keep` when a rule says `keep-alive`.
    pub fn accept_client(&mut self, stream: UnixStream) {
        let process = crate::state::peer_pid(&stream).and_then(process_name);
        if process.is_some_and(|name| self.config.keep_alive_for(&name)) {
            match spawn(&stream) {
                Ok(()) => return,
                Err(err) => tracing::warn!("keep-alive: {err:#}, the app is not protected"),
            }
        }
        self.insert_client(stream);
    }
}

/// The name of process `pid`, as `ps` and `top` show it.
pub(crate) fn process_name(pid: u32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let name = name.trim_end_matches('\n');
    // The kernel cuts it at 15 bytes, the executable may have the rest.
    if name.len() == 15 {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
        let exe = exe.as_ref().and_then(|path| path.file_name()?.to_str());
        if let Some(full) = exe.filter(|exe| exe.starts_with(name)) {
            return Some(full.to_owned());
        }
    }
    Some(name.to_owned())
}
