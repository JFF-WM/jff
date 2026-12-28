//! `jff msg`: the other end of the socket.

use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;

use anyhow::{bail, Context};

use super::groups::{help, help_on, old_spelling, GROUPS};
use super::parse::{nested_on_seat, split_run_on_seat};
use super::run::on_seat_command;
use super::server::socket_dir;
use crate::primitives::hwga;
use crate::primitives::json::pretty;

// ---- the command line client (`jff msg ...`) --------------------------------------------------

/// The socket of a running jff: `$JFF_SOCKET`, else the first live `jff.*.sock` in the runtime
/// directory.
fn find_socket() -> anyhow::Result<UnixStream> {
    if let Some(path) = std::env::var_os("JFF_SOCKET") {
        return UnixStream::connect(&path)
            .with_context(|| format!("cannot connect to {}", Path::new(&path).display()));
    }
    let dir = socket_dir(false)?;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("jff.") && name.ends_with(".sock") {
            if let Ok(stream) = UnixStream::connect(entry.path()) {
                return Ok(stream);
            }
        }
    }
    bail!("no running jff found (JFF_SOCKET is not set)")
}

/// The leading `--pretty` / `-p` and `--compact` / `-c` flags of `jff msg`, and the rest. The
/// flag is `Some(true)` for pretty, `Some(false)` for compact, `None` when none was given (a
/// terminal gets pretty, anything else compact). Only leading words count: after the command
/// they are its arguments (`spawn-sh ls -c`). The last flag wins.
pub fn split_style(args: &[String]) -> (Option<bool>, &[String]) {
    let mut style = None;
    let mut rest = args;
    while let Some((first, tail)) = rest.split_first() {
        match first.as_str() {
            "--pretty" | "-p" => style = Some(true),
            "--compact" | "-c" => style = Some(false),
            _ => break,
        }
        rest = tail;
    }
    (style, rest)
}

/// What `jff msg` prints for the reply or event `text`: as it is, or each line of JSON in it
/// indented. Text that is not a JSON object stays as it was.
pub(super) fn render(text: &str, pretty_print: bool) -> String {
    if !pretty_print {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() * 2);
    for line in text.lines() {
        if line.starts_with('{') {
            out.push_str(&pretty(line));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// `jff msg <command...>`: send the command, print the reply. Returns the exit code.
pub fn client(args: &[String]) -> anyhow::Result<i32> {
    let (style, args) = split_style(args);
    let first = args.first().map(String::as_str);
    if matches!(first, Some("help" | "--help" | "-h")) {
        let Some(topic) = args.get(1) else {
            print!("{}", help());
            return Ok(0);
        };
        let Some(text) = help_on(topic) else {
            eprintln!("there is no help on {topic:?}, see `jff msg help`");
            return Ok(2);
        };
        print!("{text}");
        return Ok(0);
    }
    let Some(first) = first else {
        eprint!("{}", help());
        return Ok(2);
    };
    if args.len() == 1 && GROUPS.iter().any(|group| group.name == first) {
        eprint!("{}", help_on(first).unwrap_or_default());
        return Ok(2);
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let plain: Vec<String>;
    let args = match old_spelling(&words) {
        Ok(None) => args,
        Ok(Some((old, taken))) => {
            let old = old.split(' ').map(str::to_owned);
            plain = old.chain(args[taken..].iter().cloned()).collect();
            &plain[..]
        }
        Err(err) => {
            eprintln!("{err}");
            return Ok(2);
        }
    };
    let pretty_print = style.unwrap_or_else(|| io::stdout().is_terminal());
    if args[0] == "watch" {
        return watch_client(args, pretty_print);
    }
    if matches!(args[0].as_str(), "window-stream" | "output-stream") {
        return window_stream_client(args, pretty_print);
    }
    if args[0] == "nested-x" {
        return nested_x_client(args);
    }
    if args[0] == "run-on-seat" {
        return run_on_seat_client(&args[1..]);
    }
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.shutdown(Shutdown::Write)?;

    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    // `--pretty` asks for JSON.
    let table = match args {
        _ if style.is_some() || !pretty_print => None,
        [hwga] if hwga == "hwga" => hwga::table(&reply),
        [hwga, last] if hwga == "hwga" && last == "last" => {
            crate::primitives::hwga_frames::last_table(&reply)
        }
        _ => None,
    };
    print!("{}", table.unwrap_or_else(|| render(&reply, pretty_print)));
    Ok(if reply.starts_with("{\"ok\":true") {
        0
    } else {
        1
    })
}

/// The text of `key` in the reply to `request`, `Err` with the reply of a jff that refuses it.
fn ask_for(request: &str, key: &str) -> anyhow::Result<Result<Option<String>, String>> {
    let mut stream = find_socket()?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    if !reply.starts_with("{\"ok\":true") {
        return Ok(Err(reply));
    }
    let found = reply
        .split_once(&format!("\"{key}\":\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(text, _)| text.to_owned());
    Ok(Ok(found))
}

/// `jff msg run-on-seat`: jff readies the seat, and the program runs here, in place of this
/// process, with its arguments and environment (a Steam launch option).
fn run_on_seat_client(args: &[String]) -> anyhow::Result<i32> {
    use std::os::unix::process::CommandExt;
    let (name, program) = match split_run_on_seat(args) {
        Ok(found) => found,
        Err(err) => {
            eprintln!("{err}");
            return Ok(2);
        }
    };
    let run = |words: &[String]| {
        let err = std::process::Command::new(&words[0])
            .args(&words[1..])
            .exec();
        eprintln!("could not start {}: {err}", words[0]);
        Ok(127)
    };
    let name = if name == "auto" {
        // A game must start whatever is wrong here.
        match ask_for(&format!("seat auto {}", std::process::id()), "seat") {
            Ok(Ok(Some(name))) => name,
            _ => return run(program),
        }
    } else {
        name.to_owned()
    };
    if program[0] == "nested-x" {
        return nested_x_client(&nested_on_seat(&name, program));
    }
    match ask_for(&format!("seat {name} x11"), "display")? {
        Ok(display) => run(&on_seat_command(
            &name,
            display.as_deref(),
            program.to_vec(),
        )),
        Err(reply) => {
            print!("{}", render(&reply, io::stdout().is_terminal()));
            Ok(1)
        }
    }
}

/// `jff msg nested-x WxH [...] -- PROG [ARG...]`: jff starts the Xwayland, and the game runs
/// here, in this process's environment, which is what a Steam launch option needs. Returns the
/// game's exit code.
fn nested_x_client(args: &[String]) -> anyhow::Result<i32> {
    let Some(split) = args.iter().position(|a| a == "--") else {
        eprintln!("usage: nested-x WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [seat=NAME] -- PROG [ARG...]");
        return Ok(2);
    };
    let program = &args[split + 1..];
    if program.is_empty() {
        eprintln!("nested-x needs a program after `--`");
        return Ok(2);
    }
    // The program stays here, with its arguments as they are, so spaces in them survive.
    let mut request: Vec<&str> = args[..split].iter().map(String::as_str).collect();
    request.extend(["client", "--"]);
    let mut stream = find_socket()?;
    stream.write_all(request.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let display = reply
        .split_once("\"display\":\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(display, _)| display.to_owned());
    let pid = reply
        .split_once("\"pid\":")
        .map(|(_, rest)| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|digits| digits.parse::<u32>().ok());
    match (reply.starts_with("{\"ok\":true"), display, pid) {
        (true, Some(display), Some(pid)) => Ok(crate::feature::nested_x::run_as_client(
            &display, pid, program,
        )),
        _ => {
            print!("{}", render(&reply, io::stdout().is_terminal()));
            Ok(1)
        }
    }
}

/// `jff msg watch [group...]`: print every line jff sends as it arrives. Returns the exit code:
/// 0 when the connection closed or stdout did (`| head -1`), 1 for an error reply.
fn watch_client(args: &[String], pretty_print: bool) -> anyhow::Result<i32> {
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    // Unlike other commands, the sending side stays open: jff takes EOF as the end of the watch.

    let mut events = BufReader::new(stream);
    let mut stdout = io::stdout().lock();
    let mut line = Vec::new();
    let mut first = true;
    loop {
        line.clear();
        match events.read_until(b'\n', &mut line) {
            Ok(0) => {
                if first {
                    eprintln!("jff closed the connection without an answer");
                    return Ok(1);
                }
                return Ok(0);
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
        // `write_all` and `flush` instead of `print!`: a closed stdout is an error to handle,
        // not a panic.
        let written = if pretty_print {
            // An empty line after each event, since an event is now many lines.
            let text = render(&String::from_utf8_lossy(&line), true);
            stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
        } else {
            stdout.write_all(&line)
        };
        let written = written.and_then(|()| stdout.flush());
        match written {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(0),
            Err(err) => return Err(err.into()),
        }
        if first && line.starts_with(b"{\"ok\":false") {
            return Ok(1);
        }
        first = false;
    }
}

/// `jff msg window-stream ...`: prints the initial JSON status (to stdout for `ws=`, or stderr
/// before piping binary H.264 frames to stdout for IPC mode).
fn window_stream_client(args: &[String], pretty_print: bool) -> anyhow::Result<i32> {
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;

    let mut reader = BufReader::new(stream);
    let mut first_line = Vec::new();
    match reader.read_until(b'\n', &mut first_line) {
        Ok(0) => {
            eprintln!("jff closed the connection without an answer");
            return Ok(1);
        }
        Ok(_) => {}
        Err(err) => return Err(err.into()),
    }
    let header_text = String::from_utf8_lossy(&first_line);
    if first_line.starts_with(b"{\"ok\":false") {
        // not into the player the video is piped to
        eprint!("{}", render(&header_text, pretty_print));
        return Ok(1);
    }

    if header_text.contains("\"stream\":\"websocket\"") {
        print!("{}", render(&header_text, pretty_print));
        let _ = io::stdout().flush();
        let mut rest = [0u8; 256];
        loop {
            match reader.read(&mut rest) {
                Ok(0) => return Ok(0),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Ok(0),
            }
        }
    }

    eprint!("{header_text}");
    if io::stdout().is_terminal() {
        eprintln!(
            "refusing to write binary H.264 stream to a terminal; pipe stdout or use ws=PORT"
        );
        return Ok(1);
    }

    let mut stdout = io::stdout().lock();
    let buffered = reader.buffer();
    if !buffered.is_empty() {
        if let Err(err) = stdout.write_all(buffered) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                return Ok(0);
            }
            return Err(err.into());
        }
        let n = buffered.len();
        reader.consume(n);
    }
    let mut inner = reader.into_inner();
    let mut buf = [0u8; 65536];
    loop {
        match inner.read(&mut buf) {
            Ok(0) => return Ok(0),
            Ok(n) => {
                if let Err(err) = stdout.write_all(&buf[..n]).and_then(|()| stdout.flush()) {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        return Ok(0);
                    }
                    return Err(err.into());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
}
