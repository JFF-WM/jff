//! `jff-keep` between a bare app and two bare compositors, one after the other.

use std::io::{ErrorKind, IoSlice, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;

use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

const DISPLAY: u32 = 1;

struct Keep(Child, PathBuf);

impl Drop for Keep {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

/// `jff-keep` with an app in front of it, the socket of jff behind it.
fn keep(name: &str) -> (Keep, Peer, UnixListener) {
    let dir = std::env::temp_dir().join(format!("jff-keep-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let jff = UnixListener::bind(dir.join("jff")).unwrap();
    let (app, theirs) = UnixStream::pair().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_jff-keep"))
        .arg(dir.join("jff"))
        .stdin(OwnedFd::from(theirs))
        .spawn()
        .unwrap();
    (Keep(child, dir), Peer::new(app), jff)
}

struct Peer(UnixStream);

type Message = (u32, u16, Vec<u32>);

impl Peer {
    fn new(stream: UnixStream) -> Self {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self(stream)
    }

    fn send(&mut self, id: u32, opcode: u16, words: &[u32]) {
        let size = 8 + 4 * words.len() as u32;
        let all = [id, size << 16 | u32::from(opcode)];
        let bytes: Vec<u8> = all
            .iter()
            .chain(words)
            .flat_map(|word| word.to_ne_bytes())
            .collect();
        self.0.write_all(&bytes).unwrap();
    }

    /// A request with an fd, which is not part of `args`.
    fn send_fd(&mut self, id: u32, opcode: u16, args: &[u32], fd: &OwnedFd) {
        let size = 8 + 4 * args.len() as u32;
        let head = [id, size << 16 | u32::from(opcode)];
        let words = head.iter().chain(args);
        let bytes: Vec<u8> = words.flat_map(|word| word.to_ne_bytes()).collect();
        let fds = [fd.as_fd()];
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        control.push(SendAncillaryMessage::ScmRights(&fds));
        sendmsg(
            &self.0,
            &[IoSlice::new(&bytes)],
            &mut control,
            SendFlags::empty(),
        )
        .unwrap();
    }

    fn word(&mut self) -> std::io::Result<u32> {
        let mut bytes = [0; 4];
        self.0.read_exact(&mut bytes)?;
        Ok(u32::from_ne_bytes(bytes))
    }

    fn byte(&mut self) -> u8 {
        let mut byte = [0];
        self.0.read_exact(&mut byte).unwrap();
        byte[0]
    }

    fn next(&mut self) -> std::io::Result<Message> {
        let (id, head) = (self.word()?, self.word()?);
        let words = (0..((head >> 16) - 8) / 4)
            .map(|_| self.word())
            .collect::<Result<_, _>>()?;
        Ok((id, head as u16, words))
    }

    fn expect(&mut self, id: u32, opcode: u16) -> Vec<u32> {
        let (got_id, got_opcode, words) = self.next().unwrap();
        assert_eq!((got_id, got_opcode), (id, opcode), "{words:?}");
        words
    }

    /// As jff: take jff-keep's own registry and sync, and offer wl_compositor as `name`.
    fn greet(&mut self, name: u32) {
        self.greet_with(name, &["wl_compositor"]);
    }

    /// As `greet`, `globals` get the names from `name` on.
    fn greet_with(&mut self, name: u32, globals: &[&str]) {
        let registry = self.expect(DISPLAY, 1)[0];
        let listed = self.expect(DISPLAY, 0)[0];
        for (name, iface) in (name..).zip(globals) {
            let mut global = vec![name];
            global.extend(string(iface));
            global.push(1);
            self.send(registry, 0, &global);
        }
        self.send(listed, 0, &[0]);
        self.send(DISPLAY, 1, &[listed]);
    }
}

fn string(text: &str) -> Vec<u32> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    let len = bytes.len() as u32;
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let words = bytes
        .chunks_exact(4)
        .map(|word| u32::from_ne_bytes(word.try_into().unwrap()));
    std::iter::once(len).chain(words).collect()
}

/// The app binds wl_compositor (3) and commits a surface (4) with scale 2.
fn start(app: &mut Peer, jff: &UnixListener, name: u32) -> Peer {
    let mut behind = Peer::new(jff.accept().unwrap().0);
    assert_eq!(behind.byte(), b'n');
    behind.greet(name);
    app.send(DISPLAY, 1, &[2]);
    let global = app.expect(2, 0);
    let mut bind = vec![global[0]];
    bind.extend(string("wl_compositor"));
    bind.extend([6, 3]);
    app.send(2, 0, &bind);
    app.send(3, 0, &[4]);
    app.send(4, 8, &[2]);
    app.send(4, 6, &[]);
    behind
}

/// What jff is asked for by an app from `start`.
fn check_surface(jff: &mut Peer, name: u32) -> u32 {
    let (_, opcode, bind) = jff.next().unwrap();
    assert_eq!((opcode, bind[0]), (0, name));
    let compositor = *bind.last().unwrap();
    let surface = jff.expect(compositor, 0)[0];
    assert_eq!(jff.expect(surface, 8), [2]);
    surface
}

#[test]
fn an_app_gets_its_objects_back_from_the_next_jff() {
    let (keep, mut app, jff) = keep("back");
    let mut first = start(&mut app, &jff, 7);
    let surface = check_surface(&mut first, 7);
    first.expect(surface, 6);

    drop(jff);
    drop(first);
    std::thread::sleep(Duration::from_millis(100));
    // Nobody is there to answer, the app must not wait for that.
    app.send(DISPLAY, 0, &[5]);
    app.expect(5, 0);
    assert_eq!(app.expect(DISPLAY, 1), [5]);

    std::fs::remove_file(keep.1.join("jff")).unwrap();
    let jff = UnixListener::bind(keep.1.join("jff")).unwrap();
    let mut second = Peer::new(jff.accept().unwrap().0);
    assert_eq!(second.byte(), b'r');
    second.greet(30);
    let surface = check_surface(&mut second, 30);
    assert_eq!(second.next().unwrap().0, surface);
}

/// What jff is asked for between two commits of the surface, as interface-free opcodes.
fn until_commit(jff: &mut Peer, surface: u32) -> Vec<Message> {
    let mut all = Vec::new();
    loop {
        let message = jff.next().unwrap();
        if message.0 == surface && message.1 == 6 {
            return all;
        }
        all.push(message);
    }
}

#[test]
fn the_picture_comes_back_with_its_sync_points() {
    const GLOBALS: [&str; 3] = [
        "wl_compositor",
        "wp_linux_drm_syncobj_manager_v1",
        "wp_single_pixel_buffer_manager_v1",
    ];
    let (keep, mut app, jff) = keep("sync");
    let mut first = Peer::new(jff.accept().unwrap().0);
    first.byte();
    first.greet_with(7, &GLOBALS);
    app.send(DISPLAY, 1, &[2]);
    for (id, iface) in (3..).zip(GLOBALS) {
        let mut bind = vec![app.expect(2, 0)[0]];
        bind.extend(string(iface));
        bind.extend([1, id]);
        app.send(2, 0, &bind);
    }
    // The surface, its sync object, a timeline and a buffer.
    app.send(3, 0, &[6]);
    app.send(4, 1, &[7, 6]);
    let fd = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
    app.send_fd(4, 2, &[8], &fd);
    app.send(5, 1, &[9, 1, 2, 3, 4]);
    for point in [10, 20] {
        app.send(6, 1, &[9, 0, 0]);
        app.send(7, 1, &[8, 1, point]);
        app.send(7, 2, &[8, 1, point + 1]);
        app.send(6, 6, &[]);
    }
    // The app needs no timeline object any more, only its points.
    app.send(8, 0, &[]);
    let mut commits = 0;
    while commits < 2 {
        let (_, opcode, words) = first.next().unwrap();
        commits += u32::from(opcode == 6 && words.is_empty());
    }

    drop(jff);
    drop(first);
    std::fs::remove_file(keep.1.join("jff")).unwrap();
    let jff = UnixListener::bind(keep.1.join("jff")).unwrap();
    let mut second = Peer::new(jff.accept().unwrap().0);
    second.byte();
    second.greet_with(30, &GLOBALS);
    let mut made = Vec::new();
    for _ in GLOBALS {
        made.push(*second.next().unwrap().2.last().unwrap());
    }
    let surface = second.expect(made[0], 0)[0];
    let sync = second.expect(made[1], 1)[0];
    let all = until_commit(&mut second, surface);
    let points: Vec<_> = all.iter().filter(|message| message.0 == sync).collect();
    assert_eq!(points.len(), 2, "{all:?}");
    assert_eq!((points[0].1, &points[0].2[1..]), (1, &[1, 20][..]));
    assert_eq!((points[1].1, &points[1].2[1..]), (2, &[1, 21][..]));
    let timeline = points[0].2[0];
    assert!(all.contains(&(made[1], 2, vec![timeline])), "{all:?}");
}

#[test]
fn an_app_jff_disconnects_is_gone() {
    let (_keep, mut app, jff) = keep("sent-away");
    drop(start(&mut app, &jff, 7));
    let mut again = Peer::new(jff.accept().unwrap().0);
    again.byte();
    again.greet(7);
    let err = app.next().unwrap_err();
    assert!(matches!(
        err.kind(),
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
    ));
}

/// An app behind the first jff, with `globals` bound as 3 and on.
fn begin(name: &str, globals: &[&str]) -> (Keep, Peer, UnixListener, Peer) {
    let (keep, mut app, jff) = keep(name);
    let mut first = Peer::new(jff.accept().unwrap().0);
    assert_eq!(first.byte(), b'n');
    first.greet_with(7, globals);
    app.send(DISPLAY, 1, &[2]);
    for (id, iface) in (3..).zip(globals) {
        let mut bind = vec![app.expect(2, 0)[0]];
        bind.extend(string(iface));
        bind.extend([1, id]);
        app.send(2, 0, &bind);
    }
    (keep, app, jff, first)
}

/// The ids jff gets for `globals`.
fn bound(jff: &mut Peer, globals: &[&str]) -> Vec<u32> {
    let id = |_| *jff.next().unwrap().2.last().unwrap();
    globals.iter().map(id).collect()
}

/// `first` dies and another jff takes its place.
fn next_jff(keep: &Keep, jff: UnixListener, first: Peer, globals: &[&str]) -> Peer {
    drop(jff);
    drop(first);
    std::fs::remove_file(keep.1.join("jff")).unwrap();
    let jff = UnixListener::bind(keep.1.join("jff")).unwrap();
    let mut second = Peer::new(jff.accept().unwrap().0);
    assert_eq!(second.byte(), b'r');
    second.greet_with(30, globals);
    second
}

#[test]
fn each_window_keeps_its_own_tag() {
    const GLOBALS: [&str; 3] = [
        "wl_compositor",
        "xdg_wm_base",
        "xdg_toplevel_tag_manager_v1",
    ];
    let (keep, mut app, jff, mut first) = begin("tag", &GLOBALS);
    for (at, tag) in [(10, "one"), (20, "two"), (30, "gone")] {
        app.send(3, 0, &[at]);
        app.send(4, 2, &[at + 1, at]);
        app.send(at + 1, 1, &[at + 2]);
        app.send(5, 1, &[&[at + 2][..], &string(tag)].concat());
    }
    app.send(32, 0, &[]);
    app.send(31, 0, &[]);
    app.send(30, 0, &[]);
    app.send(DISPLAY, 0, &[40]);
    while first.next().unwrap().0 != DISPLAY {}

    let mut second = next_jff(&keep, jff, first, &GLOBALS);
    let made = bound(&mut second, &GLOBALS);
    for tag in ["one", "two"] {
        let surface = second.expect(made[0], 0)[0];
        let window = second.expect(made[1], 2);
        assert_eq!(window[1], surface);
        let toplevel = second.expect(window[0], 1)[0];
        let told = second.expect(made[2], 1);
        assert_eq!(told, [&[toplevel][..], &string(tag)].concat());
    }
    // The third one is not made again.
    app.send(DISPLAY, 0, &[41]);
    loop {
        let (id, opcode, _) = second.next().unwrap();
        if id == DISPLAY {
            break;
        }
        assert_ne!((id, opcode), (made[0], 0));
    }
}

#[test]
fn feedback_ends_with_jff() {
    const GLOBALS: [&str; 2] = ["wl_compositor", "wp_presentation"];
    let (keep, mut app, jff, mut first) = begin("feedback", &GLOBALS);
    app.send(3, 0, &[5]);
    for feedback in [6, 7] {
        app.send(4, 1, &[5, feedback]);
    }
    let made = bound(&mut first, &GLOBALS);
    first.expect(made[0], 0);
    let shown = first.expect(made[1], 1)[1];
    first.expect(made[1], 1);
    first.send(shown, 1, &[0; 7]);
    first.send(DISPLAY, 1, &[shown]);
    app.expect(6, 1);
    assert_eq!(app.expect(DISPLAY, 1), [6]);

    drop(first);
    app.expect(7, 2);
    assert_eq!(app.expect(DISPLAY, 1), [7]);
    // Nobody is there to show this one.
    app.send(4, 1, &[5, 6]);
    app.expect(6, 2);
    assert_eq!(app.expect(DISPLAY, 1), [6]);
    drop((keep, jff));
}

#[test]
fn colors_come_back_under_other_numbers() {
    const GLOBALS: [&str; 2] = ["wl_compositor", "wp_color_manager_v1"];
    let (keep, mut app, jff, mut first) = begin("color", &GLOBALS);
    // A surface with a description that is destroyed once set, and one more that stays.
    app.send(3, 0, &[5]);
    app.send(4, 2, &[6, 5]);
    app.send(4, 5, &[7]);
    app.send(7, 1, &[13]);
    app.send(7, 0, &[8]);
    app.send(6, 1, &[8, 0]);
    app.send(8, 0, &[]);
    app.send(4, 6, &[9]);
    let made = bound(&mut first, &GLOBALS);
    let scrgb = loop {
        let (id, opcode, words) = first.next().unwrap();
        if (id, opcode) == (made[1], 6) {
            break words[0];
        }
    };
    first.send(scrgb, 1, &[4]);
    assert_eq!(app.expect(9, 1), [4]);

    let mut second = next_jff(&keep, jff, first, &GLOBALS);
    let made = bound(&mut second, &GLOBALS);
    let surface = second.expect(made[0], 0)[0];
    let color = second.expect(made[1], 2)[0];
    let creator = second.expect(made[1], 5)[0];
    assert_eq!(second.expect(creator, 1), [13]);
    let description = second.expect(creator, 0)[0];
    assert_eq!(second.expect(color, 1), [description, 0]);
    let scrgb = second.expect(made[1], 6)[0];
    // Known to be ready already, and the next one gets a number of its own.
    second.send(scrgb, 1, &[1]);
    app.send(4, 6, &[10]);
    second.expect(surface, 2);
    second.expect(description, 0);
    let scrgb = second.expect(made[1], 6)[0];
    second.send(scrgb, 1, &[1]);
    // The ids of the two objects it destroyed come first.
    app.expect(DISPLAY, 1);
    app.expect(DISPLAY, 1);
    assert_eq!(app.expect(10, 1), [5]);
}

#[test]
fn a_picture_in_picture_comes_back() {
    const GLOBALS: [&str; 4] = [
        "wl_compositor",
        "xdg_wm_base",
        "xx_pip_shell_v1",
        "wp_single_pixel_buffer_manager_v1",
    ];
    let (keep, mut app, jff, mut first) = begin("pip", &GLOBALS);
    // The surface, its xdg_surface, the pip on it.
    app.send(3, 0, &[7]);
    app.send(4, 2, &[8, 7]);
    app.send(5, 1, &[9, 8]);
    app.send(9, 1, &string("firefox"));
    app.send(7, 6, &[]);
    let made = bound(&mut first, &GLOBALS);
    let surface = first.expect(made[0], 0)[0];
    let window = first.expect(made[1], 2)[0];
    let pip = first.expect(made[2], 1);
    assert_eq!(pip[1], window);
    first.expect(pip[0], 1);
    first.expect(surface, 6);
    first.send(window, 0, &[77]);
    assert_eq!(app.expect(8, 0), [77]);
    app.send(8, 4, &[77]);
    app.send(6, 1, &[10, 1, 2, 3, 4]);
    app.send(7, 1, &[10, 0, 0]);
    app.send(7, 6, &[]);
    until_commit(&mut first, surface);

    let mut second = next_jff(&keep, jff, first, &GLOBALS);
    let made = bound(&mut second, &GLOBALS);
    let surface = second.expect(made[0], 0)[0];
    let window = second.expect(made[1], 2);
    assert_eq!(window[1], surface);
    let pip = second.expect(made[2], 1);
    assert_eq!(pip[1], window[0]);
    // No picture before the first configure, that would be an error.
    let all = until_commit(&mut second, surface);
    assert!(all.contains(&(pip[0], 1, string("firefox"))), "{all:?}");
    assert!(!all.iter().any(|message| message.0 == surface), "{all:?}");
    second.send(window[0], 0, &[5]);
    let all = until_commit(&mut second, surface);
    assert_eq!(all[0], (window[0], 4, vec![5]));
    let attached = |message: &Message| message.0 == surface && message.1 == 1;
    assert!(all.iter().any(attached), "{all:?}");
}

#[test]
fn a_window_keeps_its_menu() {
    const GLOBALS: [&str; 4] = [
        "wl_compositor",
        "org_kde_kwin_appmenu_manager",
        "xdg_dbus_annotation_manager_v1",
        "gtk_shell1",
    ];
    let (keep, mut app, jff) = keep("menu");
    let mut first = Peer::new(jff.accept().unwrap().0);
    first.byte();
    first.greet_with(7, &GLOBALS);
    app.send(DISPLAY, 1, &[2]);
    for (id, iface) in (3..).zip(GLOBALS) {
        let mut bind = vec![app.expect(2, 0)[0]];
        bind.extend(string(iface));
        bind.extend([1, id]);
        app.send(2, 0, &bind);
    }
    let address = |path| [string(":1.42"), string(path)].concat();
    let gtk = [
        string("org.app"),
        vec![0],
        string("/menubar"),
        vec![0, 0],
        string(":1.42"),
    ]
    .concat();
    // The surface, and what each protocol says about it.
    app.send(3, 0, &[7]);
    app.send(4, 0, &[8, 7]);
    app.send(8, 0, &address("/old"));
    app.send(8, 0, &address("/kde"));
    let menu = string("com.canonical.dbusmenu");
    app.send(5, 2, &[&menu[..], &[9, 7]].concat());
    app.send(9, 1, &address("/annotation"));
    app.send(6, 0, &[10, 7]);
    app.send(10, 0, &gtk);
    // It asks for the focus once, not again when it comes back.
    app.send(10, 3, &[1]);
    while first.next().unwrap().2 != [1] {}

    drop(jff);
    drop(first);
    std::fs::remove_file(keep.1.join("jff")).unwrap();
    let jff = UnixListener::bind(keep.1.join("jff")).unwrap();
    let mut second = Peer::new(jff.accept().unwrap().0);
    second.byte();
    second.greet_with(30, &GLOBALS);
    let mut made = Vec::new();
    for _ in GLOBALS {
        made.push(*second.next().unwrap().2.last().unwrap());
    }
    let surface = second.expect(made[0], 0)[0];
    let kde = second.expect(made[1], 0);
    assert_eq!(kde[1], surface);
    assert_eq!(second.expect(kde[0], 0), address("/kde"));
    let annotation = second.expect(made[2], 2);
    let id = annotation[annotation.len() - 2];
    assert_eq!(annotation, [&menu[..], &[id, surface]].concat());
    assert_eq!(second.expect(id, 1), address("/annotation"));
    let shell = second.expect(made[3], 0);
    assert_eq!(shell[1], surface);
    assert_eq!(second.expect(shell[0], 0), gtk);
    assert_eq!(second.next().unwrap().0, surface);
}

/// `jff-keep` between an app and a jff, `globals` are bound by the app as 3, 4, ...
fn open(name: &str, globals: &[&str]) -> (Keep, Peer, Peer) {
    let (keep, mut app, jff) = keep(name);
    let mut behind = Peer::new(jff.accept().unwrap().0);
    behind.byte();
    behind.greet_with(7, globals);
    app.send(DISPLAY, 1, &[2]);
    for (id, iface) in (3..).zip(globals) {
        let mut bind = vec![app.expect(2, 0)[0]];
        bind.extend(string(iface));
        bind.extend([3, id]);
        app.send(2, 0, &bind);
        behind.next().unwrap();
    }
    (keep, app, behind)
}

impl Keep {
    fn files(&self) -> usize {
        let path = format!("/proc/{}/fd", self.0.id());
        std::fs::read_dir(path).unwrap().count()
    }

    /// Resident memory in kB.
    fn memory(&self) -> usize {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.0.id())).unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let kb = line.unwrap().split_whitespace().nth(1).unwrap();
        kb.parse().unwrap()
    }
}

/// As jff: the next `count` objects that are destroyed, and tell that their ids are free.
fn destroyed(jff: &mut Peer, count: usize) {
    let mut ids = Vec::new();
    while ids.len() < count {
        let (id, opcode, words) = jff.next().unwrap();
        // A request without arguments that is no commit.
        if words.is_empty() && opcode != 6 {
            ids.push(id);
        }
    }
    // Only the ids an app picks are given back.
    for id in ids.into_iter().filter(|id| *id < SERVER_IDS) {
        jff.send(DISPLAY, 1, &[id]);
    }
}

const SERVER_IDS: u32 = 0xff00_0000;

fn some_fd() -> OwnedFd {
    OwnedFd::from(std::fs::File::open("/dev/null").unwrap())
}

#[test]
fn what_the_app_destroys_is_let_go() {
    let globals = ["wl_compositor", "wp_linux_drm_syncobj_manager_v1", "wl_shm"];
    let (keep, mut app, mut jff) = open("files", &globals);
    let before = keep.files();
    let fd = some_fd();
    // A window with a sync object, a timeline and a picture, opened and closed.
    for _ in 0..40 {
        app.send(3, 0, &[6]);
        app.send(4, 1, &[7, 6]);
        app.send_fd(4, 2, &[8], &fd);
        app.send_fd(5, 0, &[9, 4096], &fd);
        app.send(9, 0, &[10, 0, 1, 1, 4, 0]);
        app.send(6, 1, &[10, 0, 0]);
        app.send(7, 1, &[8, 0, 1]);
        app.send(7, 2, &[8, 0, 2]);
        app.send(6, 6, &[]);
        for (id, opcode) in [(10, 0), (9, 1), (8, 0), (7, 0), (6, 0)] {
            app.send(id, opcode, &[]);
        }
        destroyed(&mut jff, 5);
        for _ in 0..5 {
            app.expect(DISPLAY, 1);
        }
    }
    assert_eq!(keep.files(), before);
}

/// The window (5) shows a new GPU buffer of two planes in each frame, as a game does.
/// `immed`: made with `create_immed`, else with `create`, where jff picks the id.
fn gpu_frames(name: &str, immed: bool) {
    const SIZE: [u32; 4] = [64, 64, 0x3432_5258, 0];
    let (keep, mut app, mut jff) = open(name, &["wl_compositor", "zwp_linux_dmabuf_v1"]);
    let fd = some_fd();
    app.send(3, 0, &[5]);
    jff.next().unwrap();
    let mut files = Vec::new();
    for frame in 0..40 {
        app.send(4, 1, &[6]);
        for plane in 0..2 {
            app.send_fd(6, 1, &[plane, 0, 256, 0, 0], &fd);
        }
        let params = jff.next().unwrap().2[0];
        let buffer = if immed {
            app.send(6, 3, &[&[7], &SIZE[..]].concat());
            7
        } else {
            app.send(6, 2, &SIZE);
            while jff.next().unwrap().1 != 2 {}
            jff.send(params, 0, &[SERVER_IDS + frame]);
            app.expect(6, 0)[0]
        };
        app.send(6, 0, &[]);
        app.send(5, 1, &[buffer, 0, 0]);
        app.send(5, 6, &[]);
        app.send(buffer, 0, &[]);
        destroyed(&mut jff, 2);
        for _ in 0..if immed { 2 } else { 1 } {
            app.expect(DISPLAY, 1);
        }
        files.push(keep.files());
    }
    // The planes of the picture on screen stay, for the next jff.
    assert_eq!(files[0], files[39], "{files:?}");
}

#[test]
fn a_gpu_buffer_is_let_go() {
    gpu_frames("gpu", true);
}

#[test]
fn a_gpu_buffer_jff_names_is_let_go() {
    gpu_frames("gpu-named", false);
}

#[test]
fn frames_take_no_memory() {
    let (keep, mut app, mut jff) = open("memory", &["wl_compositor", "wl_shm"]);
    app.send(3, 0, &[5]);
    app.send_fd(4, 0, &[6, 4096], &some_fd());
    app.send(6, 0, &[7, 0, 1, 1, 4, 0]);
    for _ in 0..3 {
        jff.next().unwrap();
    }
    let mut frames = |count| {
        for _ in 0..count {
            app.send(5, 1, &[7, 0, 0]);
            app.send(5, 2, &[0, 0, 1, 1]);
            app.send(5, 3, &[8]);
            app.send(5, 6, &[]);
            let mut callback = 0;
            loop {
                let (_, opcode, words) = jff.next().unwrap();
                match opcode {
                    3 => callback = words[0],
                    6 => break,
                    _ => {}
                }
            }
            jff.send(callback, 0, &[0]);
            jff.send(DISPLAY, 1, &[callback]);
            app.expect(8, 0);
            app.expect(DISPLAY, 1);
        }
        keep.memory()
    };
    let before = frames(2_000);
    let after = frames(20_000);
    assert!(after < before + 512, "from {before} kB to {after} kB");
}
