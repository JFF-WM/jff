//! How often jff does its expensive steps, counted by hwga in a jff that runs in a headless
//! weston: work that comes back where nothing needs it is found here. Skipped without weston.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use jff_wm::primitives::json_read::{parse, Json};

struct Session {
    dir: PathBuf,
    socket: PathBuf,
    children: Vec<Child>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for child in self.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < until, "no {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `program` with nothing of the session the tests run in.
fn isolated(program: &str, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("JFF_SOCKET")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env("HOME", dir)
        .env("XDG_RUNTIME_DIR", dir)
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

impl Session {
    fn start() -> Option<Self> {
        use std::os::unix::fs::DirBuilderExt;

        let dir = std::env::temp_dir().join(format!("jff-counts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let weston = isolated("weston", &dir)
            .args(["--backend=headless", "--renderer=gl", "--idle-time=0"])
            .args(["--width=1280", "--height=720", "--socket=host"])
            .spawn();
        let mut session = Self {
            socket: PathBuf::new(),
            children: Vec::new(),
            dir,
        };
        session.children.push(weston.ok()?);
        wait_for("weston", || session.dir.join("host").exists().then_some(()));
        let jff = isolated(env!("CARGO_BIN_EXE_jff"), &session.dir)
            .env("WAYLAND_DISPLAY", "host")
            .env("JFF_BACKEND", "winit")
            .env("JFF_SUPERVISE", "0")
            .env("JFF_HWGA", "1")
            .spawn()
            .unwrap();
        session.children.push(jff);
        session.socket = wait_for("jff", || {
            let files = std::fs::read_dir(&session.dir).ok()?;
            files
                .filter_map(|file| Some(file.ok()?.path()))
                .find(|path| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    name.starts_with("jff.") && name.ends_with(".sock")
                })
        });
        Some(session)
    }

    fn msg(&self, args: &[&str]) -> Json {
        let out = isolated(env!("CARGO_BIN_EXE_jff"), &self.dir)
            .env("JFF_SOCKET", &self.socket)
            .arg("msg")
            .args(args)
            .stdout(Stdio::piped())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let reply = parse(text.trim()).unwrap_or_else(|| panic!("{args:?}: {text}"));
        assert_eq!(reply.get("ok"), Some(&Json::Bool(true)), "{args:?}: {text}");
        reply
    }

    /// How often each zone runs while `work` does its thing.
    fn count(&self, work: impl FnOnce(&Self)) -> impl Fn(&str) -> u64 {
        self.msg(&["hwga", "reset"]);
        work(self);
        std::thread::sleep(Duration::from_millis(300));
        let reply = self.msg(&["hwga"]);
        move |zone| {
            let zones = reply.get("zones").and_then(Json::as_array).unwrap();
            zones
                .iter()
                .find(|found| found.get("name").and_then(Json::as_str) == Some(zone))
                .and_then(|found| match found.get("calls") {
                    Some(Json::Num(calls)) => Some(*calls as u64),
                    _ => None,
                })
                .unwrap_or(0)
        }
    }

    fn overview(&self) {
        for _ in 0..2 {
            self.msg(&["toggle-overview"]);
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

#[test]
fn expensive_steps_run_only_when_something_needs_them() {
    let Some(jff) = Session::start() else {
        eprintln!("skipped: weston is not installed");
        return;
    };
    wait_for("answer", || {
        std::os::unix::net::UnixStream::connect(&jff.socket).ok()
    });
    // The overview of an empty desktop opens by itself, and everything is made the first time.
    std::thread::sleep(Duration::from_secs(1));
    let status = jff.msg(&["status"]);
    if status.get("overview") == Some(&Json::Bool(true)) {
        jff.msg(&["toggle-overview"]);
        std::thread::sleep(Duration::from_millis(500));
    }
    jff.overview();

    let calls = jff.count(|jff| {
        for x in 0..20 {
            jff.msg(&["move-cursor", &(100 + x * 10).to_string(), "200"]);
        }
    });
    assert!(calls("run_request") >= 20, "the cursor did not move");
    for zone in [
        "relayout_outputs",
        "configure_tiles",
        "reload_config",
        "read cursor file",
        "read icon file",
        "build shader",
        "tabs: paint",
    ] {
        assert_eq!(calls(zone), 0, "{zone} while only the mouse moves");
    }

    let calls = jff.count(Session::overview);
    assert!(calls("overview_plan") > 0, "the overview did not open");
    for zone in [
        "build shader",
        "read icon file",
        "overview: paint badge",
        "overview: paint title bar",
        "overview: paint search box",
        "relayout_outputs",
    ] {
        assert_eq!(calls(zone), 0, "{zone} when the overview opens again");
    }
}
