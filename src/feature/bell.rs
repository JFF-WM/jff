//! The system bell: a sound, and a toast for who asks for one (`bell { … }`).

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::state::JffState;

/// Kenney's `glass_001`, CC0 (`data/sounds/LICENSE`).
const SOUND: &[u8] = include_bytes!("../../data/sounds/bell.wav");

/// The first one installed that can play the file wins.
const PLAYERS: [&str; 3] = ["pw-play", "paplay", "aplay"];

/// Bells that come while one is sounding are not stacked on it.
static PLAYING: AtomicBool = AtomicBool::new(false);

impl JffState {
    pub fn ring_bell(&mut self, surface: Option<WlSurface>) {
        let (silent, visual, sound) = {
            let bell = self.config.bell();
            (bell.silent, bell.visual, bell.sound.clone())
        };
        if !silent {
            play(sound);
        }
        if visual {
            self.show_bell(surface);
        }
    }
}

/// Plays `sound`, or the built-in one, without holding up the compositor.
fn play(sound: Option<String>) {
    if PLAYING.swap(true, Ordering::AcqRel) {
        return;
    }
    let thread = std::thread::Builder::new()
        .name("jff-bell".into())
        .spawn(move || {
            if let Some(path) = sound.map(|s| expand(&s)).or_else(built_in) {
                run_player(&path);
            }
            PLAYING.store(false, Ordering::Release);
        });
    if let Err(err) = thread {
        tracing::warn!("bell: cannot start a thread: {err}");
        PLAYING.store(false, Ordering::Release);
    }
}

fn run_player(path: &PathBuf) {
    for player in PLAYERS {
        let status = Command::new(player)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if status.is_ok_and(|s| s.success()) {
            return;
        }
    }
    tracing::warn!(
        "bell: could not play {} with {}",
        path.display(),
        PLAYERS.join(", ")
    );
}

/// `~/` is the home folder.
fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// The players take a file, so the built-in sound is written to the runtime folder once.
fn built_in() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("jff-wm");
    let path = dir.join("bell.wav");
    if std::fs::read(&path).is_ok_and(|found| found == SOUND) {
        return Some(path);
    }
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, SOUND))
        .map_err(|err| tracing::warn!("bell: cannot write {}: {err}", path.display()))
        .ok()?;
    Some(path)
}
