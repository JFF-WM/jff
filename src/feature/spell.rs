//! Where spell and grammar suggestions come from. A request (the text around the cursor and the
//! backend the config chose) goes to a worker thread, the answer comes back on a calloop channel
//! and ends in `JffState::spell_reply`. The compositor never waits for a dictionary, a child
//! process or a socket. The thread starts with the first request: with the suggest picker off,
//! or never used, nothing runs.
//!
//! Three backends: a plain word list (`primitives/spell_dict.rs`), a spell checker that speaks
//! the ispell pipe protocol (hunspell, aspell), and a LanguageTool server over plain HTTP.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use smithay::reexports::calloop::channel::{channel, Event, Sender as LoopSender};
use smithay::reexports::calloop::LoopHandle;
use smithay::wayland::text_input::TextInputSeat;

use crate::primitives::json_read::{self, Json};
use crate::primitives::spell_dict::Dict;
use crate::primitives::spell_text::{byte_of_utf16, match_case, word_before_cursor};
use crate::primitives::suggest_picker::{SpellBackend, Suggestion};
use crate::state::JffState;

/// A question for the worker.
pub struct Request {
    pub id: u64,
    pub text: String,
    /// Byte offset of the text cursor in `text`.
    pub cursor: usize,
    pub backend: SpellBackend,
    pub max: usize,
}

/// The worker's answer to the request with the same `id`.
pub struct Reply {
    pub id: u64,
    pub result: Result<Vec<Suggestion>, String>,
}

pub struct Spell {
    replies: Option<LoopSender<Reply>>,
    worker: Option<mpsc::Sender<Request>>,
}

impl Spell {
    /// Opens the channel the worker answers on. Without it (the loop refused the source) there
    /// are no suggestions.
    pub fn new(loop_handle: &LoopHandle<'static, JffState>) -> Self {
        let (sender, receiver) = channel::<Reply>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let Event::Msg(reply) = event {
                state.spell_reply(reply);
            }
        });
        let replies = match inserted {
            Ok(_) => Some(sender),
            Err(err) => {
                tracing::warn!("spell suggestions are off, no event source: {err}");
                None
            }
        };
        Self {
            replies,
            worker: None,
        }
    }

    /// Hand `request` to the worker, starting it the first time. False when that cannot be done.
    pub fn ask(&mut self, request: Request) -> bool {
        let Some(replies) = self.replies.clone() else {
            return false;
        };
        if self.worker.is_none() {
            let (sender, receiver) = mpsc::channel::<Request>();
            let spawned = std::thread::Builder::new()
                .name("jff-spell".into())
                .spawn(move || worker(receiver, replies));
            if spawned.is_err() {
                return false;
            }
            self.worker = Some(sender);
        }
        self.worker
            .as_ref()
            .is_some_and(|w| w.send(request).is_ok())
    }
}

impl JffState {
    /// `Super+/` (or the configured chord) asked for suggestions: read the text around the
    /// cursor and send it to the worker.
    pub(crate) fn spell_query(&mut self, id: u64) {
        let Some(cfg) = self.key_glue.engine.suggest_config().cloned() else {
            return;
        };
        // A live look never toasts: it would be one on every pause.
        let live = self.key_glue.engine.suggest_live();
        let Some((text, cursor, _anchor)) = self.seat.text_input().surrounding_text() else {
            self.key_glue.engine.suggest_cancel(id);
            if !live {
                self.show_error(
                    "No suggestions",
                    "this app does not share the text around its cursor",
                );
            }
            return;
        };
        let request = Request {
            id,
            text,
            cursor: cursor as usize,
            backend: cfg.backend,
            max: cfg.max_results,
        };
        if !self.spell.ask(request) {
            self.key_glue.engine.suggest_cancel(id);
            if !live {
                self.show_error("No suggestions", "the spell checker could not be started");
            }
        }
    }

    /// The worker answered: open the row, or say why there is none.
    fn spell_reply(&mut self, reply: Reply) {
        if !self.key_glue.engine.suggest_waiting(reply.id) {
            return;
        }
        let live = self.key_glue.engine.suggest_live();
        match reply.result {
            Ok(items) if !items.is_empty() => {
                let ctx = self.key_ctx(true);
                let outs = self.key_glue.engine.suggest_results(reply.id, items, &ctx);
                self.apply_key_outs(outs);
            }
            Ok(_) => {
                self.key_glue.engine.suggest_cancel(reply.id);
                if !live {
                    self.show_info("No suggestions", "nothing to fix before the cursor");
                }
            }
            Err(message) => {
                self.key_glue.engine.suggest_cancel(reply.id);
                if live {
                    tracing::debug!("live suggestions: {message}");
                } else {
                    self.show_error("No suggestions", &message);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Worker {
    /// The word list, with the path it came from.
    dict: Option<(PathBuf, Dict)>,
    /// The spell checker process, with the command it was started from.
    pipe: Option<(String, Pipe)>,
}

fn worker(requests: mpsc::Receiver<Request>, replies: LoopSender<Reply>) {
    let mut state = Worker::default();
    while let Ok(request) = requests.recv() {
        let result = state.answer(&request);
        if replies
            .send(Reply {
                id: request.id,
                result,
            })
            .is_err()
        {
            return;
        }
    }
}

impl Worker {
    fn answer(&mut self, request: &Request) -> Result<Vec<Suggestion>, String> {
        let cursor = request.cursor.min(request.text.len());
        let text = request
            .text
            .get(..cursor)
            .ok_or("the cursor is inside a letter")?;
        let max = request.max.max(1);
        match &request.backend {
            SpellBackend::Dictionary { path } => self.dictionary(text, path.as_deref(), max),
            SpellBackend::Command { command } => self.command(text, command, max),
            SpellBackend::LanguageTool { url, language } => language_tool(text, url, language, max),
        }
    }

    fn dictionary(
        &mut self,
        text: &str,
        path: Option<&str>,
        max: usize,
    ) -> Result<Vec<Suggestion>, String> {
        let word = word_before_cursor(text, text.len()).ok_or("no word before the cursor")?;
        let wanted = word_list_path(path)?;
        if self.dict.as_ref().map(|(p, _)| p) != Some(&wanted) {
            let bytes = std::fs::read(&wanted)
                .map_err(|err| format!("cannot read {}: {err}", wanted.display()))?;
            let dict = Dict::parse(&String::from_utf8_lossy(&bytes));
            if dict.is_empty() {
                return Err(format!("{} has no words", wanted.display()));
            }
            self.dict = Some((wanted, dict));
        }
        let dict = &self.dict.as_ref().ok_or("no word list")?.1;
        Ok(replacements(text, &word, dict.suggest(word.text, max)))
    }

    fn command(
        &mut self,
        text: &str,
        command: &str,
        max: usize,
    ) -> Result<Vec<Suggestion>, String> {
        let word = word_before_cursor(text, text.len()).ok_or("no word before the cursor")?;
        // One retry: the checker may have died since the last question.
        let mut last = String::new();
        for _ in 0..2 {
            if self.pipe.as_ref().map(|(c, _)| c.as_str()) != Some(command) {
                self.pipe = Some((command.to_string(), Pipe::start(command)?));
            }
            let Some((_, pipe)) = self.pipe.as_mut() else {
                break;
            };
            match pipe.check(word.text) {
                Ok(mut found) => {
                    found.truncate(max);
                    let found = found.iter().map(|w| match_case(word.text, w)).collect();
                    return Ok(replacements(text, &word, found));
                }
                Err(err) => {
                    last = err;
                    self.pipe = None;
                }
            }
        }
        Err(last)
    }
}

/// The word list to use: the configured one, else the first of the usual places that exists.
fn word_list_path(configured: Option<&str>) -> Result<PathBuf, String> {
    if let Some(path) = configured {
        return Ok(PathBuf::from(path));
    }
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        places.push(PathBuf::from(data).join("jff/dictionary.txt"));
    } else if let Some(home) = std::env::var_os("HOME") {
        places.push(PathBuf::from(home).join(".local/share/jff/dictionary.txt"));
    }
    places.extend(
        ["/usr/share/dict/words", "/usr/share/dict/american-english"]
            .iter()
            .map(PathBuf::from),
    );
    places.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        format!(
            "no word list: set `dictionary` or put one at {}",
            places[0].display()
        )
    })
}

/// Suggestions that put `replacements` where `word` is, carrying the text between the word and
/// the cursor (a space, a comma) over.
fn replacements(
    text: &str,
    word: &crate::primitives::spell_text::Word<'_>,
    replacements: Vec<String>,
) -> Vec<Suggestion> {
    let tail = &text[word.end..];
    replacements
        .into_iter()
        .map(|shown| Suggestion {
            delete_before: (text.len() - word.start) as u32,
            text: format!("{shown}{tail}"),
            shown,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// ispell pipe (hunspell -a, aspell -a)
// ---------------------------------------------------------------------------------------------

struct Pipe {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Pipe {
    fn start(command: &str) -> Result<Pipe, String> {
        let mut parts = command.split_whitespace();
        let program = parts.next().ok_or("`command` is empty")?;
        let mut child = Command::new(program)
            .args(parts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("cannot start {program}: {err}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(format!("cannot talk to {program}"));
        };
        let mut stdout = BufReader::new(stdout);
        // The banner line.
        let mut banner = String::new();
        if stdout.read_line(&mut banner).map_or(true, |n| n == 0) {
            let _ = child.kill();
            return Err(format!("{program} stopped at once"));
        }
        Ok(Pipe {
            child,
            stdin,
            stdout,
        })
    }

    /// The checker's replacements for `word`, empty when it is spelled right.
    fn check(&mut self, word: &str) -> Result<Vec<String>, String> {
        // `^` keeps a word that starts with a command character from being taken as one.
        writeln!(self.stdin, "^{word}")
            .and_then(|()| self.stdin.flush())
            .map_err(|err| format!("the spell checker is gone: {err}"))?;
        let mut found = Vec::new();
        loop {
            let mut line = String::new();
            let read = self
                .stdout
                .read_line(&mut line)
                .map_err(|err| format!("the spell checker is gone: {err}"))?;
            if read == 0 {
                return Err("the spell checker stopped".into());
            }
            let line = line.trim_end();
            if line.is_empty() {
                return Ok(found);
            }
            // `& word count offset: a, b, c` (misses) and `? word 0 offset: a, b` (guesses).
            if matches!(line.as_bytes()[0], b'&' | b'?') {
                if let Some((_, list)) = line.split_once(": ") {
                    found.extend(list.split(", ").map(str::to_string));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// LanguageTool
// ---------------------------------------------------------------------------------------------

/// The match of LanguageTool's `/v2/check` nearest the end of `text` on its last line, as
/// suggestions that replace from where the match starts up to the cursor.
fn language_tool(
    text: &str,
    url: &str,
    language: &str,
    max: usize,
) -> Result<Vec<Suggestion>, String> {
    // Only the current line is looked at, and only what is before the cursor.
    let line_start = text.rfind('\n').map_or(0, |at| at + 1);
    let head = &text[line_start..];
    if head.trim().is_empty() {
        return Err("nothing before the cursor".into());
    }
    let reply = post_check(url, language, head)?;
    let json = json_read::parse(&reply).ok_or("LanguageTool sent something that is not JSON")?;
    let matches = json
        .get("matches")
        .and_then(Json::as_array)
        .ok_or("LanguageTool sent no `matches`")?;
    let best = matches
        .iter()
        .filter_map(|m| {
            let offset = m.get("offset")?.as_usize()?;
            let length = m.get("length")?.as_usize()?;
            Some((offset + length, offset, m))
        })
        .max_by_key(|(end, _, _)| *end);
    let Some((end, offset, found)) = best else {
        return Ok(Vec::new());
    };
    let (Some(start), Some(end)) = (byte_of_utf16(head, offset), byte_of_utf16(head, end)) else {
        return Err("LanguageTool counted the text differently".into());
    };
    let carried = &head[end..];
    let replacements = found
        .get("replacements")
        .and_then(Json::as_array)
        .unwrap_or_default();
    Ok(replacements
        .iter()
        .filter_map(|r| r.get("value")?.as_str())
        .take(max)
        .map(|value| Suggestion {
            shown: if value.is_empty() {
                "(remove)".to_string()
            } else {
                value.to_string()
            },
            delete_before: (head.len() - start) as u32,
            text: format!("{value}{carried}"),
        })
        .collect())
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `POST {url}/v2/check`, the body of the reply. Plain HTTP only: the server is on this machine.
fn post_check(url: &str, language: &str, text: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("`url` must start with http:// (the server is meant to run on this machine)")?;
    let (host, base) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    let host = if host.contains(':') {
        host.to_string()
    } else {
        format!("{host}:80")
    };
    let path = format!("/{}/v2/check", base.trim_matches('/')).replace("//", "/");
    let address = host
        .to_socket_addrs()
        .map_err(|err| format!("cannot resolve {host}: {err}"))?
        .next()
        .ok_or_else(|| format!("cannot resolve {host}"))?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(800))
        .map_err(|err| format!("LanguageTool is not answering at {host}: {err}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let body = format!(
        "language={}&text={}",
        url_encode(language),
        url_encode(text)
    );
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("cannot reach LanguageTool: {err}"))?;
    let mut raw = Vec::new();
    stream
        .take(4 << 20)
        .read_to_end(&mut raw)
        .map_err(|err| format!("LanguageTool did not answer: {err}"))?;
    parse_response(&raw)
}

/// The body of an HTTP/1.1 response, 200 only, chunked or not.
fn parse_response(raw: &[u8]) -> Result<String, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("LanguageTool sent a broken reply")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let body = &raw[split + 4..];
    let status = head.lines().next().unwrap_or_default();
    if !status.contains(" 200") {
        return Err(format!("LanguageTool said: {}", status.trim()));
    }
    let bytes = if head.contains("transfer-encoding: chunked") {
        dechunk(body).ok_or("LanguageTool sent a broken reply")?
    } else {
        body.to_vec()
    };
    String::from_utf8(bytes).map_err(|_| "LanguageTool sent text that is not UTF-8".to_string())
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = body.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&body[..eol])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        body = &body[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        body = body.get(size + 2..)?;
    }
}
