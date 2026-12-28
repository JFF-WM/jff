//! Tests for `jff_wm::ipc`.

use std::io;
use std::io::Read;
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use jff_wm::desk::Goto;
use jff_wm::ipc::events::{Group, GroupSet};
use jff_wm::ipc::{
    parse_request, split_style, ClickButton, LayoutTarget, Maximize, OnTop, Outbox, Request, Stick,
    Subscriber, TagOp, COMMANDS, MAX_PENDING,
};
use jff_wm::primitives::json::{json_opt, json_str, pretty};
use jff_wm::primitives::layout::MonitorTarget;

#[test]
fn requests_are_parsed() {
    assert_eq!(parse_request("windows"), Ok(Request::Windows));
    assert_eq!(parse_request("status"), Ok(Request::Status));
    assert_eq!(
        parse_request("window-thumbnail 5"),
        Ok(Request::WindowThumbnail(5, None, false, false))
    );
    assert_eq!(
        parse_request("window-thumbnail 5 640 400"),
        Ok(Request::WindowThumbnail(5, Some((640, 400)), false, false))
    );
    assert_eq!(
        parse_request("window-thumbnail 5 640 400 own"),
        Ok(Request::WindowThumbnail(5, Some((640, 400)), true, false))
    );
    assert!(matches!(
        parse_request("window-thumbnail 5 640 400 raw"),
        Ok(Request::WindowThumbnail(5, Some((640, 400)), false, true))
    ));
    assert!(matches!(
        parse_request("window-thumbnail 5 640 400 own raw"),
        Ok(Request::WindowThumbnail(5, Some((640, 400)), true, true))
    ));
    assert!(parse_request("window-thumbnail 5 640 400 raw own").is_err());
    assert!(parse_request("window-thumbnail 5 640 400 other").is_err());
    assert!(parse_request("window-thumbnail").is_err());
    assert!(parse_request("window-thumbnail 5 640").is_err());
    assert!(parse_request("window-thumbnail 5 0 400").is_err());
    assert!(parse_request("window-thumbnail x").is_err());
    assert_eq!(parse_request("outputs"), Ok(Request::Outputs));
    assert_eq!(
        parse_request("output create"),
        Ok(Request::OutputCreate(None, None, None))
    );
    assert_eq!(
        parse_request("output create 1920x1080"),
        Ok(Request::OutputCreate(Some((1920, 1080)), None, None))
    );
    assert_eq!(
        parse_request("output create 1280X720"),
        Ok(Request::OutputCreate(Some((1280, 720)), None, None))
    );
    assert_eq!(
        parse_request("output create 800 600"),
        Ok(Request::OutputCreate(Some((800, 600)), None, None))
    );
    assert_eq!(
        parse_request("output remove TRANSIENT-0"),
        Ok(Request::OutputRemove("TRANSIENT-0".to_string()))
    );
    assert!(parse_request("output").is_err());
    assert_eq!(
        parse_request("output create hdr"),
        Ok(Request::OutputCreate(None, None, Some(1000)))
    );
    assert_eq!(
        parse_request("output create 1920x1080 hdr=650"),
        Ok(Request::OutputCreate(Some((1920, 1080)), None, Some(650)))
    );
    assert_eq!(
        parse_request("output create 1920x1080 fps=120"),
        Ok(Request::OutputCreate(Some((1920, 1080)), Some(120), None))
    );
    assert_eq!(
        parse_request("output create fps=90 hdr"),
        Ok(Request::OutputCreate(None, Some(90), Some(1000)))
    );
    for wrong in [
        "fps=",
        "fps=0",
        "fps=500",
        "hdr fps=60",
        "hdr=",
        "hdr=50",
        "hdr=99999",
        "hdrx",
        "hdr 1920x1080",
    ] {
        assert!(parse_request(&format!("output create {wrong}")).is_err());
    }
    assert!(parse_request("output create 1920").is_err());
    assert_eq!(
        parse_request("cursor-image"),
        Ok(Request::CursorImage(None))
    );
    assert_eq!(
        parse_request("cursor-image 7"),
        Ok(Request::CursorImage(Some(7)))
    );
    assert!(parse_request("cursor-image x").is_err());
    assert!(parse_request("cursor-image 7 8").is_err());
    assert!(parse_request("output create 0x1080").is_err());
    assert!(parse_request("output create -5x10").is_err());
    assert!(parse_request("output create axb").is_err());
    assert!(parse_request("output create 1 2 3").is_err());
    assert!(parse_request("output remove").is_err());
    assert_eq!(parse_request("  focused \n"), Ok(Request::Focused));
    assert_eq!(parse_request("window-info"), Ok(Request::Info(None)));
    assert_eq!(parse_request("window-info 7"), Ok(Request::Info(Some(7))));
    assert_eq!(parse_request("close 3"), Ok(Request::Close(Some(3))));
    assert_eq!(
        parse_request("toggle-maximize"),
        Ok(Request::Maximize(None, Maximize::Toggle))
    );
    assert_eq!(
        parse_request("unmaximize 2"),
        Ok(Request::Maximize(Some(2), Maximize::Off))
    );
    assert_eq!(parse_request("minimize"), Ok(Request::Minimize(None, true)));
    assert_eq!(
        parse_request("unminimize 4"),
        Ok(Request::Minimize(Some(4), false))
    );
    assert_eq!(
        parse_request("fullscreen"),
        Ok(Request::Fullscreen(None, true))
    );
    assert_eq!(
        parse_request("fullscreen 5"),
        Ok(Request::Fullscreen(Some(5), true))
    );
    assert_eq!(
        parse_request("unfullscreen 5"),
        Ok(Request::Fullscreen(Some(5), false))
    );
    assert_eq!(parse_request("focus 4"), Ok(Request::Focus(4)));
    assert_eq!(parse_request("workspaces"), Ok(Request::Workspaces));
    assert_eq!(parse_request("containers"), Ok(Request::Containers));
    assert_eq!(parse_request(" containers \n"), Ok(Request::Containers));
    assert!(parse_request("containers 3").is_err());
    assert!(COMMANDS.contains("containers"));
    assert_eq!(
        parse_request("screenshot-area"),
        Ok(Request::ScreenshotArea)
    );
    assert_eq!(
        parse_request(" screenshot-fullscreen \n"),
        Ok(Request::ScreenshotFullscreen)
    );
    assert_eq!(
        parse_request("screenshot-window"),
        Ok(Request::ScreenshotWindow(None))
    );
    assert_eq!(
        parse_request("screenshot-window 7"),
        Ok(Request::ScreenshotWindow(Some(7)))
    );
    assert_eq!(
        parse_request("move-to-container 0 7"),
        Ok(Request::MoveToContainer(0, Some(7)))
    );
    assert_eq!(
        parse_request("container-with 3"),
        Ok(Request::ContainerWith(3, None))
    );
    assert!(parse_request("move-to-container").is_err());
    assert!(parse_request("move-to-container Dev").is_err());
    assert!(parse_request("container-with 1 2 3").is_err());
    assert_eq!(
        parse_request("leave-container 7"),
        Ok(Request::LeaveContainer(Some(7)))
    );
    assert!(parse_request("screenshot-area now").is_err());
    assert_eq!(
        parse_request("workspace 3"),
        Ok(Request::Workspace(Goto::To(2)))
    );
    assert_eq!(
        parse_request("workspace next"),
        Ok(Request::Workspace(Goto::Next))
    );
    assert_eq!(
        parse_request("workspace prev"),
        Ok(Request::Workspace(Goto::Prev))
    );
    assert_eq!(
        parse_request("move-to-workspace 2"),
        Ok(Request::MoveToWorkspace(None, 2))
    );
    assert_eq!(
        parse_request("move-to-workspace 2 9"),
        Ok(Request::MoveToWorkspace(Some(9), 2))
    );
}

#[test]
fn keyboard_layout_commands_are_parsed() {
    assert_eq!(
        parse_request("keyboard-layouts"),
        Ok(Request::KeyboardLayouts)
    );
    assert!(parse_request("keyboard-layouts 1").is_err());
    assert_eq!(
        parse_request("switch-layout next"),
        Ok(Request::SwitchLayout(LayoutTarget::Next))
    );
    assert_eq!(
        parse_request("switch-layout prev"),
        Ok(Request::SwitchLayout(LayoutTarget::Prev))
    );
    assert_eq!(
        parse_request("switch-layout 2"),
        Ok(Request::SwitchLayout(LayoutTarget::Number(2)))
    );
    assert_eq!(
        parse_request("switch-layout br"),
        Ok(Request::SwitchLayout(LayoutTarget::Code("br".into())))
    );
    let err = parse_request("switch-layout 0").unwrap_err();
    assert!(err.contains("count from 1"), "{err}");
    assert!(parse_request("switch-layout").is_err());
    assert!(parse_request("switch-layout us br").is_err());
    assert!(COMMANDS.contains("keyboard-layouts"));
    assert!(COMMANDS.contains("switch-layout"));
}

#[test]
fn scratchpad_commands_are_parsed() {
    assert_eq!(
        parse_request("move-to-scratchpad"),
        Ok(Request::MoveToScratchpad(None))
    );
    assert_eq!(
        parse_request("move-to-scratchpad 4"),
        Ok(Request::MoveToScratchpad(Some(4)))
    );
    assert_eq!(parse_request("scratchpad"), Ok(Request::Scratchpad(None)));
    assert_eq!(
        parse_request("scratchpad 4"),
        Ok(Request::Scratchpad(Some(4)))
    );
    assert!(parse_request("scratchpad x").is_err());
    assert!(parse_request("scratchpad 1 2").is_err());
    assert!(COMMANDS.contains("move-to-scratchpad"));
    assert!(COMMANDS.contains("scratchpad,"));
}

#[test]
fn watch_is_parsed() {
    assert_eq!(parse_request("watch"), Ok(Request::Watch(vec![])));
    assert_eq!(parse_request("  watch \n"), Ok(Request::Watch(vec![])));
    assert_eq!(
        parse_request("watch windows workspaces"),
        Ok(Request::Watch(vec![Group::Windows, Group::Workspaces]))
    );
    assert_eq!(
        parse_request("watch keyboard"),
        Ok(Request::Watch(vec![Group::Keyboard]))
    );
    assert_eq!(
        parse_request("watch focus outputs modes"),
        Ok(Request::Watch(vec![
            Group::Focus,
            Group::Outputs,
            Group::Modes
        ]))
    );
    let err = parse_request("watch windows panels").unwrap_err();
    assert!(err.contains("\"panels\""), "{err}");
    assert!(err.contains(Group::NAMES), "{err}");
    assert!(parse_request("windows focus").is_err());
    assert!(parse_request("watch close").is_err());
    assert!(parse_request("watch 3").is_err());
    assert!(COMMANDS.contains("watch"));
}

#[test]
fn spawn_commands_are_parsed() {
    assert_eq!(
        parse_request("spawn firefox"),
        Ok(Request::Spawn(vec!["firefox".into()]))
    );
    assert_eq!(
        parse_request("spawn firefox --new-window https://example.com"),
        Ok(Request::Spawn(vec![
            "firefox".into(),
            "--new-window".into(),
            "https://example.com".into(),
        ]))
    );
    assert_eq!(
        parse_request("spawn-sh grim -g \"$(slurp)\" out.png"),
        Ok(Request::SpawnShell("grim -g \"$(slurp)\" out.png".into()))
    );
    assert_eq!(
        parse_request("spawn-sh echo 'a  b'"),
        Ok(Request::SpawnShell("echo 'a  b'".into()))
    );
    assert_eq!(
        parse_request("spawn-sh   swaylock"),
        Ok(Request::SpawnShell("swaylock".into()))
    );
    assert!(parse_request("spawn").is_err());
    assert!(parse_request("spawn-sh").is_err());
    assert!(parse_request("spawn-sh   ").is_err());
}

#[test]
fn bad_workspace_requests_are_refused() {
    assert!(parse_request("workspace").is_err());
    assert!(parse_request("workspace 0").is_err());
    assert!(parse_request("workspace x").is_err());
    assert!(parse_request("workspace 1 2").is_err());
    assert!(parse_request("workspaces 1").is_err());
    assert!(parse_request("move-to-workspace").is_err());
    assert!(parse_request("move-to-workspace 1 x").is_err());
}

#[test]
fn bad_requests_are_refused() {
    assert!(parse_request("").is_err());
    assert!(parse_request("fly").is_err());
    assert!(parse_request("close abc").is_err());
    assert!(parse_request("close 1 2").is_err());
    assert!(parse_request("focus").is_err());
    assert!(parse_request("windows 1").is_err());
    assert!(parse_request("status 1").is_err());
    assert!(parse_request("fullscreen 1 2").is_err());
}

#[test]
fn json_strings_are_escaped() {
    assert_eq!(json_str("plain"), "\"plain\"");
    assert_eq!(json_str("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    assert_eq!(json_str("\u{1}"), "\"\\u0001\"");
    assert_eq!(json_str("héllo ✓"), "\"héllo ✓\"");
    assert_eq!(json_opt(None), "null");
}

struct FakeSocket {
    taken: Vec<u8>,
    take: usize,
    room: usize,
    error: Option<io::ErrorKind>,
    writes: usize,
}

impl FakeSocket {
    fn new(take: usize, room: usize) -> Self {
        Self {
            taken: Vec::new(),
            take,
            room,
            error: None,
            writes: 0,
        }
    }
}

impl Write for FakeSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writes += 1;
        if let Some(kind) = self.error {
            return Err(kind.into());
        }
        if self.room == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = buf.len().min(self.take).min(self.room);
        self.taken.extend_from_slice(&buf[..n]);
        self.room -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_roomy_socket_takes_everything_at_once() {
    let mut out = Outbox::new(1024);
    let mut socket = FakeSocket::new(usize::MAX, usize::MAX);
    assert!(out.enqueue(b"one\n"));
    assert!(out.enqueue(b"two\n"));
    out.flush(&mut socket).unwrap();
    assert_eq!(socket.taken, b"one\ntwo\n");
    assert!(out.pending.is_empty());
    let writes = socket.writes;
    out.flush(&mut socket).unwrap();
    assert_eq!(socket.writes, writes);
}

#[test]
fn a_full_socket_keeps_the_rest_queued_in_order() {
    let mut out = Outbox::new(1024);
    let mut socket = FakeSocket::new(3, 5);
    assert!(out.enqueue(b"abcdefghij"));
    out.flush(&mut socket).unwrap();
    assert_eq!(socket.taken, b"abcde");
    assert_eq!(out.pending.len(), 5);
    assert!(out.enqueue(b"KLM"));
    socket.room = 100;
    out.flush(&mut socket).unwrap();
    assert_eq!(socket.taken, b"abcdefghijKLM");
    assert!(out.pending.is_empty());
}

#[test]
fn the_queue_has_a_limit_and_refuses_whole_messages() {
    let mut out = Outbox::new(10);
    assert!(out.enqueue(b"123456"));
    assert!(!out.enqueue(b"78901"));
    assert_eq!(out.pending.len(), 6);
    assert!(out.enqueue(b"7890"));
    assert!(!out.enqueue(b"1"));
    assert!(!Outbox::new(0).enqueue(b"x"));
    assert!(Outbox::new(0).enqueue(b""));
    let mut socket = FakeSocket::new(4, 4);
    out.flush(&mut socket).unwrap();
    assert!(out.enqueue(b"abcd"));
}

#[test]
fn socket_errors_are_reported() {
    for kind in [
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::ConnectionReset,
        io::ErrorKind::PermissionDenied,
    ] {
        let mut out = Outbox::new(1024);
        let mut socket = FakeSocket::new(usize::MAX, usize::MAX);
        socket.error = Some(kind);
        assert!(out.enqueue(b"x\n"));
        assert_eq!(out.flush(&mut socket).unwrap_err().kind(), kind);
    }
}

#[test]
fn interrupted_writes_are_retried_and_zero_writes_are_an_error() {
    struct Flaky(u8, Vec<u8>);
    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.0 > 0 {
                self.0 -= 1;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.1.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut out = Outbox::new(64);
    let mut flaky = Flaky(2, Vec::new());
    assert!(out.enqueue(b"hello\n"));
    out.flush(&mut flaky).unwrap();
    assert_eq!(flaky.1, b"hello\n");

    struct Zero;
    impl Write for Zero {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Ok(0)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    assert!(out.enqueue(b"x"));
    assert_eq!(
        out.flush(&mut Zero).unwrap_err().kind(),
        io::ErrorKind::WriteZero
    );
}

#[test]
fn a_slow_reader_is_dropped_when_events_pile_up() {
    let mut out = Outbox::new(MAX_PENDING);
    let mut socket = FakeSocket::new(usize::MAX, 0);
    let event = vec![b'x'; 1024];
    let mut queued = 0;
    while out.enqueue(&event) {
        out.flush(&mut socket).unwrap();
        queued += 1;
    }
    assert_eq!(queued, MAX_PENDING / 1024);
    assert!(socket.taken.is_empty());
}

#[test]
fn a_watcher_over_a_real_socket_pair() {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let mut watcher = Subscriber {
        id: 1,
        stream: ours,
        groups: GroupSet::ALL,
        out: Outbox::new(MAX_PENDING),
    };
    assert!(watcher.send(b"{\"event\":\"snapshot\"}\n"));
    assert!(watcher.service());
    let mut got = [0u8; 64];
    let n = theirs.read(&mut got).unwrap();
    assert_eq!(&got[..n], b"{\"event\":\"snapshot\"}\n");

    theirs.write_all(b"hello?\n").unwrap();
    assert!(watcher.service());

    theirs.shutdown(Shutdown::Write).unwrap();
    assert!(!watcher.service());
}

#[test]
fn a_dropped_watcher_hangs_up() {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    let polled = ours.try_clone().unwrap();
    let watcher = Subscriber {
        id: 1,
        stream: ours,
        groups: GroupSet::ALL,
        out: Outbox::new(MAX_PENDING),
    };
    drop(watcher);
    let mut buf = [0u8; 8];
    assert_eq!(theirs.read(&mut buf).unwrap(), 0, "the client sees EOF");
    drop(polled);
}

#[test]
fn a_dead_peer_is_noticed_on_write() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let mut watcher = Subscriber {
        id: 1,
        stream: ours,
        groups: GroupSet::ALL,
        out: Outbox::new(MAX_PENDING),
    };
    drop(theirs);
    assert!(!watcher.send(b"a\n"));
}

#[test]
fn move_cursor_parses_two_numbers() {
    assert_eq!(
        parse_request("move-cursor 100 200"),
        Ok(Request::MoveCursor(100, 200))
    );
    assert_eq!(
        parse_request("move-cursor -50 3000"),
        Ok(Request::MoveCursor(-50, 3000))
    );
    assert!(parse_request("move-cursor").is_err());
    assert!(parse_request("move-cursor 1").is_err());
    assert!(parse_request("move-cursor 1 2 3").is_err());
    assert!(parse_request("move-cursor a b").is_err());
    assert!(parse_request("move-cursor 1.5 2").is_err());
}

#[test]
fn move_cursor_rel_parses_two_signed_numbers() {
    assert_eq!(
        parse_request("move-cursor-rel 10 -20"),
        Ok(Request::MoveCursorRel(10, -20))
    );
    assert_eq!(
        parse_request("move-cursor-rel -5 0"),
        Ok(Request::MoveCursorRel(-5, 0))
    );
    assert!(parse_request("move-cursor-rel").is_err());
    assert!(parse_request("move-cursor-rel 1").is_err());
    assert!(parse_request("move-cursor-rel 1 2 3").is_err());
    assert!(parse_request("move-cursor-rel a b").is_err());
    assert!(parse_request("move-cursor-rel 1.5 2").is_err());
}

#[test]
fn cursor_position_takes_no_arguments() {
    assert_eq!(
        parse_request("cursor-position"),
        Ok(Request::CursorPosition)
    );
    assert!(parse_request("cursor-position 1").is_err());
}

#[test]
fn ping_takes_no_arguments() {
    assert_eq!(parse_request("ping"), Ok(Request::Ping));
    assert!(parse_request("ping 1").is_err());
    assert!(COMMANDS.contains("ping,"));
}

#[test]
fn pointer_stream_takes_no_arguments() {
    assert_eq!(parse_request("pointer-stream"), Ok(Request::PointerStream));
    assert!(parse_request("pointer-stream 1").is_err());
}

#[test]
fn click_parses_left_right_and_middle_only() {
    assert_eq!(
        parse_request("click left"),
        Ok(Request::Click(ClickButton::Left))
    );
    assert_eq!(
        parse_request("click right"),
        Ok(Request::Click(ClickButton::Right))
    );
    assert_eq!(
        parse_request("click middle"),
        Ok(Request::Click(ClickButton::Middle))
    );
    assert!(parse_request("click").is_err());
    assert!(parse_request("click back").is_err());
    assert!(parse_request("click left right").is_err());
    assert!(parse_request("click 1").is_err());
}

#[test]
fn type_key_takes_one_key() {
    assert_eq!(
        parse_request("type-key a"),
        Ok(Request::TypeKey("a".to_string()))
    );
    assert_eq!(
        parse_request("type-key ctrl+shift+t"),
        Ok(Request::TypeKey("ctrl+shift+t".to_string()))
    );
    assert!(parse_request("type-key").is_err());
    assert!(parse_request("type-key a b").is_err());
    assert_eq!(
        parse_request("type-key-only ctrl+v"),
        Ok(Request::TypeKeyOnly("ctrl+v".to_string(), 1))
    );
    assert_eq!(
        parse_request("type-key-only BackSpace 20"),
        Ok(Request::TypeKeyOnly("BackSpace".to_string(), 20))
    );
    assert!(parse_request("type-key-only a 0").is_err());
    assert!(parse_request("type-key-only a 1 2").is_err());
    assert!(parse_request("type-key-only").is_err());
    assert!(COMMANDS.contains("type-key-only"));
}

#[test]
fn hold_key_takes_a_key_and_optionally_milliseconds() {
    assert_eq!(
        parse_request("hold-key b 100"),
        Ok(Request::HoldKey("b".to_string(), Some(100)))
    );
    assert_eq!(
        parse_request("hold-key   b    100"),
        Ok(Request::HoldKey("b".to_string(), Some(100)))
    );
    // without a time the key stays down until `release-key`
    assert_eq!(
        parse_request("hold-key ctrl+c"),
        Ok(Request::HoldKey("ctrl+c".to_string(), None))
    );
    assert!(parse_request("hold-key").is_err());
    assert!(parse_request("hold-key b 0").is_err());
    assert!(parse_request("hold-key b -5").is_err());
    assert!(parse_request("hold-key b 100ms").is_err());
    assert!(parse_request("hold-key b 60001").is_err());
    assert!(parse_request("hold-key b 100 200").is_err());
}

#[test]
fn release_key_takes_an_optional_key() {
    assert_eq!(parse_request("release-key"), Ok(Request::ReleaseKey(None)));
    assert_eq!(
        parse_request("release-key ctrl+c"),
        Ok(Request::ReleaseKey(Some("ctrl+c".to_string())))
    );
    assert!(parse_request("release-key a b").is_err());
    assert!(COMMANDS.contains("release-key"));
}

#[test]
fn click_hold_takes_a_button_and_optionally_milliseconds() {
    assert_eq!(
        parse_request("click-hold left 500"),
        Ok(Request::ClickHold(ClickButton::Left, Some(500)))
    );
    assert_eq!(
        parse_request("click-hold   right    1"),
        Ok(Request::ClickHold(ClickButton::Right, Some(1)))
    );
    assert_eq!(
        parse_request("click-hold middle 60000"),
        Ok(Request::ClickHold(ClickButton::Middle, Some(60000)))
    );
    // without a time the button stays down until `click-release`
    assert_eq!(
        parse_request("click-hold left"),
        Ok(Request::ClickHold(ClickButton::Left, None))
    );
    assert!(parse_request("click-hold").is_err());
    assert!(parse_request("click-hold 500").is_err());
    assert!(parse_request("click-hold left 0").is_err());
    assert!(parse_request("click-hold left -5").is_err());
    assert!(parse_request("click-hold left 500ms").is_err());
    assert!(parse_request("click-hold left 60001").is_err());
    assert!(parse_request("click-hold left 500 1").is_err());
    assert!(parse_request("click-hold side 500").is_err());
    assert!(parse_request("click-hold side").is_err());
    assert!(COMMANDS.contains("click-hold"));
}

#[test]
fn click_release_takes_an_optional_button() {
    assert_eq!(
        parse_request("click-release"),
        Ok(Request::ClickRelease(None))
    );
    assert_eq!(
        parse_request("click-release right"),
        Ok(Request::ClickRelease(Some(ClickButton::Right)))
    );
    assert!(parse_request("click-release side").is_err());
    assert!(parse_request("click-release left right").is_err());
    assert!(parse_request("click-release 500").is_err());
    assert!(COMMANDS.contains("click-release"));
}

#[test]
fn toggle_overview_takes_no_arguments() {
    assert_eq!(
        parse_request("toggle-overview"),
        Ok(Request::ToggleOverview)
    );
    assert!(parse_request("toggle-overview 1").is_err());
    assert!(parse_request("toggle-overview open").is_err());
}

#[test]
fn hwga_takes_a_switch_or_nothing() {
    use jff_wm::ipc::HwgaOp;
    assert_eq!(parse_request("hwga"), Ok(Request::Hwga(HwgaOp::Get)));
    assert_eq!(parse_request("hwga on"), Ok(Request::Hwga(HwgaOp::On)));
    assert_eq!(parse_request("hwga off"), Ok(Request::Hwga(HwgaOp::Off)));
    assert_eq!(
        parse_request("hwga reset"),
        Ok(Request::Hwga(HwgaOp::Reset))
    );
    assert_eq!(parse_request("hwga last"), Ok(Request::Hwga(HwgaOp::Last)));
    assert!(parse_request("hwga maybe").is_err());
    assert!(COMMANDS.contains("hwga"));
}

#[test]
fn stats_requests_take_no_arguments() {
    assert_eq!(parse_request("stats"), Ok(Request::Stats));
    assert_eq!(parse_request("toggle-stats"), Ok(Request::ToggleStats));
    assert!(parse_request("stats 1").is_err());
    assert!(parse_request("toggle-stats on").is_err());
    assert!(COMMANDS.contains("stats"));
    assert!(COMMANDS.contains("toggle-stats"));
}

#[test]
fn toggle_damage_view_takes_no_arguments() {
    assert_eq!(
        parse_request("toggle-damage-view"),
        Ok(Request::ToggleDamageView)
    );
    assert!(parse_request("toggle-damage-view on").is_err());
    assert!(COMMANDS.contains("toggle-damage-view"));
}

#[test]
fn outputs_takes_no_arguments() {
    assert_eq!(parse_request(" outputs \n"), Ok(Request::Outputs));
    assert!(parse_request("outputs DP-1").is_err());
    assert!(COMMANDS.contains("outputs"));
}

#[test]
fn hotkeys_takes_no_arguments() {
    assert_eq!(parse_request(" hotkeys \n"), Ok(Request::Hotkeys));
    assert!(parse_request("hotkeys 1").is_err());
    assert!(COMMANDS.contains("hotkeys"));
}

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_string).collect()
}

#[test]
fn pretty_puts_one_member_per_line() {
    assert_eq!(
        pretty("{\"ok\":true,\"windows\":[],\"a\":{},\"b\":[1,{\"c\":null}]}"),
        "{\n  \"ok\": true,\n  \"windows\": [],\n  \"a\": {},\n  \"b\": [\n    1,\n    {\n      \"c\": null\n    }\n  ]\n}"
    );
}

#[test]
fn pretty_leaves_strings_alone() {
    // Brackets, commas, colons, an escaped quote and an escaped backslash inside a string.
    let json = "{\"title\":\"a, {b}: [c] \\\" \\\\\",\"n\":1}";
    assert_eq!(
        pretty(json),
        "{\n  \"title\": \"a, {b}: [c] \\\" \\\\\",\n  \"n\": 1\n}"
    );
    // A string that ends in an escaped backslash does end there.
    assert_eq!(
        pretty("{\"a\":\"\\\\\",\"b\":2}"),
        "{\n  \"a\": \"\\\\\",\n  \"b\": 2\n}"
    );
}

#[test]
fn pretty_does_not_change_the_json() {
    let compact =
        "{\"event\":\"snapshot\",\"windows\":[{\"id\":1,\"title\":\"x y\"}],\"locked\":false}";
    let again: String = {
        // Take every whitespace outside of strings out again.
        let mut out = String::new();
        let (mut in_string, mut escaped) = (false, false);
        for c in pretty(compact).chars() {
            if in_string {
                out.push(c);
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = true;
                out.push(c);
            } else if !c.is_whitespace() {
                out.push(c);
            }
        }
        out
    };
    assert_eq!(again, compact);
}

#[test]
fn the_style_flags_come_before_the_command() {
    let args = words("windows");
    assert_eq!(split_style(&args), (None, &args[..]));

    let args = words("--pretty windows");
    assert_eq!(split_style(&args), (Some(true), &args[1..]));

    let args = words("-c status");
    assert_eq!(split_style(&args), (Some(false), &args[1..]));

    // The last one wins, and a flag after the command is the command's.
    let args = words("-p --compact outputs");
    assert_eq!(split_style(&args), (Some(false), &args[2..]));
    let args = words("spawn-sh ls -c");
    assert_eq!(split_style(&args), (None, &args[..]));

    let args = words("--pretty");
    assert!(split_style(&args).1.is_empty());
}

#[test]
fn tag_and_untag_are_parsed() {
    assert_eq!(parse_request("tag"), Ok(Request::Tag(None, TagOp::Show)));
    assert_eq!(
        parse_request("tag obs-dock"),
        Ok(Request::Tag(None, TagOp::Set("obs-dock".to_string())))
    );
    assert_eq!(
        parse_request("tag obs-dock 12"),
        Ok(Request::Tag(Some(12), TagOp::Set("obs-dock".to_string())))
    );
    assert_eq!(parse_request("untag"), Ok(Request::Tag(None, TagOp::Clear)));
    assert_eq!(
        parse_request("untag 4"),
        Ok(Request::Tag(Some(4), TagOp::Clear))
    );
    assert!(parse_request("tag a 1 2").is_err());
    assert!(parse_request("tag a b").is_err());
    assert!(COMMANDS.contains("tag"));
}

#[test]
fn container_layout_requests_are_parsed() {
    assert_eq!(
        parse_request("layout-save Dev"),
        Ok(Request::LayoutSave("Dev".into(), None))
    );
    assert_eq!(
        parse_request("layout-save Dev 7"),
        Ok(Request::LayoutSave("Dev".into(), Some(7)))
    );
    assert_eq!(
        parse_request("layout-apply Dev"),
        Ok(Request::LayoutApply("Dev".into(), None))
    );
    assert_eq!(
        parse_request("layout-apply Dev 7"),
        Ok(Request::LayoutApply("Dev".into(), Some(7)))
    );
    assert_eq!(parse_request("layout-list"), Ok(Request::LayoutList));
    assert_eq!(
        parse_request("layout-delete Dev"),
        Ok(Request::LayoutDelete("Dev".into()))
    );
    assert!(parse_request("layout-save").is_err());
    assert!(parse_request("layout-save Dev x").is_err());
    assert!(parse_request("layout-save Dev 7 8").is_err());
    assert!(parse_request("layout-apply").is_err());
    assert!(parse_request("layout-list 3").is_err());
    assert!(parse_request("layout-delete").is_err());
    assert!(parse_request("layout-delete a b").is_err());
    for command in [
        "layout-save",
        "layout-apply",
        "layout-list",
        "layout-delete",
    ] {
        assert!(COMMANDS.contains(command));
    }
}

#[test]
fn clipboard_requests_are_parsed() {
    assert_eq!(
        parse_request("clipboard-history"),
        Ok(Request::ClipboardHistory)
    );
    assert_eq!(
        parse_request("clipboard-select 12"),
        Ok(Request::ClipboardSelect(12))
    );
    assert_eq!(
        parse_request("clipboard-clear"),
        Ok(Request::ClipboardClear)
    );
    assert!(parse_request("clipboard-history 1").is_err());
    assert!(parse_request("clipboard-clear now").is_err());
    assert!(parse_request("clipboard-select").is_err());
    assert!(parse_request("clipboard-select 1 2").is_err());
    let err = parse_request("clipboard-select first").unwrap_err();
    assert!(err.contains("clipboard-history"), "{err}");
    assert!(parse_request("clipboard-select -3").is_err());
    for command in ["clipboard-history", "clipboard-select", "clipboard-clear"] {
        assert!(COMMANDS.contains(command));
    }
}

#[test]
fn monitor_requests_are_parsed() {
    assert_eq!(
        parse_request("focus-monitor right"),
        Ok(Request::FocusMonitor(MonitorTarget::Right))
    );
    assert_eq!(
        parse_request("focus-monitor DP-2"),
        Ok(Request::FocusMonitor(MonitorTarget::Named(
            "DP-2".to_string()
        )))
    );
    assert_eq!(
        parse_request("move-to-monitor next"),
        Ok(Request::MoveToMonitor(None, MonitorTarget::Next))
    );
    assert_eq!(
        parse_request("move-to-monitor left 9"),
        Ok(Request::MoveToMonitor(Some(9), MonitorTarget::Left))
    );
    assert_eq!(
        parse_request("move-workspace-to-monitor up"),
        Ok(Request::MoveWorkspaceToMonitor(MonitorTarget::Up))
    );
}

#[test]
fn bad_monitor_requests_are_refused() {
    assert!(parse_request("focus-monitor").is_err());
    assert!(parse_request("focus-monitor left right").is_err());
    assert!(parse_request("move-to-monitor").is_err());
    assert!(parse_request("move-to-monitor left x").is_err());
    assert!(parse_request("move-to-monitor left 1 2").is_err());
    assert!(parse_request("move-workspace-to-monitor").is_err());
    assert!(parse_request("move-workspace-to-monitor left 1").is_err());
}

#[test]
fn hdr_commands_are_parsed() {
    use jff_wm::primitives::hdr_output::HdrChange;
    assert_eq!(
        parse_request("hdr toggle"),
        Ok(Request::Hdr(HdrChange::Toggle, None))
    );
    assert_eq!(
        parse_request("hdr on DP-1"),
        Ok(Request::Hdr(HdrChange::On, Some("DP-1".to_string())))
    );
    assert_eq!(
        parse_request("hdr off"),
        Ok(Request::Hdr(HdrChange::Off, None))
    );
    assert!(parse_request("hdr").is_err());
    assert!(parse_request("hdr maybe").is_err());
    assert!(parse_request("hdr on DP-1 extra").is_err());
    assert!(COMMANDS.contains("hdr"));
    assert!(COMMANDS.contains("sdr-white"));
}

#[test]
fn sdr_white_commands_are_parsed() {
    use jff_wm::primitives::hdr_output::HdrChange;
    assert_eq!(
        parse_request("sdr-white 250"),
        Ok(Request::Hdr(HdrChange::SdrWhite(250), None))
    );
    assert_eq!(
        parse_request("sdr-white +20 HDMI-A-2"),
        Ok(Request::Hdr(
            HdrChange::SdrWhiteBy(20),
            Some("HDMI-A-2".to_string())
        ))
    );
    assert_eq!(
        parse_request("sdr-white -20"),
        Ok(Request::Hdr(HdrChange::SdrWhiteBy(-20), None))
    );
    assert!(parse_request("sdr-white").is_err());
    assert!(parse_request("sdr-white bright").is_err());
    assert!(parse_request("sdr-white 1.5").is_err());
    assert!(parse_request("sdr-white 200 DP-1 more").is_err());
}

#[test]
fn hdr_set_is_parsed_with_the_units_of_the_config() {
    use jff_wm::feature::hdr_control::HdrSetting;
    use jff_wm::primitives::gamut::GamutMap;
    use jff_wm::primitives::hdr_output::ToneMap;
    let set = |line: &str| match parse_request(line) {
        Ok(Request::HdrSet(monitor, setting)) => (monitor, setting),
        other => panic!("{line:?} gave {other:?}"),
    };
    assert_eq!(
        set("hdr-set DP-1 contrast 1.2"),
        ("DP-1".to_string(), HdrSetting::Contrast(Some(1200)))
    );
    assert_eq!(
        set("hdr-set DP-1 hdr-contrast 1.2").1,
        HdrSetting::Contrast(Some(1200))
    );
    assert_eq!(
        set("hdr-set DP-1 hdr-peak 1000").1,
        HdrSetting::Peak(Some(1000))
    );
    assert_eq!(set("hdr-set DP-1 peak default").1, HdrSetting::Peak(None));
    assert_eq!(
        set("hdr-set DP-1 tone-map bt2390").1,
        HdrSetting::ToneMap(Some(ToneMap::Bt2390))
    );
    assert_eq!(
        set("hdr-set DP-1 gamut-map clip").1,
        HdrSetting::GamutMap(Some(GamutMap::Clip))
    );
    assert_eq!(
        set("hdr-set DP-1 black-level -0.5").1,
        HdrSetting::BlackLevel(Some(-500))
    );
    assert_eq!(
        set("hdr-set DP-1 saturation 1.1").1,
        HdrSetting::Saturation(Some(1100))
    );
    assert_eq!(
        set("hdr-set DP-1 white-balance 1.0 0.95 0.9").1,
        HdrSetting::WhiteBalance(Some([1000, 950, 900]))
    );
    assert_eq!(
        set("hdr-set DP-1 white-balance default").1,
        HdrSetting::WhiteBalance(None)
    );
}

#[test]
fn hdr_set_refuses_what_the_config_would_refuse() {
    for line in [
        "hdr-set",
        "hdr-set DP-1",
        "hdr-set DP-1 contrast",
        "hdr-set DP-1 contrast 2.5",
        "hdr-set DP-1 contrast high",
        "hdr-set DP-1 contrast 1.2 1.3",
        "hdr-set DP-1 peak 50",
        "hdr-set DP-1 peak 1000.5",
        "hdr-set DP-1 black-level 9",
        "hdr-set DP-1 saturation -1",
        "hdr-set DP-1 tone-map reinhard",
        "hdr-set DP-1 gamut-map nearest",
        "hdr-set DP-1 white-balance 1.0 1.0",
        "hdr-set DP-1 white-balance 1.0 1.0 1.6",
        "hdr-set DP-1 sdr-white 203",
        "hdr-set DP-1 volume 3",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
}

#[test]
fn scroll_is_parsed() {
    use jff_wm::ipc::ScrollDirection;
    assert_eq!(
        parse_request("scroll up"),
        Ok(Request::Scroll(ScrollDirection::Up, 1))
    );
    assert_eq!(
        parse_request("scroll down 5"),
        Ok(Request::Scroll(ScrollDirection::Down, 5))
    );
    assert_eq!(
        parse_request("scroll left 100"),
        Ok(Request::Scroll(ScrollDirection::Left, 100))
    );
    assert_eq!(
        parse_request("scroll right 2"),
        Ok(Request::Scroll(ScrollDirection::Right, 2))
    );
    for line in [
        "scroll",
        "scroll sideways",
        "scroll up 0",
        "scroll up 101",
        "scroll up -1",
        "scroll up many",
        "scroll up 1 2",
        "scroll 3 up",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    assert!(COMMANDS.contains("scroll"));
}

#[test]
fn zoom_is_parsed() {
    use jff_wm::ipc::ZoomCmd;
    assert_eq!(parse_request("zoom"), Ok(Request::Zoom(ZoomCmd::Status)));
    assert_eq!(
        parse_request("zoom reset"),
        Ok(Request::Zoom(ZoomCmd::Reset))
    );
    assert_eq!(
        parse_request("zoom 10"),
        Ok(Request::Zoom(ZoomCmd::ByPercent(10)))
    );
    assert_eq!(
        parse_request("zoom +25%"),
        Ok(Request::Zoom(ZoomCmd::ByPercent(25)))
    );
    assert_eq!(
        parse_request("zoom -10"),
        Ok(Request::Zoom(ZoomCmd::ByPercent(-10)))
    );
    for line in [
        "zoom 0",
        "zoom 10001",
        "zoom many",
        "zoom 1.5",
        "zoom 10 20",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    assert!(COMMANDS.contains("zoom"));
}

#[test]
fn output_enable_is_parsed() {
    use jff_wm::ipc::OutputOp;
    for (line, op) in [
        ("output on DP-1", OutputOp::On),
        ("output off DP-1", OutputOp::Off),
        ("output toggle DP-1", OutputOp::Toggle),
    ] {
        assert_eq!(
            parse_request(line),
            Ok(Request::OutputEnable(op, "DP-1".to_string())),
            "{line:?}"
        );
    }
    for line in [
        "output off",
        "output on DP-1 DP-2",
        "output DP-1 off",
        "output sleep DP-1",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    // the older forms still parse
    assert!(parse_request("output create").is_ok());
    assert!(parse_request("output remove TRANSIENT-0").is_ok());
}

#[test]
fn dpms_is_parsed() {
    use jff_wm::ipc::DpmsOp;
    assert_eq!(parse_request("dpms"), Ok(Request::Dpms(DpmsOp::Get, None)));
    assert_eq!(
        parse_request("dpms get"),
        Ok(Request::Dpms(DpmsOp::Get, None))
    );
    assert_eq!(
        parse_request("dpms off"),
        Ok(Request::Dpms(DpmsOp::Off, None))
    );
    assert_eq!(
        parse_request("dpms on"),
        Ok(Request::Dpms(DpmsOp::On, None))
    );
    assert_eq!(
        parse_request("dpms toggle"),
        Ok(Request::Dpms(DpmsOp::Toggle, None))
    );
    assert_eq!(
        parse_request("dpms off DP-1"),
        Ok(Request::Dpms(DpmsOp::Off, Some("DP-1".to_string())))
    );
    assert_eq!(
        parse_request("dpms get HDMI-A-1"),
        Ok(Request::Dpms(DpmsOp::Get, Some("HDMI-A-1".to_string())))
    );
    for line in [
        "dpms DP-1",
        "dpms sleep",
        "dpms off DP-1 DP-2",
        "dpms DP-1 off",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    assert!(COMMANDS.contains("dpms"));
}

#[test]
fn cursor_size_is_parsed() {
    use jff_wm::ipc::CursorSizeOp;
    let parsed = |line| parse_request(line);
    assert_eq!(
        parsed("cursor-size"),
        Ok(Request::CursorSize(CursorSizeOp::Get))
    );
    assert_eq!(
        parsed("cursor-size get"),
        Ok(Request::CursorSize(CursorSizeOp::Get))
    );
    assert_eq!(
        parsed("cursor-size set 48"),
        Ok(Request::CursorSize(CursorSizeOp::Set(48)))
    );
    assert_eq!(
        parsed("cursor-size up"),
        Ok(Request::CursorSize(CursorSizeOp::By(4)))
    );
    assert_eq!(
        parsed("cursor-size down"),
        Ok(Request::CursorSize(CursorSizeOp::By(-4)))
    );
    assert_eq!(
        parsed("cursor-size up 10"),
        Ok(Request::CursorSize(CursorSizeOp::By(10)))
    );
    assert_eq!(
        parsed("cursor-size down 10"),
        Ok(Request::CursorSize(CursorSizeOp::By(-10)))
    );
    assert_eq!(
        parsed("cursor-size reset"),
        Ok(Request::CursorSize(CursorSizeOp::Reset))
    );
    for line in [
        "cursor-size set",
        "cursor-size set 0",
        "cursor-size set -3",
        "cursor-size set 513",
        "cursor-size set big",
        "cursor-size up 0",
        "cursor-size down x",
        "cursor-size reset 1",
        "cursor-size grow",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    assert!(COMMANDS.contains("cursor-size"));
}

#[test]
fn layer_all_is_parsed() {
    use jff_wm::ipc::LayerAllOp;
    assert_eq!(
        parse_request("layer-all hide"),
        Ok(Request::LayerAll(LayerAllOp::Hide))
    );
    assert_eq!(
        parse_request("layer-all unhide"),
        Ok(Request::LayerAll(LayerAllOp::Unhide))
    );
    assert_eq!(
        parse_request("layer-all get"),
        Ok(Request::LayerAll(LayerAllOp::Get))
    );
    for line in [
        "layer-all",
        "layer-all toggle",
        "layer-all hide top",
        "layer-all get now",
    ] {
        assert!(parse_request(line).is_err(), "{line:?} was accepted");
    }
    assert!(COMMANDS.contains("layer-all"));
}

#[test]
fn hdr_reset_is_parsed() {
    assert_eq!(
        parse_request("hdr-reset DP-1"),
        Ok(Request::HdrReset("DP-1".to_string()))
    );
    assert!(parse_request("hdr-reset").is_err());
    assert!(parse_request("hdr-reset DP-1 DP-2").is_err());
    assert!(COMMANDS.contains("hdr-set"));
    assert!(COMMANDS.contains("hdr-reset"));
}

#[test]
fn an_hdr_setting_edits_its_own_field_and_reset_restores_the_file() {
    use jff_wm::config::OutputConfig;
    use jff_wm::feature::hdr_control::{restore_hdr_settings, HdrSetting};
    let file = OutputConfig {
        name: "DP-1".to_string(),
        hdr: true,
        sdr_white: Some(250),
        hdr_contrast: Some(1100),
        ..Default::default()
    };
    let mut running = file.clone();
    running.scale = Some(240);
    HdrSetting::Contrast(Some(1500)).apply(&mut running);
    HdrSetting::Peak(Some(800)).apply(&mut running);
    running.sdr_white = Some(400);
    running.hdr = false;
    assert_eq!(running.hdr_contrast, Some(1500));
    assert_eq!(running.hdr_peak, Some(800));

    restore_hdr_settings(&mut running, Some(&file));
    assert!(running.hdr);
    assert_eq!(running.sdr_white, Some(250));
    assert_eq!(running.hdr_contrast, Some(1100));
    assert_eq!(running.hdr_peak, None);
    // what is not an HDR setting stays as it is running
    assert_eq!(running.scale, Some(240));

    // a monitor the file does not mention goes back to the defaults
    restore_hdr_settings(&mut running, None);
    assert!(!running.hdr);
    assert_eq!(running.sdr_white, None);
    assert_eq!(running.hdr_contrast, None);
    assert_eq!(running.scale, Some(240));
}

#[test]
fn hdr_get_is_parsed() {
    assert_eq!(
        parse_request("hdr-get DP-1"),
        Ok(Request::HdrGet("DP-1".to_string()))
    );
    assert!(parse_request("hdr-get").is_err());
    assert!(parse_request("hdr-get DP-1 DP-2").is_err());
    assert!(COMMANDS.contains("hdr-get"));
}

fn hdr_entry() -> jff_wm::config::OutputConfig {
    jff_wm::config::OutputConfig {
        name: "DP-1".to_string(),
        hdr: true,
        sdr_white: Some(203),
        hdr_contrast: Some(1100),
        ..Default::default()
    }
}

#[test]
fn hdr_get_lists_only_what_changed_as_lines_for_the_config() {
    use jff_wm::feature::hdr_control::{hdr_changes, HdrSetting};
    use jff_wm::primitives::hdr_output::ToneMap;
    let file = hdr_entry();
    assert!(hdr_changes(&file, Some(&file)).is_empty());

    let mut running = file.clone();
    running.sdr_white = Some(250);
    HdrSetting::Contrast(Some(1200)).apply(&mut running);
    HdrSetting::Peak(Some(1000)).apply(&mut running);
    HdrSetting::ToneMap(Some(ToneMap::Bt2390)).apply(&mut running);
    HdrSetting::BlackLevel(Some(-500)).apply(&mut running);
    HdrSetting::Saturation(Some(1000)).apply(&mut running);
    HdrSetting::WhiteBalance(Some([1000, 950, 900])).apply(&mut running);
    assert_eq!(
        hdr_changes(&running, Some(&file)),
        vec![
            ("sdr_white", "sdr-white 250".to_string()),
            ("peak", "hdr-peak 1000".to_string()),
            ("tone_map", "hdr-tone-map \"bt2390\"".to_string()),
            ("contrast", "hdr-contrast 1.2".to_string()),
            ("black_level", "hdr-black-level -0.5".to_string()),
            ("saturation", "hdr-saturation 1.0".to_string()),
            (
                "white_balance",
                "hdr-white-balance 1.0 0.95 0.9".to_string()
            ),
        ]
    );
}

#[test]
fn hdr_get_says_to_remove_a_line_that_is_back_at_its_default() {
    use jff_wm::feature::hdr_control::{hdr_changes, HdrSetting};
    let file = hdr_entry();
    let mut running = file.clone();
    HdrSetting::Contrast(None).apply(&mut running);
    running.hdr = false;
    assert_eq!(
        hdr_changes(&running, Some(&file)),
        vec![
            ("hdr", "// remove hdr".to_string()),
            ("contrast", "// remove hdr-contrast".to_string()),
        ]
    );
    // a monitor the file does not mention is compared with the defaults
    assert_eq!(
        hdr_changes(&file, None),
        vec![
            ("hdr", "hdr".to_string()),
            ("sdr_white", "sdr-white 203".to_string()),
            ("contrast", "hdr-contrast 1.1".to_string()),
        ]
    );
}

#[test]
fn hdr_get_replies_with_the_settings_and_the_changes() {
    use jff_wm::feature::hdr_control::{hdr_get_json, HdrSetting};
    let file = hdr_entry();
    let mut running = file.clone();
    HdrSetting::Contrast(Some(1200)).apply(&mut running);
    HdrSetting::WhiteBalance(Some([1000, 950, 900])).apply(&mut running);
    assert_eq!(
        hdr_get_json("DP-1", &running, Some(Some(&file))),
        "{\"ok\":true,\"output\":\"DP-1\",\"settings\":{\"hdr\":true,\"sdr_white\":203,\"sdr_transfer\":null,\
         \"peak\":null,\"min_luminance\":null,\"tone_map\":null,\"contrast\":1.2,\"black_level\":null,\
         \"saturation\":null,\"white_balance\":[1.0,0.95,0.9],\"gamut_map\":null,\"content_metadata\":null},\"changed\":[\"contrast\",\"white_balance\"],\
         \"kdl\":\"hdr-contrast 1.2\\nhdr-white-balance 1.0 0.95 0.9\"}\n"
    );
    // nothing changed
    assert!(hdr_get_json("DP-1", &file, Some(Some(&file))).contains("\"changed\":[],\"kdl\":\"\""));
    // the file could not be read: the settings are still there
    let json = hdr_get_json("DP-1", &running, None);
    assert!(json.contains("\"changed\":null,\"kdl\":null"));
    assert!(json.contains("\"contrast\":1.2"));
}

#[test]
fn hdr_get_reports_the_settings_hdr_set_does_not_change_too() {
    use jff_wm::feature::hdr_control::hdr_settings_json;
    use jff_wm::primitives::hdr_output::SdrTransfer;
    let config = jff_wm::config::OutputConfig {
        sdr_transfer: Some(SdrTransfer::Gamma22),
        hdr_min_luminance: Some(500),
        hdr_content_metadata: Some(false),
        ..Default::default()
    };
    let json = hdr_settings_json(&config);
    assert!(json.contains("\"sdr_transfer\":\"gamma22\""));
    assert!(json.contains("\"min_luminance\":0.05"));
    assert!(json.contains("\"content_metadata\":false"));
}

#[test]
fn always_on_top_requests_are_parsed() {
    assert_eq!(
        parse_request("always-on-top"),
        Ok(Request::AlwaysOnTop(None, OnTop::On))
    );
    assert_eq!(
        parse_request("always-on-top 4"),
        Ok(Request::AlwaysOnTop(Some(4), OnTop::On))
    );
    assert_eq!(
        parse_request("not-always-on-top 4"),
        Ok(Request::AlwaysOnTop(Some(4), OnTop::Off))
    );
    assert_eq!(
        parse_request("toggle-always-on-top"),
        Ok(Request::AlwaysOnTop(None, OnTop::Toggle))
    );
    assert!(parse_request("always-on-top x").is_err());
    assert!(parse_request("always-on-top 1 2").is_err());
    for command in ["always-on-top", "not-always-on-top", "toggle-always-on-top"] {
        assert!(COMMANDS.contains(command));
    }
}

#[test]
fn sticky_requests_are_parsed() {
    assert_eq!(
        parse_request("sticky"),
        Ok(Request::Sticky(None, Stick::On))
    );
    assert_eq!(
        parse_request("sticky 4"),
        Ok(Request::Sticky(Some(4), Stick::On))
    );
    assert_eq!(
        parse_request("unsticky 4"),
        Ok(Request::Sticky(Some(4), Stick::Off))
    );
    assert_eq!(
        parse_request("toggle-sticky"),
        Ok(Request::Sticky(None, Stick::Toggle))
    );
    assert!(parse_request("sticky x").is_err());
    assert!(parse_request("sticky 1 2").is_err());
    for command in ["sticky", "unsticky", "toggle-sticky"] {
        assert!(COMMANDS.contains(command));
    }
}

#[test]
fn focus_urgent_is_parsed() {
    assert_eq!(parse_request("focus-urgent"), Ok(Request::FocusUrgent));
    assert!(parse_request("focus-urgent 4").is_err());
}

#[test]
fn quit_takes_no_arguments() {
    assert_eq!(parse_request("quit"), Ok(Request::Quit));
    assert!(parse_request("quit now").is_err());
    assert!(parse_request("quit 1").is_err());
    assert!(COMMANDS.contains("quit"));
}

#[test]
fn the_scale_of_a_monitor_is_read_and_set() {
    assert_eq!(
        parse_request("output-scale DP-1"),
        Ok(Request::OutputScale("DP-1".to_string(), None))
    );
    assert_eq!(
        parse_request("output-scale DP-1 1.5"),
        Ok(Request::OutputScale("DP-1".to_string(), Some(180)))
    );
    assert!(parse_request("output-scale").is_err());
}

#[test]
fn window_stream_commands_are_parsed() {
    assert!(matches!(
        parse_request("window-stream 42"),
        Ok(Request::WindowStream(_))
    ));
    assert!(matches!(
        parse_request("window-stream focused fps=120 ws=9001"),
        Ok(Request::WindowStream(_))
    ));
    assert!(parse_request("window-stream").is_err());
    assert_eq!(parse_request("window-streams"), Ok(Request::WindowStreams));
    assert!(parse_request("window-streams extra").is_err());
    assert_eq!(
        parse_request("window-stream-stop"),
        Ok(Request::WindowStreamStop(None))
    );
    assert_eq!(
        parse_request("window-stream-stop all"),
        Ok(Request::WindowStreamStop(None))
    );
    assert_eq!(
        parse_request("window-stream-stop 42"),
        Ok(Request::WindowStreamStop(Some(42)))
    );
    assert!(parse_request("window-stream-stop nope").is_err());
    for command in ["window-stream", "window-streams", "window-stream-stop"] {
        assert!(COMMANDS.contains(command));
    }
}

#[test]
fn open_on_takes_a_monitor_and_a_mark() {
    assert_eq!(
        parse_request("open-on TRANSIENT-0 SteamGameId=570"),
        Ok(Request::OpenOn(
            "TRANSIENT-0".into(),
            Some("SteamGameId=570".into())
        ))
    );
    assert_eq!(
        parse_request("open-on DP-1 off"),
        Ok(Request::OpenOn("DP-1".into(), None))
    );
    for line in [
        "open-on",
        "open-on DP-1",
        "open-on DP-1 game",
        "open-on DP-1 A=",
        "open-on DP-1 1A=2",
        "open-on DP-1 A=1 B=2",
    ] {
        assert!(parse_request(line).is_err(), "{line}");
    }
    assert!(COMMANDS.contains("open-on"));
}

#[test]
fn open_on_reads_the_environment_whole() {
    let mut marks = jff_wm::feature::open_on::OpenOn::default();
    marks.add("A", "GAME=1", None).unwrap();
    marks.add("B", "SteamGameId=570", None).unwrap();
    assert_eq!(marks.monitor(b"HOME=/\0SteamGameId=570\0"), Some("B"));
    assert_eq!(marks.monitor(b"SteamGameId=5700\0XGAME=1\0"), None);
    marks.add("B", "GAME=1", None).unwrap(); // moved
    assert_eq!(marks.monitor(b"GAME=1\0"), Some("B"));
    marks.forget("B");
    assert_eq!(marks.monitor(b"GAME=1\0SteamGameId=570\0"), None);
}
