use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use smithay::backend::renderer::ImportMemWl;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::wayland::socket::ListeningSocketSource;

use crate::config::{Action, Config, ConfigWatch, DirWatcher, CONFIG_WATCH_INTERVAL};
use crate::input::spawn_command;
use crate::state::JffState;

/// Where a panic message is written before the default hook prints it. Fixed so the file can be
/// read after a crash that aborts (a panic in a `resource_destructor` aborts instead of
/// unwinding, and the message would otherwise only be on stderr, which a display manager or a
/// systemd user unit may not keep). One line per panic, appended.
///
/// `$XDG_STATE_HOME/jff-wm/panic.log`, else `$XDG_RUNTIME_DIR/jff-panic.log`, else
/// `/tmp/jff-panic.log`. The last is a shared folder, which is why the file is opened with
/// `O_NOFOLLOW`.
fn panic_log_path() -> PathBuf {
    crate::desk::session_store::state_file("panic.log")
        .or_else(|| {
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("jff-panic.log"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp/jff-panic.log"))
}

/// Installed once, first thing. The default hook still runs: it prints the message and
/// backtrace to stderr as usual, and this only copies the message to [`panic_log_path`] first.
fn install_panic_hook() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_owned());
            let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".to_owned()
            };
            let line = format!(
                "{} panicked at {location}: {message}\n",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            );
            let path = panic_log_path();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)
                .and_then(|mut f| {
                    use std::io::Write;
                    f.write_all(line.as_bytes())
                });
            // Still print it the way Rust does, and still honour RUST_BACKTRACE.
            default(info);
        }));
    });
}

/// `jff 0.0.1 (rev abc1234-dirty, built 2026-11-24 17:30:00 -0300)`, which build this is.
pub fn version_line() -> String {
    format!(
        "jff {} (rev {}, built {})",
        env!("CARGO_PKG_VERSION"),
        env!("JFF_REV"),
        env!("JFF_BUILT")
    )
}

/// What `jff --help` prints.
fn help_text() -> String {
    format!(
        "{version}

Usage:
  jff                       start the compositor
  jff COMMAND               start it and launch COMMAND right away
  jff msg [OPTIONS] ...     talk to the running compositor (`jff msg help` lists the commands)
  jff check-config [FILE]   check a config file (default: the one jff loads) and exit
  jff --init-config [--force]
                            write the starter config where jff loads it from and exit; a file
                            that is there stays (--force moves it to config.kdl.bak first)
  jff -V, --version         print the version and exit
  jff -h, --help            print this help and exit

Environment:
  JFF_CONFIG     config file (default: $XDG_CONFIG_HOME/jff/config.kdl, else ~/.config/jff/config.kdl)
  JFF_BACKEND    `winit` or `tty` (default: winit when a Wayland or X11 session is around, else tty)
  JFF_SUPERVISE  `0`: a crash ends the session, `1`: start again after one when nested too
                 (default: start again, up to twice a minute, on a monitor)
  JFF_HWGA       `1`: measure from the start, see `jff msg hwga`
  JFF_TERMINAL   terminal for `Terminal=true` entries and the terminal action (then TERMINAL, then alacritty)
  JFF_SOCKET     IPC socket `jff msg` talks to (set by the compositor for what it starts)
  RUST_LOG       log filter on stderr (default: info)

Files:
  {panic_log}   one line per panic, appended
",
        version = version_line(),
        panic_log = panic_log_path().display(),
    )
}

/// How much may wait for a client that does not read.
const CLIENT_BUFFER: usize = 1024 * 1024;

/// A game that loads does not read its events for a while. Unless told otherwise libwayland
/// drops it once 4 KiB wait, which is a moment of moving the mouse. Asked for by name: it is new
/// in libwayland 1.23, and jff has to start with an older one too.
fn allow_busy_clients(display: &Display<JffState>) {
    type SetMax = unsafe extern "C" fn(*mut c_void, usize);
    let name = c"wl_display_set_default_max_buffer_size";
    // SAFETY: a lookup in the library that is loaded already, which stays loaded.
    let found = unsafe {
        let flags = libc::RTLD_LAZY | libc::RTLD_NOLOAD;
        let library = libc::dlopen(c"libwayland-server.so.0".as_ptr(), flags);
        if library.is_null() {
            library
        } else {
            libc::dlsym(library, name.as_ptr())
        }
    };
    if found.is_null() {
        tracing::info!("libwayland is older than 1.23: apps that hang can lose their connection");
        return;
    }
    // SAFETY: that is its signature, and the display outlives the call.
    unsafe {
        let set_max = std::mem::transmute::<*mut c_void, SetMax>(found);
        set_max(
            display.handle().backend_handle().display_ptr().cast(),
            CLIENT_BUFFER,
        );
    }
}

pub fn run() -> anyhow::Result<()> {
    install_panic_hook();

    let args: Vec<String> = std::env::args().collect();

    // `jff --help` prints the usage and exits, it never starts the compositor (or a client
    // named `--help`).
    if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
        print!("{}", help_text());
        return Ok(());
    }

    // `jff --version` says which build this is and exits, it never starts the compositor.
    if matches!(args.get(1).map(String::as_str), Some("--version" | "-V")) {
        println!("{}", version_line());
        return Ok(());
    }

    // `jff msg ...` only talks to a running instance, it never starts one.
    if args.get(1).map(String::as_str) == Some("msg") {
        std::process::exit(crate::ipc::client(&args[2..])?);
    }

    // `jff --init-config` writes the starter config. It doesn't start the compositor.
    if args.get(1).map(String::as_str) == Some("--init-config") {
        std::process::exit(init_config(&args[2..]));
    }

    // `jff check-config [FILE]` looks at a config file and says what's wrong with it. It doesn't
    // start the compositor.
    if args.get(1).map(String::as_str) == Some("check-config") {
        std::process::exit(check_config(&args[2..]));
    }

    // On a monitor this process only watches the compositor, see `supervise`.
    if super::supervise::wanted() {
        std::process::exit(super::supervise::run(&args[1..])?);
    }
    let started_again = super::supervise::adopt();
    crate::primitives::i18n::init();

    // Before the logger and anything that starts a thread: they inherit this priority.
    let priority = crate::app::priority::raise();
    crate::logging::init();
    crate::profiling::init();
    crate::app::open_files::raise();
    if std::env::var_os("JFF_HWGA").is_some_and(|v| v == "1") {
        crate::primitives::hwga::set_on(true);
    }
    tracing::info!("{}", version_line());
    crate::app::priority::log(priority);
    // Apps an earlier jff froze and did not get to thaw (it crashed): before anything starts.
    crate::feature::freeze::thaw_stale();

    if let Some(why) = started_again {
        tracing::info!("started again: {why:?}");
    }

    let mut event_loop: EventLoop<JffState> = EventLoop::try_new()?;
    let display: Display<JffState> = Display::new()?;
    allow_busy_clients(&display);

    // SIGTERM (what `wayland-logout` and a service manager send), SIGINT and SIGHUP end the
    // event loop, so what comes after it runs: the satellite is stopped, the session and the
    // display are closed in order. Without this the process dies on the spot and its clients
    // see the connection vanish (xwayland-satellite panics on it).
    let (signal_rx, signal_tx) = std::os::unix::net::UnixStream::pair()?;
    signal_rx.set_nonblocking(true)?;
    signal_tx.set_nonblocking(true)?;
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::low_level::pipe::register(signal, signal_tx.try_clone()?)?;
    }
    event_loop.handle().insert_source(
        Generic::new(signal_rx, Interest::READ, Mode::Level),
        |_, stream, state| {
            let mut buf = [0u8; 16];
            while matches!((&**stream).read(&mut buf), Ok(n) if n > 0) {}
            tracing::info!("signal received, shutting down");
            // Before the clients, which may be going too, take their windows with them.
            state.app_restore_finish();
            state.loop_signal.stop();
            Ok(PostAction::Continue)
        },
    )?;

    let mut startup_error = None;
    let config = Config::load().unwrap_or_else(|err| {
        tracing::warn!("invalid config, using defaults: {err:#}");
        startup_error = Some(format!("{err:#}"));
        Config::default()
    });
    // The log file is a config setting, so it can only start now. What was logged before this
    // (reading the file) went to stderr only.
    crate::logging::apply(config.log());
    crate::render::effects::rounded::set_maximize_fill(config.maximize_fill());
    crate::primitives::theme::set(*config.theme());

    // Remember the file as it is read now, so saving it later is noticed.
    let config_watch = ConfigWatch::new(Config::stamp());
    match Config::path() {
        Some(path) => tracing::info!("watching {} for changes", path.display()),
        None => tracing::info!("no config path, not watching for changes"),
    }

    let (backend, winit_loop, outputs) = super::init(&event_loop.handle(), &config)?;
    let mut state = JffState::new(
        display.handle(),
        event_loop.get_signal(),
        event_loop.handle(),
        backend,
        outputs,
        config,
    );

    // wl_shm offers the formats the renderer can upload (the likes of ABGR8888 and
    // XRGB2101010 besides the two every client has), so clients that draw in them need no
    // conversion first.
    let shm_formats: Vec<_> = state.backend.renderer().shm_formats().collect();
    state.shm_state.update_formats(shm_formats.iter().copied());
    // A client can only make a buffer in a format wl_shm offers, so that is also what picture
    // formats a capture can ask for are picked from.
    state.image_copy.offer_hdr_formats(&shm_formats);
    // Monitor captures can also go straight into a client's dmabuf, on the TTY backend.
    state.offer_capture_dmabuf();

    // outputs are described by their ICC profile, if the config gives them one
    crate::protocol::color_management::sync_output_color(&mut state);

    // wp_drm_lease_device_v1 needs the display, which the backend was made without
    if let super::Backend::Tty(tty) = &mut state.backend {
        tty.init_leasing(&state.display_handle);
    }
    if started_again == Some(super::supervise::Again::Crashed) {
        let log = panic_log_path();
        state.show_error(
            "jff crashed and was started again",
            &format!("If it left a message, it is in {}", log.display()),
        );
    }
    if let Some(why) = startup_error {
        state.show_error("Config error, using defaults", &why);
    } else if !state.warn_config_skipped() {
        state.warn_hdr_hidden();
    }

    let socket = ListeningSocketSource::new_auto()?;
    let socket_name = socket.socket_name().to_os_string();
    event_loop
        .handle()
        .insert_source(socket, |stream, _, state| {
            crate::zone!("accept_client");
            state.accept_client(stream)
        })?;

    event_loop.handle().insert_source(
        Generic::new(display, Interest::READ, Mode::Level),
        |_, display, state| {
            crate::zone!("dispatch_clients");
            state.begin_client_batch();
            // SAFETY: the display is never dropped while the loop is running.
            let dispatched = unsafe { display.get_mut().dispatch_clients(state) };
            if let Err(err) = dispatched {
                // A client that breaks the protocol is disconnected inside the dispatch, so an
                // error here means the display itself is broken. The source is level-triggered:
                // carrying on would spin on the same error. End the session the way a signal
                // does, instead of panicking and losing every window without the cleanup.
                tracing::error!("wayland display dispatch failed, shutting down: {err}");
                state.app_restore_finish();
                state.loop_signal.stop();
                return Ok(PostAction::Remove);
            }
            // Smithay does not report the owner of the clipboard going away.
            state.clipboard_check_owner();
            // `done` of an information object destroys it, so it can't go out mid-request.
            crate::protocol::color_management::flush_pending_info(state);
            crate::protocol::color_management::refresh_feedbacks(state);
            state.refresh_capture_colors();
            state.redraw_after_batch();
            Ok(PostAction::Continue)
        },
    )?;

    // Apply the config when the file is saved.
    watch_config(&event_loop.handle(), config_watch)?;

    // The insert error holds the winit loop, which isn't Send, so anyhow can't wrap it directly.
    if let Some(winit_loop) = winit_loop {
        event_loop
            .handle()
            .insert_source(winit_loop, |event, _, state| state.on_winit_event(event))
            .map_err(|e| anyhow::anyhow!("failed to insert winit event source: {}", e.error))?;
    }

    std::env::set_var("WAYLAND_DISPLAY", &socket_name);
    tracing::info!(
        "listening on WAYLAND_DISPLAY={}",
        socket_name.to_string_lossy()
    );

    let ipc_socket = match crate::ipc::init(&event_loop.handle(), &socket_name.to_string_lossy()) {
        Ok(path) => Some(path),
        Err(err) => {
            tracing::warn!("ipc disabled: {err:#}");
            None
        }
    };

    let keep_socket = socket_name.to_string_lossy();
    if let Err(err) = crate::feature::keep::init(&event_loop.handle(), &keep_socket) {
        tracing::warn!("keep-alive disabled: {err:#}");
    }

    // xwayland-satellite is optional, when present it exports DISPLAY for spawned apps.
    state.start_xwayland(&keep_socket);

    // Has to run after the satellite so DISPLAY ends up in the exported environment.
    crate::feature::portals::setup(state.backend.is_tty());
    crate::feature::power::sync(state.config.power_key(), state.backend.is_tty());

    // Last on purpose: autostart programs should see WAYLAND_DISPLAY, DISPLAY and the portal vars.
    for action in state.config.autostart() {
        match action {
            Action::Spawn(args) => {
                if let Some((command, rest)) = args.split_first() {
                    tracing::info!("autostart: {command}");
                    spawn_command(command, rest);
                }
            }
            Action::SpawnShell(line) => {
                tracing::info!("autostart: sh -c {line:?}");
                spawn_command("sh", &["-c".to_string(), line.clone()]);
            }
            _ => {}
        }
    }

    // `restore-apps`: the apps of the last session. After autostart, so what autostart starts is
    // not started twice. The list of installed apps is read on another thread, so this waits
    // for it on a timer instead of holding up the start.
    state.app_restore.same_session = started_again.is_some();
    state.app_restore_begin();
    if state.app_restore_pending() {
        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(crate::feature::app_restore::POLL),
                |_, _, state| {
                    if state.app_restore_poll() {
                        TimeoutAction::Drop
                    } else {
                        TimeoutAction::ToDuration(crate::feature::app_restore::POLL)
                    }
                },
            )
            .map_err(|e| anyhow::anyhow!("failed to insert the app restore timer: {}", e.error))?;
    }

    // `jff <cmd>` launches a client right away.
    if let Some(cmd) = std::env::args().nth(1) {
        spawn_command(&cmd, &[]);
    }

    state.start_rendering();

    let watchdog = crate::app::watchdog::start(&event_loop.handle());
    state.watch_hwga_passes();
    let mut slow_logged: Option<Instant> = None;
    event_loop.run(None, &mut state, |state| {
        end_of_pass(state);
        if let Some(slow) = crate::primitives::hwga::end_pass() {
            // `jff msg hwga` keeps the slowest ones, however many there are.
            if slow_logged.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
                tracing::warn!("hwga: slow pass, {slow}");
                slow_logged = Some(Instant::now());
            }
        }
    })?;

    drop(watchdog);

    // Nothing stays frozen behind a session that ended in order.
    state.thaw_all_frozen();

    // Before the satellite and the display go: their windows are still there to be counted.
    state.app_restore_finish();

    if let Some(path) = ipc_socket {
        let _ = std::fs::remove_file(path);
    }

    // Before the display goes away: the satellite is a client of it.
    state.xwayland.stop();

    Ok(())
}

/// `jff --init-config [--force]`: write the starter config to the place jff loads its config
/// from. The installer runs it. An existing file is left alone: the user's config is never
/// replaced by accident, and `--force` keeps the old one as `config.kdl.bak`.
fn init_config(args: &[String]) -> i32 {
    use std::io::Write;

    let force = match args {
        [] => false,
        [flag] if flag == "--force" => true,
        _ => {
            eprintln!("usage: jff --init-config [--force]");
            return 2;
        }
    };
    let Some(path) = Config::path() else {
        eprintln!("no config path: JFF_CONFIG, XDG_CONFIG_HOME and HOME are all unset");
        return 2;
    };
    if !force && std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) {
        println!(
            "{}: already there, left alone (`jff --init-config --force` replaces it)",
            path.display()
        );
        return 0;
    }
    // jff-settings and jfshell are installed next to this executable.
    let Some(bindir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
    else {
        eprintln!("cannot tell which directory the jff executable is in");
        return 1;
    };
    if let Some(dir) = path.parent() {
        if let Err(err) = std::fs::create_dir_all(dir) {
            eprintln!("{}: error: {err}", dir.display());
            return 1;
        }
    }
    if path.exists() {
        let backup = path.with_extension("kdl.bak");
        if let Err(err) = std::fs::rename(&path, &backup) {
            eprintln!("{}: error: {err}", backup.display());
            return 1;
        }
        println!("{}: the old file is kept here", backup.display());
    }
    let text = crate::config::starter_config(&bindir.to_string_lossy());
    // `create_new`: never write over a file that appeared in the meantime.
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    match written {
        Ok(()) => {
            println!("{}: written, edit it and save to reload", path.display());
            0
        }
        Err(err) => {
            let _ = std::fs::remove_file(&path);
            eprintln!("{}: error: {err}", path.display());
            1
        }
    }
}

/// Runs `jff check-config`. Reads FILE (or the config jff would normally load) and says if it
/// works. Errors go to stderr, warnings to stdout. Exit code is 0 if the config loads (warnings
/// or no file at all are fine), 1 if it doesn't, 2 if the command line is wrong.
fn check_config(args: &[String]) -> i32 {
    let (path, explicit) = match args {
        [] => (Config::path(), false),
        [file] => (Some(PathBuf::from(file)), true),
        _ => {
            eprintln!("usage: jff check-config [FILE]");
            return 2;
        }
    };
    let Some(path) = path else {
        eprintln!("no config path: JFF_CONFIG, XDG_CONFIG_HOME and HOME are all unset");
        return 2;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && !explicit => {
            println!(
                "{}: no file, the built-in defaults are used",
                path.display()
            );
            return 0;
        }
        Err(err) => {
            eprintln!("{}: error: {err}", path.display());
            return 1;
        }
    };
    // the files it includes are part of it
    let text = match crate::config::expand_includes(&path, &text) {
        Ok((text, _files)) => text,
        Err(err) => {
            eprintln!("{}: error: {err:#}", path.display());
            return 1;
        }
    };
    match Config::check_text(&text) {
        Ok(warnings) if warnings.is_empty() => {
            println!("{}: ok", path.display());
            0
        }
        Ok(warnings) => {
            for warning in &warnings {
                println!("{}: warning: {warning}", path.display());
            }
            println!("{}: ok, with {} warning(s)", path.display(), warnings.len());
            0
        }
        Err(err) => {
            eprintln!("{}: error: {err:#}", path.display());
            1
        }
    }
}

/// How long after something happened to the config file it is looked at first. The second look,
/// [`CONFIG_WATCH_INTERVAL`] later, is the one that has to find it unchanged.
const CONFIG_FIRST_LOOK: Duration = Duration::from_millis(100);

/// What follows the config file: [`DirWatcher`] says when something happened to it, and the
/// settle logic of [`ConfigWatch`] says when it has been saved for good.
struct ConfigWatcher {
    watch: RefCell<ConfigWatch>,
    /// `None` where inotify can't be had: the file is looked at twice a second, then.
    dirs: RefCell<Option<DirWatcher>>,
    /// A timer is looking at the file until it holds still.
    checking: Cell<bool>,
}

/// Apply the config when the file is saved. Nothing runs while the file is left alone: inotify
/// on the directories of the file and of the files it includes (not on the file, which an editor
/// that saves by replacing it would lose) wakes a timer that checks the file until it holds
/// still. Without inotify it looks at the file twice a second.
fn watch_config(
    handle: &LoopHandle<'static, JffState>,
    config_watch: ConfigWatch,
) -> anyhow::Result<()> {
    let mut dirs = match DirWatcher::new() {
        Ok(dirs) => Some(dirs),
        Err(err) => {
            tracing::warn!("inotify is not available ({err}), looking at the config file");
            None
        }
    };
    if dirs
        .as_mut()
        .is_some_and(|dirs| dirs.watch(&Config::watched_files()) == 0)
    {
        tracing::warn!("cannot watch the directory of the config file, looking at the file");
        dirs = None;
    }
    let wake = dirs.as_ref().and_then(|dirs| dirs.poll_fd().ok());
    if wake.is_none() {
        dirs = None;
    }
    let watcher = Rc::new(ConfigWatcher {
        watch: RefCell::new(config_watch),
        dirs: RefCell::new(dirs),
        checking: Cell::new(false),
    });
    let Some(wake) = wake else {
        return poll_config(handle, watcher);
    };
    let woken = watcher.clone();
    handle
        .insert_source(
            Generic::new(wake, Interest::READ, Mode::Level),
            move |_, _, state| {
                let mut drained = crate::config::Drained::default();
                let mut lost = false;
                if let Some(dirs) = woken.dirs.borrow_mut().as_mut() {
                    drained = dirs.drain();
                    // The directories are not the same any more (or events were lost).
                    lost = drained.rewatch && dirs.watch(&Config::watched_files()) == 0;
                }
                if lost {
                    // The directory is gone. Only looking at the file will see it come back.
                    tracing::warn!("the config directory is gone, looking at the config file");
                    *woken.dirs.borrow_mut() = None;
                    if let Err(err) = poll_config(&state.loop_handle, woken.clone()) {
                        tracing::warn!("config changes are not followed: {err:#}");
                    }
                    return Ok(PostAction::Remove);
                }
                if drained.changed {
                    look_at_config(&state.loop_handle, &woken);
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to insert the config watcher: {}", e.error))?;
    Ok(())
}

/// Look at the config file now, and again until it holds still (or is back to what was loaded).
fn look_at_config(handle: &LoopHandle<'static, JffState>, watcher: &Rc<ConfigWatcher>) {
    if watcher.checking.replace(true) {
        return;
    }
    let timer_watcher = watcher.clone();
    let started = handle.insert_source(
        Timer::from_duration(CONFIG_FIRST_LOOK),
        move |_, _, state| {
            let w = &timer_watcher;
            let reload = w.watch.borrow_mut().poll(Config::stamp());
            if reload {
                tracing::info!("config file changed");
                state.reload_config();
                // it may include other files now
                if let Some(dirs) = w.dirs.borrow_mut().as_mut() {
                    dirs.watch(&Config::watched_files());
                }
            }
            if w.watch.borrow().is_settling() {
                TimeoutAction::ToDuration(CONFIG_WATCH_INTERVAL)
            } else {
                w.checking.set(false);
                TimeoutAction::Drop
            }
        },
    );
    if let Err(err) = started {
        watcher.checking.set(false);
        tracing::warn!("cannot look at the config file: {}", err.error);
    }
}

/// Look at the config file twice a second, for good: one stat of the file and of what it
/// includes, where inotify can't tell.
fn poll_config(
    handle: &LoopHandle<'static, JffState>,
    watcher: Rc<ConfigWatcher>,
) -> anyhow::Result<()> {
    handle
        .insert_source(
            Timer::from_duration(CONFIG_WATCH_INTERVAL),
            move |_, _, state| {
                if watcher.watch.borrow_mut().poll(Config::stamp()) {
                    tracing::info!("config file changed");
                    state.reload_config();
                }
                TimeoutAction::ToDuration(CONFIG_WATCH_INTERVAL)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to insert the config watcher: {}", e.error))?;
    Ok(())
}

/// What the main loop does after the events of each pass.
fn end_of_pass(state: &mut JffState) {
    crate::zone!("event loop tick");
    // Settle the state first (popups, focus, resize...), then publish it to clients.
    state.popups.cleanup();
    state.refresh_overlays();
    state.update_keyboard_focus();
    // After the focus settled: a half-done accent, emoji or tap-hold ends cleanly.
    state.key_engine_tick();
    state.settle_pointer_focus();
    state.sync_pointer_mods();
    state.note_wake();
    state.reap_globals();
    state.update_resize();
    state.update_idle_inhibited();
    state.idle_dpms_tick();
    state.service_session_lock();
    state.auto_open_overview();
    state.osk_tick();
    state.share_window_list();
    state.publish_paced();
    state.stop_sharing_window_list();
    state.service_image_copy();
    state.service_wlr_screencopy();
    state.service_window_streams();
    // Last, so the frame is made from the state the steps above settled. A monitor draws
    // here only if something asked for it (commit, input, animation, vblank).
    state.redraw_queued_outputs();
    state.free_unused_gpu_memory();
    crate::zone!("flush_clients");
    let _ = state.display_handle.flush_clients();
}
