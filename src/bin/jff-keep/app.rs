//! One app: its connection, the one to jff behind it, and the way back after jff died.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::time::{clock_gettime, ClockId};
use wayland_client::backend::protocol::{AllowNull, ArgumentType, Interface};

use crate::object::{replace, Args, Made, Object, Ref, Request};
use crate::protocols;
use crate::sync::{self, Point, Points};
use crate::wire::{message, Arg, Message, Wire};

/// Ids from here on are made by the compositor.
const SERVER_IDS: u32 = 0xff00_0000;
/// How long an app is held without a jff.
const PATIENCE: Duration = Duration::from_secs(60);
/// The lifetime of a pointer constraint that ends with its first use.
const ONESHOT: u32 = 1;
const RETRY: Duration = Duration::from_millis(50);

/// The connection to one jff.
struct Jff {
    wire: Wire,
    socket: SocketId,
    objects: HashMap<u32, Ref>,
    free: Vec<u32>,
    next: u32,
    /// jff-keep's own registry and the callback that ends its first list.
    registry: Ref,
    listed: Ref,
    ready: bool,
}

impl Jff {
    /// `app` goes along, so jff knows whose windows these are.
    fn connect(path: &Path, app: &Wire, returning: bool) -> anyhow::Result<Self> {
        let socket = socket_id(path)?;
        let stream = UnixStream::connect(path)?;
        ensure!(socket_id(path)? == socket, "jff is just starting");
        let mut jff = Self {
            wire: Wire::new(stream)?,
            socket,
            objects: HashMap::new(),
            free: Vec::new(),
            next: 2,
            registry: Object::new(protocols::registry(), 1, 0, 0),
            listed: Object::new(protocols::callback(), 1, 0, 0),
            ready: false,
        };
        let app = app.fd().try_clone_to_owned()?;
        jff.wire.greet(if returning { b'r' } else { b'n' }, app);
        let (registry, listed) = (jff.registry.clone(), jff.listed.clone());
        let id = jff.add(&registry);
        jff.wire.push(1, 1, &[Arg::New(id)]);
        let id = jff.add(&listed);
        jff.wire.push(1, 0, &[Arg::New(id)]);
        Ok(jff)
    }

    fn add(&mut self, object: &Ref) -> u32 {
        let id = self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        });
        object.jff_id.set(id);
        self.objects.insert(id, object.clone());
        id
    }
}

/// Tells one jff from the next: each makes its socket anew.
type SocketId = (u64, i64, i64);

fn socket_id(path: &Path) -> std::io::Result<SocketId> {
    let meta = std::fs::metadata(path)?;
    Ok((meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

struct Global {
    /// Its name towards the app, the same for every jff.
    name: u32,
    iface: &'static Interface,
    version: u32,
    /// Its name in the jff of now.
    jff_name: Option<u32>,
}

struct App {
    wire: Wire,
    path: PathBuf,
    jff: Option<Jff>,
    /// The last jff that answered.
    last: Option<SocketId>,
    display: Ref,
    objects: HashMap<u32, Ref>,
    globals: Vec<Global>,
    next_global: u32,
    next_server_id: u32,
    orders: u64,
    identities: Identities,
}

/// Every jff counts its image descriptions from the start, for the app no number may come twice.
#[derive(Default)]
struct Identities {
    base: u64,
    top: u64,
}

impl Identities {
    fn next(&mut self, args: &mut Args) {
        let (high, low) = match args.as_slice() {
            [Arg::Word(high), Arg::Word(low)] => (u64::from(*high), *low),
            [Arg::Word(low)] => (0, *low),
            _ => return,
        };
        let identity = (high << 32 | u64::from(low)) + self.base;
        self.top = self.top.max(identity);
        if args.len() == 2 {
            args[0] = Arg::Word((identity >> 32) as u32);
        }
        if let Some(last) = args.last_mut() {
            *last = Arg::Word(identity as u32);
        }
    }
}

pub fn run(stream: UnixStream, path: PathBuf) -> anyhow::Result<()> {
    let display = Object::new(protocols::display(), 1, 1, 0);
    let mut app = App {
        wire: Wire::new(stream)?,
        jff: None,
        last: None,
        objects: HashMap::from([(1, display.clone())]),
        display,
        globals: Vec::new(),
        next_global: 1,
        next_server_id: SERVER_IDS,
        orders: 0,
        identities: Identities::default(),
        path,
    };
    let jff = Jff::connect(&app.path, &app.wire, false).context("jff is not there")?;
    app.set_jff(jff);
    // The app may only look around once the globals are known.
    let mut greeted = false;
    // Since when no jff answers.
    let mut alone = Instant::now();

    loop {
        if app.live() {
            greeted = true;
            alone = Instant::now();
        }
        let jff_open = app.jff.as_mut().is_none_or(|jff| jff.wire.flush());
        if !app.wire.flush() {
            return Ok(());
        }
        if !jff_open {
            app.lost();
            continue;
        }

        let mut app_flags = PollFlags::empty();
        let mut jff_flags = PollFlags::empty();
        if greeted && !app.jff.as_ref().is_some_and(|jff| jff.wire.is_full()) {
            app_flags |= PollFlags::IN;
        }
        if !app.wire.is_full() {
            jff_flags |= PollFlags::IN;
        }
        if app.wire.has_output() {
            app_flags |= PollFlags::OUT;
        }
        if app.jff.as_ref().is_some_and(|jff| jff.wire.has_output()) {
            jff_flags |= PollFlags::OUT;
        }
        let (from_app, from_jff) = app.wait(app_flags, jff_flags)?;

        if from_jff && !app.read_jff()? {
            if !greeted {
                bail!("jff closed the connection");
            }
            app.lost();
        }
        if from_app && !app.read_app()? {
            return Ok(());
        }
        if app.jff.is_none() {
            if alone.elapsed() > PATIENCE {
                bail!("jff did not come back");
            }
            if let Ok(jff) = Jff::connect(&app.path, &app.wire, true) {
                app.set_jff(jff);
            }
        }
    }
}

impl App {
    fn set_jff(&mut self, mut jff: Jff) {
        self.display.jff_id.set(1);
        jff.objects.insert(1, self.display.clone());
        self.jff = Some(jff);
    }

    /// Whether requests can go through to jff.
    fn live(&self) -> bool {
        self.jff.as_ref().is_some_and(|jff| jff.ready)
    }

    /// Wait for either side. A side that hung up counts as readable.
    fn wait(&self, app: PollFlags, jff: PollFlags) -> anyhow::Result<(bool, bool)> {
        let readable = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
        let app_fd = self.wire.fd();
        let mut fds = vec![PollFd::from_borrowed_fd(app_fd, app)];
        if let Some(behind) = &self.jff {
            fds.push(PollFd::from_borrowed_fd(behind.wire.fd(), jff));
        }
        let retry = Timespec::try_from(RETRY)?;
        let timeout = self.jff.is_none().then_some(&retry);
        match poll(&mut fds, timeout) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
        Ok((
            fds[0].revents().intersects(readable),
            fds.get(1)
                .is_some_and(|fd| fd.revents().intersects(readable)),
        ))
    }

    fn order(&mut self) -> u64 {
        self.orders += 1;
        self.orders
    }

    /// Whether the app still knows `object` under its id.
    fn is_known(&self, object: &Ref) -> bool {
        self.objects
            .get(&object.app_id.get())
            .is_some_and(|known| Rc::ptr_eq(known, object))
    }

    // From the app.

    fn read_app(&mut self) -> anyhow::Result<bool> {
        let open = self.wire.read();
        while let Some(message) = self.wire.next()? {
            self.request(&message)?;
        }
        Ok(open)
    }

    fn request(&mut self, wire: &Message) -> anyhow::Result<()> {
        let object = self
            .objects
            .get(&wire.id)
            .context("unknown object")?
            .clone();
        let desc = message(object.iface, object.iface.requests, wire.opcode)?;
        let mut made = None;
        let mut args = Args::new();
        for arg in self.wire.decode(wire, desc)? {
            args.push(match arg {
                Arg::Word(value) => Arg::Word(value),
                Arg::Str(text) => Arg::Str(text),
                Arg::Array(bytes) => Arg::Array(bytes),
                Arg::Fd(fd) => Arg::Fd(fd),
                Arg::Object(None) => Arg::Object(None),
                Arg::Object(Some(id)) => Arg::Object(Some(
                    self.objects.get(&id).context("unknown argument")?.clone(),
                )),
                Arg::New(id) => {
                    let iface = desc.child_interface.context("untyped object")?;
                    let new = Object::new(iface, object.version, id, self.order());
                    made = Some(new.clone());
                    Arg::New(new)
                }
                Arg::NewAny(name, version, id) => {
                    let iface = protocols::global(&name).context("unknown global")?;
                    let new = Object::new(iface, version, id, self.order());
                    made = Some(new.clone());
                    Arg::NewAny(name, version, new)
                }
            });
        }
        let request = Request {
            name: desc.name,
            opcode: wire.opcode,
            args: Rc::new(args),
        };
        if let Some(new) = &made {
            *new.made_by.borrow_mut() = Some(Made::new(&object, &request));
            self.objects.insert(new.app_id.get(), new.clone());
        }

        if desc.is_destructor {
            object.alive.set(false);
            // Without a jff that has it, nobody else tells the app its id is free.
            if object.app_id.get() >= SERVER_IDS || !object.in_jff() {
                self.forget(&object);
            }
            self.send_jff(&object, &request);
            return Ok(());
        }

        match (object.iface.name, request.name) {
            ("wl_display", "get_registry") => {
                let registry = made.context("no registry")?;
                for at in 0..self.globals.len() {
                    self.announce(&registry, at);
                }
                return Ok(());
            }
            ("wl_display", "sync") if !self.live() => {
                self.answer(&made.context("no callback")?);
                return Ok(());
            }
            ("wl_registry", "bind") => {
                self.make(&made.context("no object")?);
                return Ok(());
            }
            ("wl_fixes", "destroy_registry") => {
                if let Some(Arg::Object(Some(registry))) = request.args.first() {
                    registry.alive.set(false);
                    self.forget(registry);
                }
                return Ok(());
            }
            ("xdg_toplevel_icon_manager_v1" | "xdg_toplevel_tag_manager_v1", _)
                if made.is_none() =>
            {
                if let Some(Arg::Object(Some(toplevel))) = request.args.first() {
                    toplevel.tell(&object, &request);
                }
            }
            ("xdg_toplevel_session_v1", "rename") => {
                if let Some(name) = request.args.first() {
                    set_last_arg(&object, name.clone());
                }
            }
            ("wp_presentation", "feedback") => {
                self.send_jff(&object, &request);
                let feedback = made.context("no feedback")?;
                if !feedback.in_jff() {
                    self.discard(&feedback);
                }
                return Ok(());
            }
            ("wp_fifo_v1" | "wp_commit_timer_v1", _) => {
                // They are for the next commit, and that one is not passed on.
                let surface = object.shell.surface.borrow().upgrade();
                if surface.is_none_or(|surface| surface.surface.waiting.get()) {
                    return Ok(());
                }
            }
            ("xdg_wm_base", "get_xdg_surface")
            | ("zwlr_layer_shell_v1", "get_layer_surface")
            | ("wp_fifo_manager_v1", "get_fifo")
            | ("wp_commit_timing_manager_v1", "get_timer")
            | ("wp_linux_drm_syncobj_manager_v1", "get_surface") => {
                if let (Some(new), Some(Arg::Object(Some(surface)))) = (&made, request.args.get(1))
                {
                    *new.shell.surface.borrow_mut() = Rc::downgrade(surface);
                }
            }
            ("xdg_surface" | "zwlr_layer_surface_v1", "ack_configure") => {
                let Some(Arg::Word(serial)) = request.args.first() else {
                    return Ok(());
                };
                // One of a jff that is gone, or already acknowledged for the app.
                if !take_serial(&object, *serial) {
                    return Ok(());
                }
            }
            ("wl_surface", name) => {
                surface_request(&object, &request);
                if object.surface.waiting.get() && matches!(name, "attach" | "commit") {
                    return Ok(());
                }
            }
            ("wp_linux_drm_syncobj_surface_v1", "set_acquire_point" | "set_release_point") => {
                if let Some(surface) = object.shell.surface.borrow().upgrade() {
                    surface.surface.set_point(&object, &request);
                    if surface.surface.waiting.get() {
                        return Ok(());
                    }
                }
            }
            _ if made.is_none() => object.remember(request.clone()),
            _ => {}
        }
        self.send_jff(&object, &request);
        Ok(())
    }

    // To jff.

    /// Pass `request` on, after making the objects in it that this jff doesn't have.
    fn send_jff(&mut self, object: &Ref, request: &Request) {
        if !self.live() || !object.in_jff() {
            return;
        }
        let desc = object.iface.requests.get(usize::from(request.opcode));
        let kinds = desc.map_or(&[][..], |desc| desc.signature);
        for (arg, kind) in request.args.iter().zip(kinds) {
            if let Arg::Object(Some(other)) = arg {
                self.make(other);
                // Any monitor will do where the app does not have to name one.
                let any = other.is("wl_output") && *kind == ArgumentType::Object(AllowNull::Yes);
                if !other.in_jff() && !any {
                    return;
                }
            }
        }
        let Some(jff) = &mut self.jff else { return };
        let args: Vec<Arg<u32>> = request
            .args
            .iter()
            .map(|arg| match arg {
                Arg::Word(value) => Arg::Word(*value),
                Arg::Str(text) => Arg::Str(text.clone()),
                Arg::Array(bytes) => Arg::Array(bytes.clone()),
                Arg::Fd(fd) => Arg::Fd(fd.clone()),
                Arg::Object(other) => Arg::Object(other.as_ref().map(|other| other.jff_id.get())),
                Arg::New(new) => Arg::New(jff.add(new)),
                Arg::NewAny(name, version, new) => {
                    Arg::NewAny(name.clone(), *version, jff.add(new))
                }
            })
            .collect();
        jff.wire.push(object.jff_id.get(), request.opcode, &args);
        if desc.is_some_and(|desc| desc.is_destructor) {
            // Its state may still be needed, then it is made once more.
            let id = object.jff_id.replace(0);
            // jff sends no `delete_id` for the ids it picks itself.
            if id >= SERVER_IDS {
                jff.objects.remove(&id);
            }
        }
    }

    /// A request of jff-keep's own.
    fn call(&mut self, object: &Ref, name: &'static str, args: Args) {
        let all = object.iface.requests;
        if let Some(opcode) = all.iter().position(|desc| desc.name == name) {
            let request = Request {
                name,
                opcode: opcode as u16,
                args: Rc::new(args),
            };
            self.send_jff(object, &request);
        }
    }

    /// Make `object` in this jff, with what it is made from.
    fn make(&mut self, object: &Ref) {
        if !self.live() || object.in_jff() || !object.is_kept() {
            return;
        }
        let Some(made) = object.made_by.borrow().clone() else {
            return;
        };
        if made.parent.is("wl_registry") {
            self.bind(object, &made.request);
        } else {
            self.make(&made.parent);
            self.send_jff(&made.parent, &made.again(object));
        }
        if !object.is("xdg_surface") {
            self.replay(object);
        }
    }

    fn bind(&mut self, object: &Ref, request: &Request) {
        let [Arg::Word(name)] = request.args.as_slice() else {
            return;
        };
        let global = self.globals.iter().find(|global| global.name == *name);
        let Some(jff_name) = global.and_then(|global| global.jff_name) else {
            return;
        };
        let Some(jff) = &mut self.jff else { return };
        let args = [
            Arg::Word(jff_name),
            Arg::NewAny(object.iface.name.into(), object.version, jff.add(object)),
        ];
        let registry = jff.registry.jff_id.get();
        jff.wire.push(registry, request.opcode, &args);
    }

    fn replay(&mut self, object: &Ref) {
        let state = object.state.borrow().clone();
        // A dmabuf that was made with `create` comes back with `create_immed`.
        for request in state.iter().filter(|request| request.name != "create") {
            self.send_jff(object, request);
        }
        let told = object.told.borrow().clone();
        for (manager, request) in &told {
            self.make(manager);
            self.send_jff(manager, request);
        }
    }

    // From jff.

    fn read_jff(&mut self) -> anyhow::Result<bool> {
        let Some(jff) = &mut self.jff else {
            return Ok(true);
        };
        let open = jff.wire.read();
        while let Some(jff) = &mut self.jff {
            let Some(message) = jff.wire.next()? else {
                break;
            };
            self.event(&message)?;
        }
        Ok(open)
    }

    fn event(&mut self, wire: &Message) -> anyhow::Result<()> {
        let order = self.order();
        let Some(jff) = &mut self.jff else {
            return Ok(());
        };
        let Some(object) = jff.objects.get(&wire.id).cloned() else {
            return Ok(());
        };
        let desc = message(object.iface, object.iface.events, wire.opcode)?;
        let mut made = None;
        let mut args = Args::new();
        for arg in jff.wire.decode(wire, desc)? {
            args.push(match arg {
                Arg::Word(value) => Arg::Word(value),
                Arg::Str(text) => Arg::Str(text),
                Arg::Array(bytes) => Arg::Array(bytes),
                Arg::Fd(fd) => Arg::Fd(fd),
                Arg::Object(id) => Arg::Object(id.and_then(|id| jff.objects.get(&id).cloned())),
                Arg::New(id) => {
                    let iface = desc.child_interface.context("untyped object")?;
                    let new = Object::new(iface, object.version, 0, order);
                    new.jff_id.set(id);
                    if let Some(old) = jff.objects.insert(id, new.clone()) {
                        if old.jff_id.get() == id {
                            old.jff_id.set(0);
                        }
                    }
                    made = Some(new.clone());
                    Arg::New(new)
                }
                Arg::NewAny(..) => bail!("bind from jff"),
            });
        }

        if Rc::ptr_eq(&object, &jff.registry) {
            self.global_event(desc.name, &args);
            return Ok(());
        }
        if Rc::ptr_eq(&object, &jff.listed) {
            jff.ready = true;
            // It answers, so it did not die: it wanted this app gone. A dying one can still
            // take a connection, but no more than that.
            if self.last == Some(jff.socket) {
                bail!("jff closed the connection");
            }
            self.last = Some(jff.socket);
            self.restore();
            return Ok(());
        }
        match (object.iface.name, desc.name) {
            ("wl_display", "delete_id") => {
                if let Some(Arg::Word(id)) = args.first() {
                    self.deleted(*id);
                }
                return Ok(());
            }
            ("wl_display", _) => {
                if let Some(Arg::Object(at @ None)) = args.first_mut() {
                    *at = Some(self.display.clone());
                }
                let text = match args.get(2) {
                    Some(Arg::Str(Some(text))) => String::from_utf8_lossy(text).into_owned(),
                    _ => String::new(),
                };
                self.send_app(&object, wire.opcode, &args);
                self.wire.flush();
                bail!("jff refused the app: {text}");
            }
            _ if !object.alive.get() => return Ok(()),
            ("wl_callback", _) => {
                self.send_app(&object, wire.opcode, &args);
                object.alive.set(false);
                for surface in self.objects.values() {
                    let mut frames = surface.surface.frames.borrow_mut();
                    frames.retain(|frame| !Rc::ptr_eq(frame, &object));
                }
                return Ok(());
            }
            ("wl_buffer", "release") => object.busy.set(false),
            ("wp_image_description_v1", "ready" | "ready2" | "failed")
            | ("xdg_session_v1" | "xx_session_v1", "created" | "restored")
            | ("zxdg_exported_v2", "handle") => {
                // The app heard it from an earlier jff.
                if object.answered.replace(true) {
                    return Ok(());
                }
                match (desc.name, args.first()) {
                    ("ready" | "ready2", _) => self.identities.next(&mut args),
                    ("created", Some(id)) => set_last_arg(&object, id.clone()),
                    _ => {}
                }
            }
            (
                "wp_color_management_surface_feedback_v1",
                "preferred_changed" | "preferred_changed2",
            ) => self.identities.next(&mut args),
            (
                "zwp_pointer_gesture_swipe_v1"
                | "zwp_pointer_gesture_pinch_v1"
                | "zwp_pointer_gesture_hold_v1",
                "begin",
            )
            | ("zwp_tablet_tool_v2", "proximity_in")
            | ("ext_idle_notification_v1", "idled") => object.active.set(true),
            (
                "zwp_pointer_gesture_swipe_v1"
                | "zwp_pointer_gesture_pinch_v1"
                | "zwp_pointer_gesture_hold_v1",
                "end",
            )
            | ("zwp_tablet_tool_v2", "proximity_out")
            | ("ext_idle_notification_v1", "resumed") => object.active.set(false),
            ("wl_keyboard" | "wl_pointer", "enter") => {
                if let Some(Arg::Object(Some(surface))) = args.get(1) {
                    *object.focus.borrow_mut() = Rc::downgrade(surface);
                }
            }
            ("wl_keyboard" | "wl_pointer", "leave") => {
                object.focus.take();
            }
            ("zwp_locked_pointer_v1", "unlocked") | ("zwp_confined_pointer_v1", "unconfined") => {
                // One for a single time is used up, and would only be in the way.
                let once = object.made_by.borrow().as_ref().is_some_and(|made| {
                    matches!(made.request.args.last(), Some(Arg::Word(ONESHOT)))
                });
                if once {
                    object.made_by.take();
                }
            }
            ("zwp_linux_buffer_params_v1", "created") => {
                if let Some(buffer) = &made {
                    created(&object, buffer);
                }
            }
            ("xdg_surface" | "zwlr_layer_surface_v1", "configure") => {
                if let Some(Arg::Word(serial)) = args.first() {
                    object.shell.serials.borrow_mut().push_back(*serial);
                    self.map_again(&object, *serial);
                }
            }
            _ => {}
        }
        self.send_app(&object, wire.opcode, &args);
        if desc.is_destructor {
            object.alive.set(false);
        }
        Ok(())
    }

    /// jff is done with `id`.
    fn deleted(&mut self, id: u32) {
        let Some(jff) = &mut self.jff else { return };
        jff.free.push(id);
        if let Some(object) = jff.objects.remove(&id) {
            if object.jff_id.get() == id {
                object.jff_id.set(0);
            }
            if !object.alive.get() {
                self.forget(&object);
            }
        }
    }

    fn global_event(&mut self, event: &str, args: &Args) {
        let known: Vec<Ref> = self.objects.values().cloned().collect();
        let registries = known.iter().filter(|object| object.is("wl_registry"));
        match args.as_slice() {
            [Arg::Word(name), Arg::Str(Some(iface)), Arg::Word(version)] => {
                let Some(iface) = protocols::global(iface) else {
                    return;
                };
                let returning = self
                    .globals
                    .iter_mut()
                    .find(|global| global.jff_name.is_none() && global.iface.name == iface.name);
                if let Some(global) = returning {
                    global.jff_name = Some(*name);
                    return;
                }
                self.globals.push(Global {
                    name: self.next_global,
                    iface,
                    version: (*version).min(iface.version),
                    jff_name: Some(*name),
                });
                self.next_global += 1;
                for registry in registries {
                    self.announce(registry, self.globals.len() - 1);
                }
            }
            [Arg::Word(name)] if event == "global_remove" => {
                let gone = |global: &Global| global.jff_name == Some(*name);
                if let Some(at) = self.globals.iter().position(gone) {
                    self.withdraw(at);
                }
            }
            _ => {}
        }
    }

    // To the app.

    fn send_app(&mut self, object: &Ref, opcode: u16, args: &Args) {
        if !self.is_known(object) {
            return;
        }
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            out.push(match arg {
                Arg::Word(value) => Arg::Word(*value),
                Arg::Str(text) => Arg::Str(text.clone()),
                Arg::Array(bytes) => Arg::Array(bytes.clone()),
                Arg::Fd(fd) => Arg::Fd(fd.clone()),
                Arg::Object(None) => Arg::Object(None),
                Arg::Object(Some(other)) if self.is_known(other) => {
                    Arg::Object(Some(other.app_id.get()))
                }
                // The app destroyed it in the meantime.
                Arg::Object(Some(_)) | Arg::NewAny(..) => return,
                Arg::New(new) => {
                    let id = self.next_server_id;
                    self.next_server_id += 1;
                    new.app_id.set(id);
                    self.objects.insert(id, new.clone());
                    Arg::New(id)
                }
            });
        }
        self.wire.push(object.app_id.get(), opcode, &out);
    }

    /// An event of jff-keep's own.
    fn tell(&mut self, object: &Ref, name: &str, args: Args) {
        let all = object.iface.events;
        if let Some(opcode) = all.iter().position(|desc| desc.name == name) {
            self.send_app(object, opcode as u16, &args);
        }
    }

    fn announce(&mut self, registry: &Ref, at: usize) {
        let global = &self.globals[at];
        let args = vec![
            Arg::Word(global.name),
            Arg::Str(Some(global.iface.name.into())),
            Arg::Word(global.version),
        ];
        self.tell(registry, "global", args);
    }

    fn withdraw(&mut self, at: usize) {
        let global = self.globals.remove(at);
        let known: Vec<Ref> = self.objects.values().cloned().collect();
        for registry in known.iter().filter(|object| object.is("wl_registry")) {
            self.tell(registry, "global_remove", vec![Arg::Word(global.name)]);
        }
    }

    /// Drop `object` and give the app its id back.
    fn forget(&mut self, object: &Ref) {
        if !self.is_known(object) {
            return;
        }
        let id = object.app_id.get();
        self.objects.remove(&id);
        object.surface.clear();
        object.told.take();
        if id < SERVER_IDS {
            let display = self.display.clone();
            self.tell(&display, "delete_id", vec![Arg::Word(id)]);
        }
    }

    /// Finish a callback jff will not.
    fn answer(&mut self, callback: &Ref) {
        self.tell(callback, "done", vec![Arg::Word(now())]);
        self.forget(callback);
    }

    /// No jff will say when this picture was shown.
    fn discard(&mut self, feedback: &Ref) {
        self.tell(feedback, "discarded", Args::new());
        self.forget(feedback);
    }

    /// `object` will not hear the end of it from the jff that is gone.
    fn end(&mut self, object: &Ref) {
        let active = object.active.take();
        match object.iface.name {
            "wp_presentation_feedback" => self.discard(object),
            "zwp_pointer_gesture_swipe_v1"
            | "zwp_pointer_gesture_pinch_v1"
            | "zwp_pointer_gesture_hold_v1"
                if active =>
            {
                let cancelled = vec![Arg::Word(0), Arg::Word(now()), Arg::Word(1)];
                self.tell(object, "end", cancelled);
            }
            "ext_idle_notification_v1" if active => self.tell(object, "resumed", Args::new()),
            // The next jff lists the tablets again, as new ones.
            "zwp_tablet_tool_v2" => {
                if active {
                    self.tell(object, "proximity_out", Args::new());
                    self.tell(object, "frame", vec![Arg::Word(now())]);
                }
                self.tell(object, "removed", Args::new());
            }
            "zwp_tablet_v2" | "zwp_tablet_pad_v2" => self.tell(object, "removed", Args::new()),
            // jff puts the window where it was by itself.
            "xdg_toplevel_session_v1" | "xx_toplevel_session_v1" => add_only(object),
            _ => {}
        }
    }

    // The way back.

    /// jff is gone. The app keeps what it has, only what was under way ends.
    fn lost(&mut self) {
        let Some(jff) = self.jff.take() else { return };
        for object in jff.objects.values() {
            object.jff_id.set(0);
        }
        for global in &mut self.globals {
            global.jff_name = None;
        }
        self.identities.base = self.identities.top;
        let mut known: Vec<Ref> = self.objects.values().cloned().collect();
        // A pen leaves its tablet before that is gone.
        known.sort_by_key(|object| !object.is("zwp_tablet_tool_v2"));
        let frames: Vec<Ref> = known
            .iter()
            .flat_map(|object| object.surface.frames.borrow().clone())
            .collect();
        for object in &known {
            object.shell.serials.borrow_mut().clear();
            object.surface.waiting.set(false);
            if let Some(surface) = object.focus.take().upgrade() {
                self.tell(
                    object,
                    "leave",
                    vec![Arg::Word(0), Arg::Object(Some(surface))],
                );
            }
            if !object.alive.get() {
                self.forget(object);
            } else if object.is("wl_callback")
                && !frames.iter().any(|frame| Rc::ptr_eq(frame, object))
            {
                self.answer(object);
            } else if object.app_id.get() != 0 {
                self.end(object);
            }
        }
    }

    /// A new jff listed its globals: make everything the app has again.
    fn restore(&mut self) {
        while let Some(at) = self
            .globals
            .iter()
            .position(|global| global.jff_name.is_none())
        {
            self.withdraw(at);
        }
        let mut alive: Vec<Ref> = self.objects.values().cloned().collect();
        alive.retain(|object| object.alive.get());
        alive.sort_by_key(|object| object.order);

        let windows: Vec<Ref> = alive.iter().filter_map(window_of).collect();
        let is_window = |object: &Ref| windows.iter().any(|window| Rc::ptr_eq(window, object));
        for object in &alive {
            // One without a role would be an error, and a popup ends here.
            if !object.is("xdg_surface") || is_window(object) {
                self.make(object);
            }
        }
        for window in &windows {
            if window.is("xdg_surface") {
                self.replay(window);
            }
            if let Some(surface) = window.shell.surface.borrow().upgrade() {
                surface.surface.waiting.set(surface.surface.committed.get());
            }
        }
        for object in &alive {
            match object.iface.name {
                "xdg_popup" => self.tell(object, "popup_done", Args::new()),
                "wl_surface" if object.surface.waiting.get() => {
                    self.apply(object, false);
                    self.call(object, "commit", Args::new());
                }
                "wl_surface" => self.show(object),
                _ => {}
            }
        }
        self.release_buffers(&alive);
        for object in alive.iter().filter(|object| object.is("wl_surface")) {
            self.release_points(object);
        }
        self.drop_revived();
    }

    /// The first configure of a window that came back: show its last picture.
    fn map_again(&mut self, window: &Ref, serial: u32) {
        let Some(surface) = window.shell.surface.borrow().upgrade() else {
            return;
        };
        if surface.surface.waiting.replace(false) {
            take_serial(window, serial);
            self.call(window, "ack_configure", vec![Arg::Word(serial)]);
            self.show(&surface);
            self.release_points(&surface);
            self.drop_revived();
        }
    }

    fn show(&mut self, surface: &Ref) {
        if surface.surface.committed.get() {
            self.apply(surface, true);
            let points = surface.surface.points.borrow().clone();
            if !points.is_none_or(|points| self.send_points(&points)) {
                surface.surface.end_points();
            }
            self.call(surface, "commit", Args::new());
            for frame in surface.surface.frames.take() {
                self.answer(&frame);
            }
        }
        // What the app has set but not committed yet.
        let pending = surface.surface.pending.borrow().clone();
        for request in &pending {
            self.send_jff(surface, request);
        }
        let points = surface.surface.next_points.borrow().clone();
        if let Some(points) = points {
            self.send_points(&points);
        }
        self.damage(surface);
    }

    /// Whether this jff takes them.
    fn send_points(&mut self, points: &Points) -> bool {
        if !points.owner.alive.get() || !points.owner.in_jff() {
            return false;
        }
        for (name, point) in [
            ("set_acquire_point", &points.acquire),
            ("set_release_point", &points.release),
        ] {
            if let Some(point) = point {
                self.call(&points.owner, name, point.args());
            }
        }
        true
    }

    /// As `release_buffers`, for explicit sync: no jff will see these pictures again.
    fn release_points(&mut self, surface: &Ref) {
        let points: Vec<Point> = surface.surface.earlier.take().into();
        if let Err(err) = sync::release(&points) {
            let _ = writeln!(std::io::stderr(), "jff-keep: explicit sync: {err}");
        }
    }

    fn apply(&mut self, surface: &Ref, picture: bool) {
        let current = surface.surface.current.borrow().clone();
        for request in &current {
            if picture || request.name != "attach" {
                self.send_jff(surface, request);
            }
        }
        if picture {
            self.damage(surface);
        }
    }

    fn damage(&mut self, surface: &Ref) {
        let all = i32::MAX as u32;
        let args = [0, 0, all, all].map(Arg::Word).to_vec();
        self.call(surface, "damage", args);
    }

    /// The old jff can't release what it held any more.
    fn release_buffers(&mut self, alive: &[Ref]) {
        let shown: Vec<Ref> = alive
            .iter()
            .flat_map(|object| {
                let mut all = object.surface.current.borrow().clone();
                all.extend(object.surface.pending.borrow().iter().cloned());
                all
            })
            .filter(|request| request.name == "attach")
            .filter_map(|request| match request.args.first() {
                Some(Arg::Object(Some(buffer))) => Some(buffer.clone()),
                _ => None,
            })
            .collect();
        for buffer in alive.iter().filter(|object| object.busy.get()) {
            if !shown.iter().any(|shown| Rc::ptr_eq(shown, buffer)) {
                buffer.busy.set(false);
                self.tell(buffer, "release", Args::new());
            }
        }
    }

    /// Objects the app had destroyed, made only because others come from them.
    fn drop_revived(&mut self) {
        let Some(jff) = &self.jff else { return };
        let gone: Vec<Ref> = jff
            .objects
            .values()
            .filter(|object| !object.alive.get() && object.in_jff())
            .filter(|object| {
                matches!(
                    object.iface.name,
                    "wl_shm_pool"
                        | "zwp_linux_buffer_params_v1"
                        | "wl_region"
                        | "wp_linux_drm_syncobj_timeline_v1"
                        | "wp_image_description_v1"
                        | "xdg_toplevel_icon_v1"
                )
            })
            .cloned()
            .collect();
        for object in gone {
            self.call(&object, "destroy", Args::new());
        }
    }
}

/// Milliseconds, as events have them.
fn now() -> u32 {
    let now = clock_gettime(ClockId::Monotonic);
    (now.tv_sec as u64 * 1000 + now.tv_nsec as u64 / 1_000_000) as u32
}

/// `object` is made with `arg` as the last argument from now on.
fn set_last_arg(object: &Ref, arg: Arg<Ref>) {
    if let Some(made) = object.made_by.borrow_mut().as_mut() {
        let mut args = made.request.args.to_vec();
        args.pop();
        args.push(arg);
        made.request.args = Rc::new(args);
    }
}

/// A window its session has restored is only added to it from now on.
fn add_only(object: &Ref) {
    if let Some(made) = object.made_by.borrow_mut().as_mut() {
        let all = made.parent.iface.requests;
        if let Some(opcode) = all.iter().position(|desc| desc.name == "add_toplevel") {
            made.request.name = "add_toplevel";
            made.request.opcode = opcode as u16;
        }
    }
}

/// What gets the configures of the window that `role` makes: an `xdg_surface` or a layer surface.
fn window_of(role: &Ref) -> Option<Ref> {
    let made = role.made_by.borrow();
    let made = made.as_ref()?;
    match role.iface.name {
        "xdg_toplevel" => Some(made.parent.clone()),
        "zwlr_layer_surface_v1" => Some(role.clone()),
        "xx_pip_v1" => match made.request.args.first() {
            Some(Arg::Object(Some(window))) => Some(window.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Take `serial` and the older ones out of the open configures of `window`.
fn take_serial(window: &Ref, serial: u32) -> bool {
    let mut serials = window.shell.serials.borrow_mut();
    let at = serials.iter().position(|open| *open == serial);
    if let Some(at) = at {
        serials.drain(..=at);
    }
    at.is_some()
}

fn surface_request(object: &Ref, request: &Request) {
    let surface = &object.surface;
    match request.name {
        "frame" => {
            if let Some(Arg::New(frame)) = request.args.first() {
                surface.frames.borrow_mut().push(frame.clone());
            }
        }
        "commit" => {
            surface.committed.set(true);
            let pending = surface.pending.take();
            if pending.iter().any(|request| request.name == "attach") {
                surface.next_picture();
            }
            for request in pending {
                replace(&mut surface.current.borrow_mut(), request);
            }
        }
        "damage" | "damage_buffer" | "offset" => {}
        name => {
            if let ("attach", Some(Arg::Object(Some(buffer)))) = (name, request.args.first()) {
                buffer.busy.set(true);
            }
            replace(&mut surface.pending.borrow_mut(), request.clone());
        }
    }
}

/// `buffer` came out of the `create` request of `params`.
fn created(params: &Ref, buffer: &Ref) {
    let state = params.state.borrow();
    let create = state.iter().find(|request| request.name == "create");
    let immed = params
        .iface
        .requests
        .iter()
        .position(|desc| desc.name == "create_immed");
    if let (Some(create), Some(opcode)) = (create, immed) {
        let mut args = vec![Arg::New(buffer.clone())];
        args.extend(create.args.iter().cloned());
        let request = Request {
            name: "create_immed",
            opcode: opcode as u16,
            args: Rc::new(args),
        };
        *buffer.made_by.borrow_mut() = Some(Made::new(params, &request));
    }
}
