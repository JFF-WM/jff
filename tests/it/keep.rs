//! `jff-keep` between a bare app and two bare compositors, one after the other.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;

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
        let registry = self.expect(DISPLAY, 1)[0];
        let listed = self.expect(DISPLAY, 0)[0];
        let mut global = vec![name];
        global.extend(string("wl_compositor"));
        global.push(6);
        self.send(registry, 0, &global);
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
