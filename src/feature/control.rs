//! Lets a program use the computer in place of the user (`jff msg control`), after the user said
//! so in a popup jff draws itself.
//!
//! Only the mouse and the keyboard of the PC answer the popup. What comes over IPC, from virtual
//! pointers and keyboards, or from a device a program made up (uinput) cannot allow anything.
//! The permission ends after its time, with Ctrl+Alt+Esc, with a click on the pill at the top of
//! the screen, and when the session is locked.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::input::{
    ButtonState, Device, Event, InputBackend, InputEvent, KeyState, KeyboardKeyEvent,
    PointerButtonEvent,
};
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::RegistrationToken;
use smithay::utils::{Logical, Physical, Point, Transform};

use crate::feature::key_popup::{new_canvas, to_picture, SHADOW};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, text_width, toplevel_names, Fonts, Picture,
    Pixel,
};
use crate::feature::outputs::output_rect;
use crate::ipc::{parse_request, Request};
use crate::primitives::i18n::tr;
use crate::primitives::json::json_str;
use crate::primitives::layout::{contains, Rect};
use crate::primitives::theme::{self, mix};
use crate::render::elements::JffElement;
use crate::state::JffState;
use crate::{trf, trn};

/// How long the popup waits for an answer.
pub const ASK_TIME: Duration = Duration::from_secs(60);
/// A click or a key this soon was meant for something else.
pub const TOO_SOON: Duration = Duration::from_millis(700);
/// After a no the same question is not asked again at once.
pub const REST: Duration = Duration::from_secs(10);
pub const DEFAULT_MINUTES: u32 = 15;
pub const MAX_MINUTES: u32 = 60;
const MAX_NAME: usize = 40;

const POPUP: (i32, i32) = (460, 206);
const BUTTON: (i32, i32) = (202, 40);
const PILL_H: i32 = 34;
const PILL_TOP: i32 = 6;

const ESC: u32 = 1;
const TAB: u32 = 15;
const ENTER: u32 = 28;
const KP_ENTER: u32 = 96;
const LEFT: u32 = 105;
const RIGHT: u32 = 106;

/// `control ask|status|stop|do|open`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlCmd {
    /// Who asks, and for how many minutes.
    Ask(String, u32),
    Status,
    Stop,
    /// A request, carried out only with the permission.
    Do(Box<Request>),
    /// Start an installed app by its name.
    Open(String),
}

/// Read what comes after `control-WHAT`.
pub fn parse(what: &str, rest: &str) -> Result<ControlCmd, String> {
    match what {
        "ask" => {
            let (name, minutes) = match rest.rsplit_once(' ') {
                Some((name, last)) if last.bytes().all(|b| b.is_ascii_digit()) => {
                    (name.trim(), last.parse().unwrap_or(0))
                }
                _ => (rest, DEFAULT_MINUTES),
            };
            let name: String = name
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME)
                .collect();
            if name.is_empty() {
                return Err("control ask needs the name of who asks".to_string());
            }
            if !(1..=MAX_MINUTES).contains(&minutes) {
                return Err(format!("control ask takes 1 to {MAX_MINUTES} minutes"));
            }
            Ok(ControlCmd::Ask(name, minutes))
        }
        "status" => Ok(ControlCmd::Status),
        "stop" => Ok(ControlCmd::Stop),
        "open" if rest.is_empty() => Err("control open needs the name of an app".to_string()),
        "open" => Ok(ControlCmd::Open(rest.to_string())),
        _ => {
            let request = parse_request(rest)?;
            if !may_do(&request) {
                return Err(format!("control do does not take {rest:?}"));
            }
            Ok(ControlCmd::Do(Box::new(request)))
        }
    }
}

/// What the permission covers: the mouse, the keyboard, windows and workspaces. Not running
/// commands, changing monitors or ending the session.
fn may_do(request: &Request) -> bool {
    request.leaves_screen_alone()
        && !matches!(request, Request::ClipboardHistory | Request::Control(_))
        || uses_input(request)
        || matches!(
            request,
            Request::CursorPosition
                | Request::Close(_)
                | Request::Maximize(..)
                | Request::Minimize(..)
                | Request::Fullscreen(..)
                | Request::Focus(_)
                | Request::Workspace(_)
                | Request::MoveToWorkspace(..)
                | Request::FocusMonitor(_)
                | Request::MoveToMonitor(..)
                | Request::ToggleOverview
                | Request::ShowDesktop
                | Request::Stats
        )
}

fn uses_input(request: &Request) -> bool {
    clicks(request)
        || types(request)
        || matches!(
            request,
            Request::MoveCursor(..)
                | Request::MoveCursorRel(..)
                | Request::ClickRelease(_)
                | Request::Scroll(..)
                | Request::ReleaseKey(_)
        )
}

fn clicks(request: &Request) -> bool {
    matches!(request, Request::Click(_) | Request::ClickHold(..))
}

fn types(request: &Request) -> bool {
    matches!(
        request,
        Request::TypeKey(_) | Request::TypeKeyOnly(..) | Request::HoldKey(..)
    )
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Off,
    Asking {
        minutes: u32,
        since: Instant,
        /// Whether Allow is the marked button, and whether the keyboard marked it.
        allow: Option<bool>,
        keys: bool,
        /// Where the mouse left the pointer. A program can put it on the button too.
        aimed: Option<Point<f64, Logical>>,
    },
    On {
        until: Instant,
    },
}

/// The permission, and the popup that asks for it.
#[derive(Default)]
pub struct Control {
    phase: Phase,
    name: String,
    /// How the last one ended, for `control status`.
    ended: Option<&'static str>,
    refused: Option<Instant>,
    /// The process that asked and those it runs in: an AI does not press its own buttons.
    own: Vec<u32>,
    keys_kept: HashSet<u32>,
    buttons_kept: HashSet<u32>,
    timer: Option<RegistrationToken>,
    painted: Option<(MemoryRenderBuffer, i32)>,
}

impl Control {
    /// Whether there is something to draw.
    pub fn shown(&self) -> bool {
        !matches!(self.phase, Phase::Off)
    }

    pub fn is_on(&self) -> bool {
        matches!(self.phase, Phase::On { .. })
    }

    pub fn is_asking(&self) -> bool {
        matches!(self.phase, Phase::Asking { .. })
    }

    /// Show the popup. While it is open, or with the permission given already, nothing changes.
    pub fn ask(&mut self, name: &str, minutes: u32, now: Instant) -> Result<(), String> {
        if self.shown() {
            return if self.name == name {
                Ok(())
            } else {
                Err(format!("{} asked first", self.name))
            };
        }
        if self.refused.is_some_and(|at| now < at + REST) {
            return Err("the user just said no".to_string());
        }
        self.name = name.to_string();
        self.ended = None;
        self.set(Phase::Asking {
            minutes,
            since: now,
            allow: None,
            keys: false,
            aimed: None,
        });
        Ok(())
    }

    fn set(&mut self, phase: Phase) {
        self.phase = phase;
        self.painted = None;
    }

    /// The user's answer. Too soon after the popup came it is none.
    pub fn answer(&mut self, allow: bool, now: Instant) -> bool {
        let Phase::Asking { minutes, since, .. } = self.phase else {
            return false;
        };
        if now < since + TOO_SOON {
            return false;
        }
        if allow {
            let until = now + Duration::from_secs(u64::from(minutes) * 60);
            self.set(Phase::On { until });
        } else {
            self.refused = Some(now);
            self.end("refused");
        }
        true
    }

    pub fn end(&mut self, why: &'static str) {
        if self.shown() {
            self.ended = Some(why);
            self.set(Phase::Off);
        }
    }

    /// Ends what ran out of time, and says whether it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        match self.phase {
            Phase::Asking { since, .. } if now >= since + ASK_TIME => self.end("no answer"),
            Phase::On { until } if now >= until => self.end("time is up"),
            _ => return false,
        }
        true
    }

    /// Minutes left, rounded up.
    fn minutes_left(&self, now: Instant) -> u32 {
        match self.phase {
            Phase::On { until } => (until.saturating_duration_since(now).as_secs_f32() / 60.0)
                .ceil()
                .max(1.0) as u32,
            _ => 0,
        }
    }

    /// When the picture or the permission changes next.
    fn due(&self, now: Instant) -> Option<Instant> {
        match self.phase {
            Phase::Off => None,
            Phase::Asking { since, .. } => Some(since + ASK_TIME),
            Phase::On { until } => {
                Some(until - Duration::from_secs(u64::from(self.minutes_left(now) - 1) * 60))
            }
        }
    }

    pub fn json(&self, now: Instant) -> String {
        let state = match self.phase {
            Phase::Off => "off",
            Phase::Asking { .. } => "asking",
            Phase::On { .. } => "on",
        };
        let seconds = match self.phase {
            Phase::On { until } => until.saturating_duration_since(now).as_secs(),
            _ => 0,
        };
        format!(
            "{{\"ok\":true,\"state\":\"{state}\",\"seconds\":{seconds},\"ended\":{}}}\n",
            self.ended.map_or("null".to_string(), json_str)
        )
    }

    /// Mark a button. Returns whether that changed anything.
    fn mark(&mut self, wanted: Option<bool>, by_key: bool) -> bool {
        let Phase::Asking { allow, keys, .. } = &mut self.phase else {
            return false;
        };
        *keys = by_key;
        let changed = *allow != wanted;
        *allow = wanted;
        if changed {
            self.painted = None;
        }
        changed
    }

    /// The mouse moved the pointer to `at`. Returns whether another button is marked now.
    pub fn aim(&mut self, at: Point<f64, Logical>, monitor: Rect) -> bool {
        if let Phase::Asking { aimed, .. } = &mut self.phase {
            *aimed = Some(at);
        }
        let (no, yes) = buttons(monitor);
        let over = |rect| contains(rect, (at.x, at.y));
        let wanted = if over(yes) {
            Some(true)
        } else if over(no) {
            Some(false)
        } else {
            None
        };
        // Beside the buttons it leaves alone what the keyboard marked.
        let keyed = matches!(self.phase, Phase::Asking { keys: true, .. });
        if wanted.is_none() && keyed {
            return false;
        }
        self.mark(wanted, false)
    }

    /// A press at `at`: the answer it gives. `real` is false for a device a program made up.
    pub fn press(&mut self, at: Point<f64, Logical>, monitor: Rect, real: bool) -> Option<bool> {
        let Phase::Asking { aimed, .. } = self.phase else {
            return None;
        };
        let (no, yes) = buttons(monitor);
        if contains(no, (at.x, at.y)) {
            return Some(false);
        }
        (contains(yes, (at.x, at.y)) && real && aimed == Some(at)).then_some(true)
    }

    /// A key while the popup is open: the answer it gives.
    pub fn key(&mut self, code: u32, real: bool) -> Option<bool> {
        let Phase::Asking { allow, keys, .. } = self.phase else {
            return None;
        };
        match code {
            ESC => Some(false),
            LEFT => {
                self.mark(Some(false), true);
                None
            }
            RIGHT => {
                self.mark(Some(true), true);
                None
            }
            TAB => {
                self.mark(Some(keys && allow == Some(false)), true);
                None
            }
            ENTER | KP_ENTER if keys => allow.filter(|yes| !yes || real),
            _ => None,
        }
    }

    /// Draws the popup on the monitor with the pointer, or the pill on every one.
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        pointer: Point<f64, Logical>,
        fonts: Option<&Fonts>,
        out: &mut Vec<JffElement>,
    ) {
        let monitor = output_rect(output);
        let Some(fonts) = fonts else { return };
        let asking = self.is_asking();
        if !self.shown() || (asking && !contains(monitor, (pointer.x, pointer.y))) {
            return;
        }
        if self.painted.is_none() {
            let (picture, width) = match self.phase {
                Phase::Asking { minutes, allow, .. } => {
                    (paint_popup(fonts, &self.name, minutes, allow), POPUP.0)
                }
                _ => paint_pill(fonts, &self.name, self.minutes_left(Instant::now())),
            };
            let buffer = MemoryRenderBuffer::from_slice(
                &picture.rgba,
                Fourcc::Abgr8888,
                (picture.width, picture.height),
                1,
                Transform::Normal,
                None,
            );
            self.painted = Some((buffer, width));
        }
        let Some((buffer, width)) = &self.painted else {
            return;
        };
        let (x, y, ..) = if asking {
            popup_rect(monitor)
        } else {
            pill_rect(*width, monitor)
        };
        let scale = output.current_scale().fractional_scale();
        let loc: Point<f64, Physical> = Point::<f64, Logical>::from((
            f64::from(x - SHADOW - monitor.0),
            f64::from(y - SHADOW - monitor.1),
        ))
        .to_physical(scale);
        match MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            loc,
            buffer,
            Some(1.0),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::Memory(element)),
            Err(err) => tracing::warn!("error drawing the control popup: {err:?}"),
        }
    }
}

pub fn popup_rect((mx, my, mw, mh): Rect) -> Rect {
    let (w, h) = POPUP;
    (mx + (mw - w) / 2, my + (mh - h) / 2, w, h)
}

/// The buttons of the popup on `monitor`: no and yes.
pub fn buttons(monitor: Rect) -> (Rect, Rect) {
    let (x, y, w, h) = popup_rect(monitor);
    let top = y + h - 20 - BUTTON.1;
    (
        (x + 20, top, BUTTON.0, BUTTON.1),
        (x + w - 20 - BUTTON.0, top, BUTTON.0, BUTTON.1),
    )
}

fn pill_rect(width: i32, (mx, my, mw, _): Rect) -> Rect {
    (mx + (mw - width) / 2, my + PILL_TOP, width, PILL_H)
}

fn wrap(fonts: &Fonts, text: &str, px: f32, width: f32) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let last = lines.last_mut().expect("never empty");
        let longer = format!("{last} {word}");
        if last.is_empty() {
            *last = word.to_string();
        } else if text_width(&fonts.regular, &longer, px) <= width {
            *last = longer;
        } else {
            lines.push(word.to_string());
        }
    }
    lines
}

fn fill(canvas: &mut [Pixel], cw: i32, (x, y, w, h): Rect, radius: f32, color: [f32; 3]) {
    let (cx, cy) = (x as f32 + w as f32 / 2.0, y as f32 + h as f32 / 2.0);
    for py in y..y + h {
        for px in x..x + w {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let d = sd_round_box(fx, fy, cx, cy, w as f32 / 2.0, h as f32 / 2.0, radius);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            over(&mut canvas[(py * cw + px) as usize], color, cover);
        }
    }
}

fn paint_popup(fonts: &Fonts, name: &str, minutes: u32, allow: Option<bool>) -> Picture {
    let theme = theme::colors();
    let (mut canvas, cw, ch) = new_canvas(POPUP.0, POPUP.1);
    let left = (SHADOW + 20) as f32;
    let room = (POPUP.0 - 40) as f32;

    let title = trf!("Let {name} control the computer?", name = name);
    let title = elide(&title, room, |t| text_width(&fonts.medium, t, 18.0));
    let base = SHADOW as f32 + 32.0 + half_line(&fonts.medium, 18.0);
    draw_text(
        &mut canvas,
        cw,
        ch,
        &fonts.medium,
        &title,
        18.0,
        left,
        base,
        theme.text,
    );
    let body = trf!(
        "It can see the screen, click, type and open apps, in every window. {keys} stops it at any time.",
        keys = "Ctrl+Alt+Esc"
    );
    for (i, line) in wrap(fonts, &body, 14.0, room).iter().take(4).enumerate() {
        let base = SHADOW as f32 + 66.0 + i as f32 * 20.0 + half_line(&fonts.regular, 14.0);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            line,
            14.0,
            left,
            base,
            theme.text_dim,
        );
    }

    let (no, yes) = buttons((0, 0, POPUP.0, POPUP.1));
    let yes_text = trn!(
        "Allow for {count} minute",
        "Allow for {count} minutes",
        minutes as usize
    );
    for (rect, text, marked) in [
        (no, tr("Don't allow").to_string(), allow == Some(false)),
        (yes, yes_text, allow == Some(true)),
    ] {
        let (back, front) = if marked {
            (theme.accent, theme.on_accent)
        } else {
            (mix(theme.surface, theme.text, 0.1), theme.text)
        };
        let rect = (rect.0 + SHADOW, rect.1 + SHADOW, rect.2, rect.3);
        fill(&mut canvas, cw, rect, 8.0, back);
        let text = elide(&text, rect.2 as f32 - 16.0, |t| {
            text_width(&fonts.medium, t, 14.0)
        });
        let width = text_width(&fonts.medium, &text, 14.0);
        let base = rect.1 as f32 + rect.3 as f32 / 2.0 + half_line(&fonts.medium, 14.0);
        let x = rect.0 as f32 + (rect.2 as f32 - width) / 2.0;
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.medium,
            &text,
            14.0,
            x,
            base,
            front,
        );
    }
    to_picture(&canvas, cw, ch)
}

fn paint_pill(fonts: &Fonts, name: &str, minutes: u32) -> (Picture, i32) {
    let theme = theme::colors();
    let head = trf!("{name} controls the computer", name = name);
    let tail = trn!(
        "{count} minute left, click here to stop",
        "{count} minutes left, click here to stop",
        minutes as usize
    );
    let head_w = text_width(&fonts.medium, &head, 13.0);
    let tail_w = text_width(&fonts.regular, &tail, 13.0);
    let width = (34.0 + head_w + 12.0 + tail_w + 16.0).ceil() as i32;
    let (mut canvas, cw, ch) = new_canvas(width, PILL_H);
    let dot = (SHADOW + 14, SHADOW + (PILL_H - 10) / 2, 10, 10);
    fill(&mut canvas, cw, dot, 5.0, theme.error);
    let middle = (SHADOW + PILL_H / 2) as f32;
    let left = (SHADOW + 34) as f32;
    draw_text(
        &mut canvas,
        cw,
        ch,
        &fonts.medium,
        &head,
        13.0,
        left,
        middle + half_line(&fonts.medium, 13.0),
        theme.text,
    );
    draw_text(
        &mut canvas,
        cw,
        ch,
        &fonts.regular,
        &tail,
        13.0,
        left + head_w + 12.0,
        middle + half_line(&fonts.regular, 13.0),
        theme.text_dim,
    );
    (to_picture(&canvas, cw, ch), width)
}

/// `pid` and the processes it runs in, up to the one that has no parent.
fn ancestors(pid: u32) -> Vec<u32> {
    let mut found = vec![pid];
    while found.len() < 64 {
        let last = found[found.len() - 1];
        let stat = std::fs::read_to_string(format!("/proc/{last}/stat")).unwrap_or_default();
        // The name before it may hold spaces and brackets.
        let parent = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok());
        match parent {
            Some(parent) if parent > 1 && !found.contains(&parent) => found.push(parent),
            _ => break,
        }
    }
    found
}

/// Whether `device` was made by a program (uinput). Some people have their real keyboard behind
/// one (keyd), they answer with the mouse.
fn made_up(device: &impl Device) -> bool {
    device
        .syspath()
        .is_some_and(|path| path.starts_with("/sys/devices/virtual/input"))
}

/// Keys that go on to the apps while the popup is open: modifiers, and F1 to F12 for the
/// consoles.
fn goes_on(code: u32) -> bool {
    matches!(
        code,
        29 | 42 | 54 | 56 | 97 | 100 | 125 | 126 | 59..=68 | 87 | 88
    )
}

impl JffState {
    /// `control`. `pid` is the process behind the connection.
    pub(crate) fn control_request(
        &mut self,
        cmd: ControlCmd,
        pid: Option<u32>,
    ) -> Result<String, String> {
        let now = Instant::now();
        if self.control.expire(now) {
            self.control_changed();
        }
        match cmd {
            ControlCmd::Status => {}
            ControlCmd::Stop => self.control_end("stopped"),
            ControlCmd::Ask(name, minutes) => {
                if self.session_locked() {
                    return Err("the session is locked".to_string());
                }
                let shown = self.control.shown();
                self.control.ask(&name, minutes, now)?;
                if !shown {
                    tracing::info!("control: {name} asks for {minutes} minutes");
                    self.control.own = pid.map(ancestors).unwrap_or_default();
                    self.app_index.refresh();
                    self.cursor_pointer_activity();
                    self.control_changed();
                }
            }
            ControlCmd::Do(request) => {
                self.control_check()?;
                self.control_spares_own(&request)?;
                let quiet = request.leaves_screen_alone();
                let reply = self.ipc_reply(*request);
                if !quiet {
                    self.queue_redraw_all();
                }
                return Ok(reply);
            }
            ControlCmd::Open(name) => {
                self.control_check()?;
                return self.control_open(&name);
            }
        }
        Ok(self.control.json(now))
    }

    fn control_check(&self) -> Result<(), String> {
        if self.control.is_on() && !self.session_locked() {
            Ok(())
        } else {
            Err("not allowed, ask the user first with `control ask`".to_string())
        }
    }

    fn control_open(&mut self, name: &str) -> Result<String, String> {
        let (entries, _) = self.app_index.snapshot();
        let same = |other: &str| other.eq_ignore_ascii_case(name);
        let Some(entry) = entries
            .iter()
            .find(|e| same(&e.id))
            .or_else(|| entries.iter().find(|e| same(&e.name)))
        else {
            let wanted = name.to_lowercase();
            let near: Vec<&str> = entries
                .iter()
                .filter(|e| e.name.to_lowercase().contains(&wanted) || e.id.contains(&wanted))
                .map(|e| e.name.as_str())
                .take(8)
                .collect();
            return Err(if near.is_empty() {
                format!("there is no app {name:?}")
            } else {
                format!("there is no app {name:?}, but {}", near.join(", "))
            });
        };
        tracing::info!("control: open {}", entry.name);
        crate::feature::app_index::AppIndex::launch_uncounted(entry)?;
        Ok(format!(
            "{{\"ok\":true,\"app\":{}}}\n",
            json_str(&entry.name)
        ))
    }

    /// No clicks and keys for the window the asking program runs in: it would answer its own
    /// questions there.
    fn control_spares_own(&self, request: &Request) -> Result<(), String> {
        if self.overview_active() {
            return Ok(());
        }
        let window = if clicks(request) {
            let at = self.pointer().current_location();
            self.surface_under(at).map(|(window, ..)| window)
        } else if types(request) {
            self.focused_window()
        } else {
            None
        };
        if window.is_some_and(|window| self.control_owns(&window)) {
            return Err("this window runs the program that asked, only the user uses it".into());
        }
        Ok(())
    }

    fn control_owns(&self, window: &Window) -> bool {
        let Some(pid) = self.window_pid(window) else {
            return false;
        };
        if self.control.own.contains(&pid) {
            return true;
        }
        // An X11 window belongs to xwayland-satellite here, its name says whose it is.
        let name = crate::feature::keep::process_name;
        if !name(pid).is_some_and(|name| name.starts_with("xwayland")) {
            return false;
        }
        let Some(toplevel) = window.toplevel() else {
            return false;
        };
        let (app, _) = toplevel_names(toplevel.wl_surface());
        !app.is_empty()
            && self
                .control
                .own
                .iter()
                .filter_map(|&pid| name(pid))
                .any(|name| name.eq_ignore_ascii_case(&app))
    }

    /// Takes the permission back, or closes the popup.
    pub(crate) fn control_end(&mut self, why: &'static str) {
        if self.control.shown() {
            self.control.end(why);
            self.control_changed();
        }
    }

    /// After every change: let go of what is held when it ended, wait for the next one, draw.
    fn control_changed(&mut self) {
        if let Some(why) = self.control.ended.filter(|_| !self.control.shown()) {
            tracing::info!("control: {} ended, {why}", self.control.name);
            self.inject_key_release_held(None);
            self.inject_click_release(None);
        }
        if let Some(timer) = self.control.timer.take() {
            self.loop_handle.remove(timer);
        }
        if let Some(due) = self.control.due(Instant::now()) {
            let timer = Timer::from_deadline(due);
            let armed = self.loop_handle.insert_source(timer, |_, _, state| {
                state.control.timer = None;
                state.control.expire(Instant::now());
                state.control.painted = None;
                state.control_changed();
                TimeoutAction::Drop
            });
            match armed {
                Ok(token) => self.control.timer = Some(token),
                // Nothing would ever end it.
                Err(_) => self.control.end("no timer"),
            }
        }
        self.queue_redraw_all();
    }

    fn control_answer(&mut self, allow: bool) {
        if self.control.answer(allow, Instant::now()) {
            tracing::info!(
                "control: the user said {}",
                if allow { "yes" } else { "no" }
            );
            self.control_changed();
        }
    }

    fn pointer_monitor(&self) -> Option<(Point<f64, Logical>, Rect)> {
        let at = self.pointer().current_location();
        let monitor = self
            .outputs
            .iter()
            .map(output_rect)
            .find(|rect| contains(*rect, (at.x, at.y)))?;
        Some((at, monitor))
    }

    /// The mouse of the PC moved the pointer.
    pub(crate) fn control_aimed(&mut self) {
        let Some((at, monitor)) = self.pointer_monitor() else {
            return;
        };
        if self.control.aim(at, monitor) {
            self.queue_redraw_all();
        }
    }

    /// An event of the PC's own devices, before anything else sees it. True when it was for the
    /// popup or the pill.
    pub(crate) fn control_input<B: InputBackend>(&mut self, event: &InputEvent<B>) -> bool {
        match event {
            InputEvent::Keyboard { event } => {
                let code = event.key_code().raw().saturating_sub(8);
                if event.state() == KeyState::Released {
                    return self.control.keys_kept.remove(&code);
                }
                if self.control.is_on() {
                    let mods = self.seat.get_keyboard().map(|k| k.modifier_state());
                    if code != ESC || !mods.is_some_and(|mods| mods.ctrl && mods.alt) {
                        return false;
                    }
                    self.control_end("stopped by the user");
                } else if !self.control.is_asking() || goes_on(code) {
                    return false;
                } else if let Some(allow) = self.control.key(code, !made_up(&event.device())) {
                    self.control_answer(allow);
                } else {
                    self.queue_redraw_all();
                }
                self.control.keys_kept.insert(code);
                true
            }
            InputEvent::PointerButton { event } => {
                let button = event.button_code();
                if event.state() == ButtonState::Released {
                    return self.control.buttons_kept.remove(&button);
                }
                let Some((at, monitor)) = self.pointer_monitor() else {
                    return false;
                };
                let rect = match (&self.control.painted, self.control.is_asking()) {
                    (_, true) => popup_rect(monitor),
                    (Some((_, width)), false) => pill_rect(*width, monitor),
                    (None, false) => return false,
                };
                if !self.control.shown() || !contains(rect, (at.x, at.y)) {
                    return false;
                }
                if self.control.is_on() {
                    self.control_end("stopped by the user");
                } else if let Some(allow) =
                    self.control.press(at, monitor, !made_up(&event.device()))
                {
                    self.control_answer(allow);
                }
                self.control.buttons_kept.insert(button);
                true
            }
            _ => false,
        }
    }

    /// Whether [`JffState::control_input`] has to see the next event.
    pub(crate) fn control_listens(&self) -> bool {
        self.control.shown()
            || !self.control.keys_kept.is_empty()
            || !self.control.buttons_kept.is_empty()
    }
}
