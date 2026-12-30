//! The socket: connections, `watch` subscribers and `pointer-stream`.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use anyhow::{bail, Context};
use smithay::desktop::layer_map_for_output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use super::events::{self, ClickInfo, ClickTarget, Event, Group, GroupSet};
use super::lists::{surface_id, WindowId};
use super::parse::parse_request;
use super::request::Request;
use super::run::error_reply;
use crate::primitives::hwga;
use crate::protocol::layer_shell::Under;
use crate::state::JffState;

/// Requests longer than this are dropped.
const MAX_REQUEST: usize = 128 * 1024;

/// The most `pointer-stream` reads from a connection before it handles what it has: a client
/// sending without pause cannot keep the compositor in one read loop.
const MAX_STREAM_READ: usize = 64 * 1024;

/// Bytes of events a slow watcher can have waiting before it's dropped.
pub const MAX_PENDING: usize = 256 * 1024;

/// A watcher may send nothing but EOF. Past this, it's dropped (also keeps one client from
/// keeping the event loop busy reading what's ignored anyway).
const MAX_WATCH_INPUT: usize = 64 * 1024;

// ---- watchers ---------------------------------------------------------------------------------

/// Bytes waiting to be written to a watcher: what its socket didn't take yet.
pub struct Outbox {
    pub pending: VecDeque<u8>,
    limit: usize,
}

impl Outbox {
    pub fn new(limit: usize) -> Self {
        Self {
            pending: VecDeque::new(),
            limit,
        }
    }

    /// Queue `bytes`. Returns false (and queues nothing) when that would go over the limit.
    pub fn enqueue(&mut self, bytes: &[u8]) -> bool {
        if self.pending.len().saturating_add(bytes.len()) > self.limit {
            return false;
        }
        self.pending.extend(bytes);
        true
    }

    /// Write as much as `to` takes. A full socket (`WouldBlock`) isn't an error, the rest stays
    /// queued for the next try. Any other error means the watcher is gone.
    pub fn flush<W: Write>(&mut self, to: &mut W) -> io::Result<()> {
        while !self.pending.is_empty() {
            match to.write(self.pending.make_contiguous()) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

/// A client that sent `watch` and gets events (see `JffState::publish_events`).
pub struct Subscriber {
    pub id: u64,
    pub stream: UnixStream,
    pub groups: GroupSet,
    pub out: Outbox,
}

impl Subscriber {
    /// Queue `bytes` and write what the socket takes. False means drop this watcher.
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        if !self.out.enqueue(bytes) {
            tracing::warn!(
                "ipc watcher {} does not read its events (over {MAX_PENDING} bytes waiting), \
                 dropping it",
                self.id
            );
            return false;
        }
        self.flush()
    }

    /// Write what's queued. False means drop this watcher.
    pub fn flush(&mut self) -> bool {
        let mut conn: &UnixStream = &self.stream;
        match self.out.flush(&mut conn) {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!("ipc watcher {} is gone: {err}", self.id);
                false
            }
        }
    }

    /// The socket became readable or writable: look for EOF, write what's queued. Whatever the
    /// client sends is read and thrown away. False means drop this watcher.
    pub fn service(&mut self) -> bool {
        let mut conn: &UnixStream = &self.stream;
        let mut chunk = [0u8; 512];
        let mut total = 0usize;
        loop {
            match conn.read(&mut chunk) {
                // EOF: the client went away, or closed its sending side (which ends a watch).
                Ok(0) => return false,
                Ok(n) => {
                    total += n;
                    if total > MAX_WATCH_INPUT {
                        tracing::warn!("ipc watcher {} keeps sending, dropping it", self.id);
                        return false;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        self.flush()
    }
}

impl Drop for Subscriber {
    /// Hang up for real: the event loop holds another handle to the same socket (to be woken
    /// by it), so just dropping this one wouldn't make the client see EOF.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

// ---- the socket (compositor side) -------------------------------------------------------------

/// The directory the socket lives in: `$XDG_RUNTIME_DIR`, which only the user can reach, or
/// without it `<temp dir>/jff-<uid>`, a directory of ours with mode 0700 (the temp dir itself
/// is shared by everyone and a name in it can be taken by somebody else beforehand). The
/// private one is created when `create` is set (the compositor) and has to be a real
/// directory (not a link) of this user with mode exactly 0700 either way, else this is an
/// error and it is not used. The same code runs on both sides so that they agree on the path.
pub(crate) fn socket_dir(create: bool) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("jff-{uid}"));
    if create {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| format!("cannot create {}", dir.display()))
            }
        }
    }
    let meta = std::fs::symlink_metadata(&dir)
        .with_context(|| format!("cannot look at {}", dir.display()))?;
    if let Some(why) = crate::primitives::private_dir::problem(
        meta.file_type().is_dir(),
        meta.uid(),
        meta.mode(),
        uid,
    ) {
        bail!("{} cannot be used for the ipc socket: {why}", dir.display());
    }
    Ok(dir)
}

/// Where the socket for the Wayland display `display` goes.
fn socket_path(display: &str) -> anyhow::Result<PathBuf> {
    Ok(socket_dir(true)?.join(format!("jff.{display}.sock")))
}

/// Sets the umask of the process and puts the old one back when dropped, on every way out.
/// The umask is process-wide, so this is only for startup, before other threads create files
/// at the same time.
struct UmaskGuard(rustix::fs::Mode);

impl UmaskGuard {
    fn set(mask: u32) -> Self {
        Self(rustix::process::umask(rustix::fs::Mode::from_raw_mode(
            mask,
        )))
    }
}

impl Drop for UmaskGuard {
    fn drop(&mut self) {
        rustix::process::umask(self.0);
    }
}

/// Start listening and export `JFF_SOCKET`. Returns the socket's path, to delete on exit.
pub fn init(handle: &LoopHandle<'static, JffState>, display: &str) -> anyhow::Result<PathBuf> {
    let path = socket_path(display)?;
    // A socket file left behind by a crashed jff.
    let _ = std::fs::remove_file(&path);
    // `bind` creates the file with the mode the umask leaves, so make it 0600 from the start
    // instead of fixing it afterwards. The umask is process-wide: this runs during startup,
    // before anything else makes files, and the guard puts it back on every way out.
    let listener = {
        let _umask = UmaskGuard::set(0o177);
        UnixListener::bind(&path).with_context(|| format!("cannot listen on {}", path.display()))?
    };
    listener.set_nonblocking(true)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;

    let clients = handle.clone();
    handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => serve(&clients, stream),
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            tracing::warn!("ipc accept failed: {err}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to watch the ipc socket: {}", e.error))?;

    std::env::set_var("JFF_SOCKET", &path);
    tracing::info!("ipc on JFF_SOCKET={}", path.display());
    Ok(path)
}

/// Read one request from `stream` as it arrives, answer it, hang up. Except `watch`, which
/// answers with a snapshot and keeps the stream (see `start_watch`).
fn serve(handle: &LoopHandle<'static, JffState>, stream: UnixStream) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    // The closure needs the loop handle too (to register a watcher's socket).
    let loop_handle = handle.clone();
    let mut request: Vec<u8> = Vec::new();
    let result = handle.insert_source(
        Generic::new(stream, Interest::READ, Mode::Level),
        move |_, stream, state| {
            crate::zone!("ipc: request");
            let mut conn: &UnixStream = &**stream;
            let mut chunk = [0u8; 512];
            loop {
                let finished = match conn.read(&mut chunk) {
                    // The client is done sending: whatever came is the request.
                    Ok(0) => true,
                    Ok(n) => {
                        request.extend_from_slice(&chunk[..n]);
                        if request.len() > MAX_REQUEST {
                            return Ok(PostAction::Remove);
                        }
                        request.contains(&b'\n')
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Ok(PostAction::Remove),
                };
                if finished {
                    let text = String::from_utf8_lossy(&request);
                    let line = text.lines().next().unwrap_or("");
                    let reply = match parse_request(line) {
                        Ok(Request::Watch(groups)) => {
                            start_watch(&loop_handle, state, conn, &groups);
                            // Its own source took over, this one has nothing left to do.
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::PointerStream) => {
                            // Whatever the client already sent after the first line belongs
                            // to the stream.
                            let rest = request
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or_else(Vec::new, |i| request[i + 1..].to_vec());
                            let _ = conn.write_all(b"{\"ok\":true,\"stream\":\"pointer\"}\n");
                            start_pointer_stream(&loop_handle, conn, rest);
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::WindowStream(opts)) => {
                            start_window_stream_ipc(&loop_handle, state, conn, opts);
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::PhoneCast(opts)) => {
                            // Frames may already follow the request line.
                            let rest = request
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or_else(Vec::new, |i| request[i + 1..].to_vec());
                            crate::feature::phone_cast::start_phone_cast_ipc(
                                &loop_handle,
                                state,
                                conn,
                                opts,
                                rest,
                            );
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::Control(cmd)) => state
                            .control_request(cmd, crate::state::peer_pid(conn))
                            .unwrap_or_else(|message| error_reply(&message)),
                        Ok(parsed) => {
                            let quiet = parsed.leaves_screen_alone();
                            let reply = state.ipc_reply(parsed);
                            // a command may have moved, focused or changed anything (a ping
                            // or a query changes nothing: it must not cost a frame)
                            if !quiet {
                                state.queue_redraw_all();
                            }
                            reply
                        }
                        Err(message) => error_reply(&message),
                    };
                    // Replies are small: if the client can't take one, drop it.
                    let _ = conn.write_all(reply.as_bytes());
                    return Ok(PostAction::Remove);
                }
            }
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc client not served: {}", err.error);
    }
}

/// Make `conn` a watcher: write its snapshot, then keep it for `JffState::publish_events`.
///
/// The event loop gets its own handle to the socket, edge-triggered for reading and writing.
/// Reading tells us at once when the client hangs up (the watcher is forgotten without waiting
/// for the next event). Writing tells us when a socket that was full has room again, so events
/// that didn't fit go out even if jff is otherwise idle. Retrying on every loop iteration
/// instead would cost work while nothing changes, and would leave the tail of a burst unsent
/// until something else woke the loop.
fn start_watch(
    handle: &LoopHandle<'static, JffState>,
    state: &mut JffState,
    conn: &UnixStream,
    groups: &[Group],
) {
    let (Ok(kept), Ok(polled)) = (conn.try_clone(), conn.try_clone()) else {
        tracing::warn!("ipc watcher not served: cannot duplicate the socket");
        return;
    };
    let Some(id) = state.subscribe(kept, GroupSet::from_groups(groups)) else {
        return;
    };
    let result = handle.insert_source(
        Generic::new(polled, Interest::BOTH, Mode::Edge),
        move |_, _, state| {
            Ok(if state.subscriber_ready(id) {
                PostAction::Continue
            } else {
                // Gone, or dropped for being too slow: this handle closes with the source.
                PostAction::Remove
            })
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc watcher not served: {}", err.error);
        // Not watching its socket means nobody notices it going away: drop it now.
        if let Some(index) = state.subscribers.iter().position(|w| w.id == id) {
            state.subscribers.remove(index);
            state.subscribers_changed();
        }
    }
}

/// `pointer-stream`: keep `conn` and run the requests that come in on it, one per line.
///
/// For a remote mouse, where a connection, a reply and a redraw per request would cost more than
/// the move. A move that works gets no reply (an error does), every other request is answered. Everything that arrived since
/// the last time the loop looked is handled together: `move-cursor-rel` lines are added up into
/// one move, and any other request first applies the moves before it, so a move then a click
/// still clicks where the move ended. One redraw is queued for the whole batch.
fn start_pointer_stream(handle: &LoopHandle<'static, JffState>, conn: &UnixStream, first: Vec<u8>) {
    let Ok(polled) = conn.try_clone() else {
        tracing::warn!("ipc pointer stream not served: cannot duplicate the socket");
        return;
    };
    let mut pending = first;
    let result = handle.insert_source(
        Generic::new(polled, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut conn: &UnixStream = &**stream;
            let mut hung_up = false;
            let mut chunk = [0u8; 4096];
            while pending.len() < MAX_STREAM_READ {
                match conn.read(&mut chunk) {
                    Ok(0) => {
                        hung_up = true;
                        break;
                    }
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Ok(PostAction::Remove),
                }
            }

            // The complete lines (all of it once the client has hung up: the last line may
            // have no newline), the rest waits for the next read.
            let end = if hung_up {
                pending.len()
            } else {
                pending
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |i| i + 1)
            };
            let complete: Vec<u8> = pending.drain(..end).collect();
            if pending.len() > MAX_REQUEST {
                return Ok(PostAction::Remove);
            }

            let text = String::from_utf8_lossy(&complete);
            let mut rel = (0.0_f64, 0.0_f64);
            let mut ran = false;
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                match parse_request(line) {
                    Ok(Request::MoveCursorRel(dx, dy)) => {
                        rel.0 += f64::from(dx);
                        rel.1 += f64::from(dy);
                        ran = true;
                    }
                    Ok(Request::Watch(_) | Request::PointerStream) => {
                        let message = "watch and pointer-stream cannot run inside a pointer-stream";
                        let _ = conn.write_all(error_reply(message).as_bytes());
                    }
                    Ok(other) => {
                        if rel != (0.0, 0.0) {
                            state.move_cursor_rel(rel.0, rel.1);
                            rel = (0.0, 0.0);
                        }
                        // A move that works is not answered, anything else is: the client
                        // reads those in order, so `cursor-position` is also a barrier.
                        let silent = matches!(other, Request::MoveCursor(..));
                        let is_ping = matches!(other, Request::Ping);
                        let reply = state.ipc_reply(other);
                        if !is_ping {
                            ran = true;
                        }
                        if !silent || !reply.starts_with("{\"ok\":true") {
                            let _ = conn.write_all(reply.as_bytes());
                        }
                    }
                    Err(message) => {
                        let _ = conn.write_all(error_reply(&message).as_bytes());
                    }
                }
            }
            if rel != (0.0, 0.0) {
                state.move_cursor_rel(rel.0, rel.1);
            }
            if ran {
                state.queue_redraw_all();
            }
            Ok(if hung_up {
                PostAction::Remove
            } else {
                PostAction::Continue
            })
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc pointer stream not served: {}", err.error);
    }
}

/// `window-stream`: start the H.264 stream, send the initial JSON header, and keep watching the
/// IPC connection for client hangup (unless `detach` was requested for `ws=`).
fn start_window_stream_ipc(
    handle: &LoopHandle<'static, JffState>,
    state: &mut JffState,
    mut conn: &UnixStream,
    opts: crate::feature::window_stream::StreamOptions,
) {
    let (stream_id, detach) = match state.start_window_stream(conn, opts) {
        Ok(started) => started,
        Err(message) => {
            let _ = conn.write_all(error_reply(&message).as_bytes());
            return;
        }
    };
    if detach {
        return;
    }
    let Ok(polled) = conn.try_clone() else {
        state.stop_window_stream(stream_id);
        return;
    };
    let result = handle.insert_source(
        Generic::new(polled, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut conn: &UnixStream = &**stream;
            let mut buf = [0u8; 256];
            loop {
                match conn.read(&mut buf) {
                    Ok(0) => {
                        state.stop_window_stream(stream_id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        for word in buf[..n].split(|b| *b == b'\n') {
                            match crate::feature::window_stream::parse_stream_word(word) {
                                Some(crate::feature::window_stream::StreamWord::Keyframe) => {
                                    state.request_stream_keyframe(stream_id);
                                }
                                Some(crate::feature::window_stream::StreamWord::Bitrate(kbps)) => {
                                    state.set_stream_bitrate(stream_id, kbps);
                                }
                                None => {}
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.stop_window_stream(stream_id);
                        return Ok(PostAction::Remove);
                    }
                }
            }
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc window stream not served: {}", err.error);
        state.stop_window_stream(stream_id);
    }
}

impl JffState {
    /// Tell watchers what changed since the last call. Runs once per event-loop iteration and
    /// does nothing but one `is_empty()` check while nobody watches.
    ///
    /// The previous snapshot is only kept while somebody watches (the first watcher's snapshot
    /// is the starting point), so the first diff is against what that watcher was told. Writes
    /// never block: whatever a socket doesn't take stays in the watcher's `Outbox` and goes out
    /// when the event loop says the socket is writable again.
    pub fn publish_events(&mut self) {
        if self.subscribers.is_empty() {
            self.pending_events.clear();
            return;
        }
        let new = self.take_snapshot();
        // The usual pass (a video commits, nothing a watcher reads changed): no diff to build,
        // the maps and sets of `diff` are only worth it when something differs.
        if self.pending_events.is_empty() && self.last_snapshot.as_ref() == Some(&new) {
            return;
        }
        let mut events: Vec<Event> = match self.last_snapshot.take() {
            Some(old) => events::diff(&old, &new),
            None => Vec::new(),
        };
        // Clicks happened before whatever changed because of them.
        if !self.pending_events.is_empty() {
            let mut clicks = std::mem::take(&mut self.pending_events);
            clicks.append(&mut events);
            events = clicks;
        }
        self.last_snapshot = Some(new);
        if events.is_empty() {
            return;
        }

        // Written once, copied to every watcher that wants the group.
        let lines: Vec<(Group, String)> = events
            .iter()
            .map(|event| (event.group(), format!("{}\n", event.to_json())))
            .collect();
        self.subscribers.retain_mut(|watcher| {
            let mut bytes = Vec::new();
            for (group, line) in &lines {
                if watcher.groups.contains(*group) {
                    bytes.extend_from_slice(line.as_bytes());
                }
            }
            bytes.is_empty() || watcher.send(&bytes)
        });
        self.subscribers_changed();
    }

    /// The watcher-facing publishers for the event loop: IPC events, the toplevel lists, workspaces
    /// and capture colors, at most once per `EVENTS_MIN_GAP`.
    ///
    /// Every wakeup used to build a full snapshot (every window, popup, layer and output), diff
    /// it, and compare every window's title, and a video wakes the loop on every commit and
    /// every vblank. A pass that is turned away sets a timer, so the loop wakes once the wait
    /// is over and the last change still goes out on an idle screen (same pattern as
    /// `app_restore_flush_soon`).
    pub fn publish_paced(&mut self) {
        crate::zone!("publish_paced");
        if self.publish_due() {
            self.publish_events();
            self.publish_ext_foreign_toplevels();
            // The same gate: each of these walks every window, and the loop wakes at the input rate.
            self.publish_foreign_toplevels();
            self.publish_ext_foreign_toplevel_pidfds();
            self.publish_ext_workspaces();
            self.refresh_capture_colors();
        }
    }

    /// Skip the wait of [`Self::publish_paced`] once: watchers should hear about a window that
    /// opened or closed right away.
    pub fn publish_now(&mut self) {
        self.events_published_at = None;
    }

    /// Have the main loop say when it wakes up while hwga is on, and only then.
    pub fn watch_hwga_passes(&mut self) {
        match (hwga::is_on(), self.hwga_passes.take()) {
            (true, None) => {
                self.hwga_passes = self
                    .loop_handle
                    .insert_source(hwga::PassStart, |_, _, _| {})
                    .ok();
            }
            (false, Some(token)) => self.loop_handle.remove(token),
            (_, token) => self.hwga_passes = token,
        }
    }

    /// Whether the publishers may run now. If not, a timer wakes the loop when they may.
    fn publish_due(&mut self) -> bool {
        // Watchers (the shell's bar, taskbar, overview) don't need more than ~10 updates a
        // second, and each pass builds a full snapshot, so a video playing on any output
        // would otherwise pay for it at 30 Hz.
        const EVENTS_MIN_GAP: std::time::Duration = std::time::Duration::from_millis(100);
        let now = std::time::Instant::now();
        if let Some(last) = self.events_published_at {
            let waited = now.duration_since(last);
            if waited < EVENTS_MIN_GAP {
                if !self.events_timer_armed {
                    self.events_timer_armed = true;
                    let timer = smithay::reexports::calloop::timer::Timer::from_duration(
                        EVENTS_MIN_GAP - waited,
                    );
                    let armed = self.loop_handle.insert_source(timer, |_, _, state| {
                        state.events_timer_armed = false;
                        smithay::reexports::calloop::timer::TimeoutAction::Drop
                    });
                    if armed.is_err() {
                        self.events_timer_armed = false;
                    }
                }
                return false;
            }
        }
        self.events_published_at = Some(now);
        true
    }

    /// Queue a `config-reload` event for watchers. Costs one `is_empty()` check while nobody
    /// watches.
    pub fn note_config_reload(&mut self, error: Option<String>) {
        if self.subscribers.is_empty() {
            return;
        }
        self.pending_events.push(Event::ConfigReload { error });
    }

    /// Queue a `click` event for watchers: the button, where the pointer was, and what was
    /// under it (a window, a panel's namespace, a panel's menu, or nothing). Costs one
    /// `is_empty()` check while nobody watches.
    pub fn record_click(&mut self, button: u32, pos: (f64, f64), under: Option<&Under>) {
        if self.subscribers.is_empty() {
            return;
        }
        let target = match under {
            Some(Under::Window(window, _, _)) => ClickTarget::Window {
                id: window.user_data().get::<WindowId>().map(|id| id.0),
                app_id: window.toplevel().and_then(|t| {
                    with_states(t.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| {
                                d.lock().unwrap_or_else(|e| e.into_inner()).app_id.clone()
                            })
                    })
                }),
                title: window.toplevel().and_then(|t| {
                    with_states(t.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| d.lock().unwrap_or_else(|e| e.into_inner()).title.clone())
                    })
                }),
            },
            Some(Under::Layer(layer, surface, _)) => {
                let output = self
                    .outputs
                    .iter()
                    .find(|o| {
                        layer_map_for_output(o)
                            .layers()
                            .any(|l| l.wl_surface() == layer.wl_surface())
                    })
                    .map(|o| o.name());
                ClickTarget::Layer {
                    id: surface_id(layer.wl_surface()),
                    namespace: layer.namespace().to_string(),
                    layer: match layer.layer() {
                        Layer::Background => "background",
                        Layer::Bottom => "bottom",
                        Layer::Top => "top",
                        Layer::Overlay => "overlay",
                    }
                    .to_string(),
                    output,
                    // The press landed on a menu of the panel, not the panel itself.
                    popup: surface != layer.wl_surface(),
                }
            }
            Some(Under::Pip(..)) | None => ClickTarget::None,
        };
        self.pending_events.push(Event::Click(ClickInfo {
            button,
            x: pos.0.round() as i32,
            y: pos.1.round() as i32,
            target,
        }));
    }

    /// Forget the snapshot when the last watcher is gone.
    fn subscribers_changed(&mut self) {
        if self.subscribers.is_empty() {
            self.last_snapshot = None;
        }
    }

    /// Add a watcher and write its snapshot. Returns its id, or `None` when it couldn't be
    /// written to.
    fn subscribe(&mut self, stream: UnixStream, groups: GroupSet) -> Option<u64> {
        // Bring the other watchers up to date first. Then `last_snapshot` is the state right
        // now, the new watcher starts from it, and the next diff holds only what comes later:
        // nobody gets an event twice and nobody misses one.
        self.publish_events();
        let snapshot = match &self.last_snapshot {
            Some(snapshot) => snapshot.clone(),
            None => {
                let snapshot = self.take_snapshot();
                self.last_snapshot = Some(snapshot.clone());
                snapshot
            }
        };

        let id = self.next_subscriber_id;
        self.next_subscriber_id += 1;
        let mut watcher = Subscriber {
            id,
            stream,
            groups,
            out: Outbox::new(MAX_PENDING),
        };
        let line = format!("{}\n", snapshot.to_json(groups));
        if !watcher.send(line.as_bytes()) {
            drop(watcher);
            self.subscribers_changed();
            return None;
        }
        self.subscribers.push(watcher);
        tracing::debug!("ipc watcher {id} added, {} in all", self.subscribers.len());
        Some(id)
    }

    /// The socket of watcher `id` is readable or writable. Returns false when the watcher is
    /// gone (or was already), so the caller stops watching its socket.
    fn subscriber_ready(&mut self, id: u64) -> bool {
        crate::zone!("subscriber_ready");
        let Some(index) = self.subscribers.iter().position(|w| w.id == id) else {
            return false;
        };
        if self.subscribers[index].service() {
            return true;
        }
        self.subscribers.remove(index);
        self.subscribers_changed();
        false
    }
}
