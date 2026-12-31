//! Reads a request line, see `request`.

use super::events::Group;
use super::groups::old_spelling;
use super::request::{
    ClickButton, CursorSizeOp, DpmsOp, HwgaOp, LayerAllOp, LayoutTarget, Maximize, OnTop, OutputOp,
    Request, ScrollDirection, Stick, TagOp, ZoomCmd, MAX_SCROLL_CLICKS,
};
use crate::desk::Goto;
use crate::primitives::layout::MonitorTarget;

/// The most `zoom PERCENT` takes.
pub const MAX_ZOOM_PERCENT: i32 = 10_000;

/// The `PERCENT` of `zoom PERCENT`: `10`, `+10`, `-10` or `10%`, never 0.
fn parse_zoom_percent(word: &str) -> Result<i32, String> {
    word.trim_end_matches('%')
        .parse::<i32>()
        .ok()
        .filter(|n| *n != 0 && n.abs() <= MAX_ZOOM_PERCENT)
        .ok_or_else(|| {
            format!(
                "{word:?} is not a percentage, use 1 to {MAX_ZOOM_PERCENT}, negative to zoom out"
            )
        })
}

/// The word of `click-hold` and `click-release`, already checked by the caller.
fn parse_click_button(word: &str) -> ClickButton {
    match word {
        "left" => ClickButton::Left,
        "right" => ClickButton::Right,
        _ => ClickButton::Middle,
    }
}

/// The `MS` of `hold-key KEY MS` and `click-hold BUTTON MS`.
fn parse_hold_ms(time: &str) -> Result<u64, String> {
    time.parse::<u64>()
        .ok()
        .filter(|ms| (1..=crate::input::inject::MAX_HOLD_MS).contains(ms))
        .ok_or_else(|| {
            format!(
                "{time:?} is not a time in milliseconds, use 1 to {}",
                crate::input::inject::MAX_HOLD_MS
            )
        })
}

/// The word of `scroll up|down|left|right`, already checked by the caller.
fn parse_scroll_direction(word: &str) -> ScrollDirection {
    match word {
        "up" => ScrollDirection::Up,
        "down" => ScrollDirection::Down,
        "left" => ScrollDirection::Left,
        _ => ScrollDirection::Right,
    }
}

/// The word of `dpms on|off|toggle|get`, already checked by the caller.
fn parse_dpms_op(word: &str) -> DpmsOp {
    match word {
        "on" => DpmsOp::On,
        "off" => DpmsOp::Off,
        "toggle" => DpmsOp::Toggle,
        _ => DpmsOp::Get,
    }
}

/// Step of `cursor-size up` and `down` without a number.
const CURSOR_SIZE_STEP: i32 = 4;

/// The `N` of `cursor-size set|up|down N`.
fn parse_cursor_size_number(word: &str) -> Result<i32, String> {
    let max = crate::config::MAX_CURSOR_SIZE;
    match word.parse::<i32>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(format!("{word:?} is not a size from 1 to {max} pixels")),
    }
}

/// `window-scale off|WxH|FACTOR [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [ID]`, and the same
/// words after `fullscreen` (`enter`: the window goes fullscreen at that size). A size is
/// `1280x720`, a factor `0.67` or `67%`, and a number with neither is the window id. Words in
/// any order after the size.
pub(crate) fn parse_window_scale(words: &[&str], enter: bool) -> Result<Request, String> {
    use crate::primitives::view_scale::{Aspect, Filter, ViewScale};
    const USAGE: &str = "needs off or a size (1280x720) or a factor (0.67, 67%), then optionally fit|stretch|fill|integer, linear|nearest|fsr1|cas, sharp=0-100 (how hard fsr1 and cas sharpen) and a window id";
    let command = if enter { "fullscreen" } else { "window-scale" };
    let mut id = None;
    let mut size = None;
    let mut factor = None;
    let mut off = false;
    let (mut aspect, mut filter) = (Aspect::Fit, Filter::Linear);
    let mut sharpness = None;
    for word in words {
        if let Some(percent) = word.strip_prefix("sharp=") {
            sharpness = Some(
                percent
                    .parse::<u8>()
                    .ok()
                    .filter(|p| *p <= 100)
                    .ok_or_else(|| {
                        format!("sharp= takes a number from 0 to 100, {command} {USAGE}")
                    })?,
            );
            continue;
        }
        match *word {
            "off" => off = true,
            "fit" => aspect = Aspect::Fit,
            "stretch" => aspect = Aspect::Stretch,
            "fill" => aspect = Aspect::Fill,
            "integer" => aspect = Aspect::Integer,
            "linear" => filter = Filter::Linear,
            "nearest" => filter = Filter::Nearest,
            "fsr1" => filter = Filter::Fsr1,
            "cas" => filter = Filter::Cas,
            other => {
                let part = |text: &str| -> Option<u32> {
                    // Thousandths, from 0.1 to 2.
                    let value: f64 = text.parse().ok()?;
                    (0.1..=2.0)
                        .contains(&value)
                        .then(|| (value * 1000.0).round() as u32)
                };
                if let Some((w, h)) = other.split_once('x') {
                    let side = |s: &str| s.parse::<i32>().ok().filter(|n| (1..=16384).contains(n));
                    match (side(w), side(h)) {
                        (Some(w), Some(h)) => size = Some((w, h)),
                        _ => return Err(format!("{other:?} is not a size like 1280x720")),
                    }
                } else if let Some(percent) = other.strip_suffix('%') {
                    let value = percent
                        .parse::<f64>()
                        .ok()
                        .and_then(|p| part(&(p / 100.0).to_string()));
                    factor = Some(value.ok_or_else(|| {
                        format!("{other:?} is not a factor, it goes from 10% to 200%")
                    })?);
                } else if other.contains('.') {
                    factor = Some(part(other).ok_or_else(|| {
                        format!("{other:?} is not a factor, it goes from 0.1 to 2")
                    })?);
                } else if let Ok(n) = other.parse::<u64>() {
                    id = Some(n);
                } else {
                    return Err(format!(
                        "unknown {command} option {other:?}, {command} {USAGE}"
                    ));
                }
            }
        }
    }
    if size.is_some() && factor.is_some() {
        return Err(format!("{command} takes a size or a factor, not both"));
    }
    match (off, size, factor) {
        (true, None, None) if !enter => Ok(Request::WindowScale(id, None, false)),
        (false, None, None) => Err(format!("{command} {USAGE}")),
        (false, size, factor) => Ok(Request::WindowScale(
            id,
            Some(ViewScale {
                render: size.unwrap_or((0, 0)),
                factor: factor.unwrap_or(0),
                aspect,
                filter,
                sharpness,
            }),
            enter,
        )),
        _ => Err(format!("{command} {USAGE}")),
    }
}

/// `window-fps off|N [ID]`: N is 1 to 1000, a number after it is the window id.
pub(crate) fn parse_window_fps(words: &[&str]) -> Result<Request, String> {
    const USAGE: &str = "window-fps needs off or a number of frames a second (1 to 1000), then optionally a window id";
    let (rate, id) = match words {
        [rate] => (*rate, None),
        [rate, id] => (
            *rate,
            Some(
                id.parse::<u64>()
                    .map_err(|_| format!("{id:?} is not a window id, {USAGE}"))?,
            ),
        ),
        _ => return Err(USAGE.to_string()),
    };
    if rate == "off" {
        return Ok(Request::WindowFps(id, None));
    }
    let fps = rate
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=1000).contains(n))
        .ok_or_else(|| format!("{rate:?} is not a rate, {USAGE}"))?;
    Ok(Request::WindowFps(id, Some(fps)))
}

/// Every command by its plain name.
pub const COMMANDS: &str =
    "windows, status, outputs, focused, window-info, close, toggle-freeze, maximize, unmaximize, toggle-maximize, \
     output, open-on, minimize, unminimize, show-desktop, move-to-scratchpad, scratchpad, fullscreen, unfullscreen, window-scale, window-fps, always-on-top, not-always-on-top, toggle-always-on-top, sticky, unsticky, toggle-sticky, focus, focus-urgent, containers, move-to-container, container-with, leave-container, layout-save, layout-apply, layout-list, layout-delete, tag, untag, workspaces, workspace, move-to-workspace, focus-monitor, move-to-monitor, move-workspace-to-monitor, spawn, spawn-sh, nested-x, run-on-seat, seat, \
     screenshot-area, screenshot-fullscreen, screenshot-window, window-thumbnail, window-stream, output-stream, window-streams, window-stream-stop, phone-cast, phone-casts, phone-cast-stop, move-cursor, move-cursor-rel, cursor-position, cursor-image, ping, pointer-stream, cursor-size, click, scroll, zoom, type-key, type-key-only, hold-key, release-key, click-hold, click-release, toggle-overview, toggle-on-screen-keyboard, layer-all, dpms, clipboard-history, clipboard-select, clipboard-clear, pick-list, pick-list-step, hdr, sdr-white, hdr-set, hdr-reset, hdr-get, stats, toggle-stats, toggle-damage-view, hwga, quit, restart, brightness, hotkeys, theme, keyboard-layouts, switch-layout, control-ask, control-status, control-stop, control-do, control-open, watch";

/// The size `output create` was given: `1920x1080`, or the two numbers apart (`1920 1080`).
fn parse_output_size(words: &[&str]) -> Result<(i32, i32), String> {
    let not_size = |text: &str| format!("{text:?} is not a size, use 1920x1080");
    let (width, height) = match words {
        [one] => one.split_once(['x', 'X']).ok_or_else(|| not_size(*one))?,
        [width, height] => (*width, *height),
        _ => return Err("output create takes a size like 1920x1080".to_string()),
    };
    let side = |word: &str| {
        word.parse::<i32>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| not_size(&words.join(" ")))
    };
    Ok((side(width)?, side(height)?))
}

/// `fps=N` of `output create`.
fn parse_output_fps(word: &str) -> Result<u32, String> {
    use crate::protocol::ext_transient_output::FPS_RANGE;
    word.strip_prefix("fps=")
        .and_then(|fps| fps.parse().ok())
        .filter(|fps| FPS_RANGE.contains(fps))
        .ok_or_else(|| {
            format!(
                "{word:?} is not fps=N, {} to {}",
                FPS_RANGE.start(),
                FPS_RANGE.end()
            )
        })
}

/// `hdr` or `hdr=PEAK` of `output create`, in cd/m².
fn parse_hdr_peak(word: &str) -> Result<u32, String> {
    use crate::primitives::hdr_output::{HDR_PEAK_RANGE, HDR_VIRTUAL_PEAK};
    if word == "hdr" {
        return Ok(HDR_VIRTUAL_PEAK);
    }
    word.strip_prefix("hdr=")
        .and_then(|peak| peak.parse().ok())
        .filter(|peak| HDR_PEAK_RANGE.contains(peak))
        .ok_or_else(|| {
            format!(
                "{word:?} is not hdr or hdr=PEAK, {} to {} cd/m²",
                HDR_PEAK_RANGE.start(),
                HDR_PEAK_RANGE.end()
            )
        })
}

/// The words after `brightness`: nothing or `get` only reads, `up`/`down` take an optional step
/// in percent, `set` a level in percent. A last word that is not a number names the monitor
/// (`brightness up 10 card1-DP-1`, `brightness get DP-1`), only used when the monitor is driven
/// over DDC/CI.
fn parse_brightness(
    words: &[&str],
) -> Result<(Option<crate::feature::brightness::Change>, Option<String>), String> {
    use crate::feature::brightness::Change;
    use crate::primitives::brightness::{Direction, DEFAULT_STEP};

    let percent = |word: &str| {
        word.parse::<u32>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| format!("{word:?} is not a percentage from 1 to 100"))
    };
    let is_number = |word: &str| word.bytes().all(|byte| byte.is_ascii_digit());
    let usage = || "brightness takes get, up [N], down [N] or set N, then an optional monitor";
    let (op, rest) = match words {
        [] => return Ok((None, None)),
        [op, rest @ ..] => (*op, rest),
    };
    // The step or level, then the monitor.
    let (number, monitor) = match rest {
        [] => (None, None),
        [one] if is_number(one) => (Some(*one), None),
        [one] => (None, Some(*one)),
        [number, monitor] if is_number(number) && !is_number(monitor) => {
            (Some(*number), Some(*monitor))
        }
        _ => return Err(usage().to_string()),
    };
    let monitor = monitor.map(str::to_owned);
    let change = match (op, number) {
        ("get", None) => None,
        ("up", None) => Some(Change::Step(Direction::Up, DEFAULT_STEP)),
        ("down", None) => Some(Change::Step(Direction::Down, DEFAULT_STEP)),
        ("up", Some(step)) => Some(Change::Step(Direction::Up, percent(step)?)),
        ("down", Some(step)) => Some(Change::Step(Direction::Down, percent(step)?)),
        ("set", Some(level)) => Some(Change::Set(percent(level)?)),
        _ => return Err(usage().to_string()),
    };
    Ok((change, monitor))
}

fn parse_workspace_number(word: &str) -> Result<usize, String> {
    word.parse::<usize>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| format!("{word:?} is not a workspace number (they count from 1)"))
}

/// A monitor target of `focus-monitor`, `move-to-monitor` or `move-workspace-to-monitor`.
fn parse_monitor(word: &str) -> Result<MonitorTarget, String> {
    MonitorTarget::parse(word)
        .ok_or_else(|| format!("{word:?} is not a monitor, use {}", MonitorTarget::WORDS))
}

/// `layout-save` or `layout-apply` (`command`) for the layout `name` and the window `id`.
fn layout_request(command: &str, name: &str, id: Option<u64>) -> Request {
    if command == "layout-save" {
        Request::LayoutSave(name.to_string(), id)
    } else {
        Request::LayoutApply(name.to_string(), id)
    }
}

pub fn parse_request(line: &str) -> Result<Request, String> {
    let line = line.trim();
    let all: Vec<&str> = line.split_whitespace().collect();
    if let Some((old, taken)) = old_spelling(&all)? {
        let words: Vec<&str> = std::iter::once(old)
            .chain(all[taken..].iter().copied())
            .collect();
        return parse_request(&words.join(" "));
    }
    let mut words = line.split_whitespace();
    let Some(command) = words.next() else {
        return Err("empty request, see `jff msg help`".to_string());
    };

    // `spawn` commands take the rest of the line verbatim: `spawn-sh` is split by the shell,
    // not here. Strip the command word and exactly one separator.
    match command {
        "spawn-sh" => {
            let rest = line[command.len()..].strip_prefix(' ').unwrap_or("").trim();
            if rest.is_empty() {
                return Err("spawn-sh needs a command line".to_string());
            }
            return Ok(Request::SpawnShell(rest.to_string()));
        }
        "spawn" => {
            let rest: Vec<String> = line[command.len()..]
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            if rest.is_empty() {
                return Err("spawn needs a program".to_string());
            }
            return Ok(Request::Spawn(rest));
        }
        _ if command.starts_with("control-") => {
            let what = &command["control-".len()..];
            if ["ask", "status", "stop", "do", "open"].contains(&what) {
                return crate::feature::control::parse(what, line[command.len()..].trim())
                    .map(Request::Control);
            }
        }
        "pick-list" => {
            return crate::primitives::list_picker::PickList::parse(line[command.len()..].trim())
                .map(Request::PickList);
        }
        "seat" => {
            let rest: Vec<&str> = words.collect();
            if let ["auto", pid] = rest[..] {
                let pid = pid
                    .parse()
                    .map_err(|_| format!("{pid:?} is not a process"))?;
                return Ok(Request::SeatAuto(pid));
            }
            return crate::input::player_seat::parse(&rest)
                .map(|(name, op)| Request::Seat(name, op));
        }
        "run-on-seat" => {
            let rest: Vec<String> = words.map(str::to_owned).collect();
            let (name, program) = split_run_on_seat(&rest)?;
            if name == "auto" {
                return Err("`run-on-seat auto` is for `jff msg`, it runs the program".to_string());
            }
            if program.first().is_some_and(|word| word == "nested-x") {
                let nested = nested_on_seat(name, program);
                return crate::feature::nested_x::parse(&nested[1..]).map(Request::NestedX);
            }
            return Ok(Request::RunOnSeat(name.to_string(), program.to_vec()));
        }
        "nested-x" => {
            let rest: Vec<String> = words.map(str::to_owned).collect();
            return crate::feature::nested_x::parse(&rest).map(Request::NestedX);
        }
        "watch" => {
            let groups = words
                .map(|word| {
                    Group::parse(word).ok_or_else(|| {
                        format!("unknown watch group {word:?}, groups: {}", Group::NAMES)
                    })
                })
                .collect::<Result<Vec<Group>, String>>()?;
            return Ok(Request::Watch(groups));
        }
        _ => {}
    }

    let rest: Vec<&str> = words.clone().collect();
    match (command, rest.as_slice()) {
        ("workspaces", []) => return Ok(Request::Workspaces),
        ("workspaces", _) => return Err("workspaces takes no arguments".to_string()),
        ("hdr", [action]) | ("hdr", [action, _]) => {
            use crate::primitives::hdr_output::HdrChange;
            let change = match *action {
                "on" => HdrChange::On,
                "off" => HdrChange::Off,
                "toggle" => HdrChange::Toggle,
                other => return Err(format!("{other:?} is not on, off or toggle")),
            };
            return Ok(Request::Hdr(change, rest.get(1).map(|s| s.to_string())));
        }
        ("hdr", _) => {
            return Err("hdr needs on, off or toggle and optionally a monitor".to_string())
        }
        ("sdr-white", [value]) | ("sdr-white", [value, _]) => {
            use crate::primitives::hdr_output::HdrChange;
            let not_nits = || format!("{value:?} is not a luminance in cd/m², use 203, +20 or -20");
            let change = if value.starts_with(['+', '-']) {
                HdrChange::SdrWhiteBy(value.parse().map_err(|_| not_nits())?)
            } else {
                HdrChange::SdrWhite(value.parse().map_err(|_| not_nits())?)
            };
            return Ok(Request::Hdr(change, rest.get(1).map(|s| s.to_string())));
        }
        ("sdr-white", _) => {
            return Err(
                "sdr-white needs cd/m² (203, +20, -20) and optionally a monitor".to_string(),
            );
        }
        ("hdr-set", [monitor, key, values @ ..]) if !values.is_empty() => {
            let setting = crate::feature::hdr_control::HdrSetting::parse(key, values)?;
            return Ok(Request::HdrSet(monitor.to_string(), setting));
        }
        ("hdr-set", _) => {
            return Err(format!(
                "hdr-set needs a monitor, a setting and a value (hdr-set DP-1 contrast 1.2), settings: {}",
                crate::feature::hdr_control::HdrSetting::KEYS
            ))
        }
        ("hdr-get", [monitor]) => return Ok(Request::HdrGet(monitor.to_string())),
        ("hdr-get", _) => return Err("hdr-get needs a monitor".to_string()),
        ("hdr-reset", [monitor]) => return Ok(Request::HdrReset(monitor.to_string())),
        ("hdr-reset", _) => return Err("hdr-reset needs a monitor".to_string()),
        ("dpms", [] | ["get"]) => return Ok(Request::Dpms(DpmsOp::Get, None)),
        ("dpms", [op @ ("on" | "off" | "toggle")]) => {
            return Ok(Request::Dpms(parse_dpms_op(op), None));
        }
        ("dpms", [op @ ("on" | "off" | "toggle" | "get"), monitor]) => {
            return Ok(Request::Dpms(parse_dpms_op(op), Some(monitor.to_string())));
        }
        ("dpms", _) => {
            return Err(
                "dpms takes on, off, toggle or get and optionally a monitor (dpms off DP-1)"
                    .to_string(),
            );
        }
        ("cursor-size", [] | ["get"]) => return Ok(Request::CursorSize(CursorSizeOp::Get)),
        ("cursor-size", ["set", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::Set(
                parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["up"]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(CURSOR_SIZE_STEP)));
        }
        ("cursor-size", ["down"]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(-CURSOR_SIZE_STEP)));
        }
        ("cursor-size", ["up", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(
                parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["down", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(
                -parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["reset"]) => return Ok(Request::CursorSize(CursorSizeOp::Reset)),
        ("cursor-size", _) => {
            return Err(
                "cursor-size takes get, set N, up [N], down [N] or reset (N from 1 to 512)"
                    .to_string(),
            );
        }
        ("layer-all", ["hide"]) => return Ok(Request::LayerAll(LayerAllOp::Hide)),
        ("layer-all", ["unhide"]) => return Ok(Request::LayerAll(LayerAllOp::Unhide)),
        ("layer-all", ["get"]) => return Ok(Request::LayerAll(LayerAllOp::Get)),
        ("layer-all", _) => return Err("layer-all takes hide, unhide or get".to_string()),
        ("show-desktop", []) => return Ok(Request::ShowDesktop),
        ("show-desktop", _) => return Err("show-desktop takes no arguments".to_string()),
        ("toggle-overview", []) => return Ok(Request::ToggleOverview),
        ("toggle-overview", _) => return Err("toggle-overview takes no arguments".to_string()),
        ("toggle-on-screen-keyboard", []) => return Ok(Request::ToggleOnScreenKeyboard),
        ("toggle-on-screen-keyboard", _) => {
            return Err("toggle-on-screen-keyboard takes no arguments".to_string())
        }
        ("stats", []) => return Ok(Request::Stats),
        ("stats", _) => return Err("stats takes no arguments".to_string()),
        ("hwga", []) => return Ok(Request::Hwga(HwgaOp::Get)),
        ("hwga", ["on"]) => return Ok(Request::Hwga(HwgaOp::On)),
        ("hwga", ["off"]) => return Ok(Request::Hwga(HwgaOp::Off)),
        ("hwga", ["reset"]) => return Ok(Request::Hwga(HwgaOp::Reset)),
        ("hwga", ["last"]) => return Ok(Request::Hwga(HwgaOp::Last)),
        ("hwga", _) => return Err("hwga takes on, off, reset, last or nothing".to_string()),
        ("zoom", []) => return Ok(Request::Zoom(ZoomCmd::Status)),
        ("zoom", ["reset"]) => return Ok(Request::Zoom(ZoomCmd::Reset)),
        ("zoom", [percent]) => {
            return Ok(Request::Zoom(ZoomCmd::ByPercent(parse_zoom_percent(percent)?)));
        }
        ("zoom", _) => return Err("zoom takes a percentage like 10 or -10, or reset".to_string()),
        ("toggle-damage-view", []) => return Ok(Request::ToggleDamageView),
        ("toggle-damage-view", _) => {
            return Err("toggle-damage-view takes no arguments".to_string());
        }
        ("toggle-stats", []) => return Ok(Request::ToggleStats),
        ("toggle-stats", _) => return Err("toggle-stats takes no arguments".to_string()),
        ("quit", []) => return Ok(Request::Quit),
        ("quit", _) => return Err("quit takes no arguments".to_string()),
        ("restart", []) => return Ok(Request::Restart),
        ("restart", _) => return Err("restart takes no arguments".to_string()),
        ("brightness", rest) => {
            let (change, monitor) = parse_brightness(rest)?;
            return Ok(Request::Brightness(change, monitor));
        }
        ("status", []) => return Ok(Request::Status),
        ("status", _) => return Err("status takes no arguments".to_string()),
        ("output", ["create", rest @ ..]) => {
            let (rest, hdr) = match rest.split_last() {
                Some((last, rest)) if last.starts_with("hdr") => (rest, Some(parse_hdr_peak(last)?)),
                _ => (rest, None),
            };
            let (size, fps) = match rest.split_last() {
                Some((last, size)) if last.starts_with("fps") => (size, Some(parse_output_fps(last)?)),
                _ => (rest, None),
            };
            let size = match size {
                [] => None,
                size => Some(parse_output_size(size)?),
            };
            return Ok(Request::OutputCreate(size, fps, hdr));
        }
        ("output", ["remove", name]) => return Ok(Request::OutputRemove(name.to_string())),
        ("open-on", [monitor, "off"]) => return Ok(Request::OpenOn(monitor.to_string(), None)),
        ("open-on", [monitor, mark]) if crate::feature::open_on::is_mark(mark) => {
            return Ok(Request::OpenOn(monitor.to_string(), Some(mark.to_string())));
        }
        ("open-on", [monitor, mark, seat])
            if crate::feature::open_on::is_mark(mark) && seat.starts_with("seat=") =>
        {
            let name = &seat["seat=".len()..];
            crate::input::player_seat::check_name(name)?;
            return Ok(Request::OpenOnSeat(
                monitor.to_string(),
                mark.to_string(),
                name.to_string(),
            ));
        }
        ("open-on", _) => {
            return Err("open-on takes MONITOR and NAME=VALUE [seat=SEAT] or off".to_string());
        }
        ("output", [op @ ("on" | "off" | "toggle"), monitor]) => {
            let op = match *op {
                "on" => OutputOp::On,
                "off" => OutputOp::Off,
                _ => OutputOp::Toggle,
            };
            return Ok(Request::OutputEnable(op, monitor.to_string()));
        }
        ("output", _) => {
            return Err(
                "output needs on|off|toggle MONITOR, create [WxH] or remove NAME".to_string(),
            );
        }
        ("output-scale", [name]) => return Ok(Request::OutputScale(name.to_string(), None)),
        ("output-scale", [name, value]) => {
            let scale: f64 = value
                .parse()
                .map_err(|_| format!("output-scale needs a number like 1.5, not {value:?}"))?;
            if !(0.25..=10.0).contains(&scale) {
                return Err(format!("{value} is out of range, a scale is 0.25 to 10"));
            }
            let units = (scale * 120.0).round() as u32;
            return Ok(Request::OutputScale(name.to_string(), Some(units)));
        }
        ("output-scale", _) => {
            return Err("output-scale takes MONITOR and a scale, like output-scale DP-1 1.5".to_string());
        }
        ("outputs", []) => return Ok(Request::Outputs),
        ("outputs", _) => return Err("outputs takes no arguments".to_string()),
        ("hotkeys", []) => return Ok(Request::Hotkeys),
        ("theme", []) => return Ok(Request::Theme),
        ("theme", _) => return Err("theme takes no arguments".to_string()),
        ("hotkeys", _) => return Err("hotkeys takes no arguments".to_string()),
        ("keyboard-layouts", []) => return Ok(Request::KeyboardLayouts),
        ("keyboard-layouts", _) => return Err("keyboard-layouts takes no arguments".to_string()),
        ("switch-layout", [word]) => {
            return Ok(Request::SwitchLayout(LayoutTarget::parse(word)?));
        }
        ("key-popup-pick", [n]) => {
            let n = n
                .parse::<usize>()
                .map_err(|_| "key-popup-pick needs a cell number from 0".to_string())?;
            return Ok(Request::KeyPopupPick(n));
        }
        ("key-popup-pick", _) => return Err("key-popup-pick needs a cell number".to_string()),
        ("pick-list-step", []) => return Ok(Request::PickListStep(1)),
        ("pick-list-step", [by]) => {
            let by = by
                .parse()
                .map_err(|_| format!("{by:?} is not a number of entries, like 1 or -1"))?;
            return Ok(Request::PickListStep(by));
        }
        ("pick-list-step", _) => return Err("pick-list-step takes one number".to_string()),
        ("key-popup-dismiss", []) => return Ok(Request::KeyPopupDismiss),
        ("key-popup-dismiss", _) => {
            return Err("key-popup-dismiss takes no arguments".to_string());
        }
        ("switch-layout", _) => {
            return Err(
                "switch-layout needs next, prev, a layout number or a layout code".to_string(),
            );
        }
        ("window-thumbnail", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::WindowThumbnail(id, None, false, false));
        }
        ("window-thumbnail", [id, w, h, words @ ..]) => {
            let (own, raw) = match words {
                [] => (false, false),
                ["own"] => (true, false),
                ["raw"] => (false, true),
                ["own", "raw"] => (true, true),
                _ => return Err(format!("{:?} is not `own`, `raw` or `own raw`", words.join(" "))),
            };
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            let side = |word: &str| match word.parse::<u32>() {
                Ok(n) if (1..=4096).contains(&n) => Ok(n),
                _ => Err(format!("{word:?} is not a size from 1 to 4096 pixels")),
            };
            return Ok(Request::WindowThumbnail(
                id,
                Some((side(w)?, side(h)?)),
                own,
                raw,
            ));
        }
        ("window-thumbnail", _) => {
            return Err("window-thumbnail needs ID and optionally MAXW MAXH [own] [raw]".to_string());
        }
        ("window-stream", rest) => {
            return Ok(Request::WindowStream(
                crate::feature::window_stream::parse_stream_options(rest)?,
            ));
        }
        ("output-stream", rest) => {
            return Ok(Request::WindowStream(
                crate::feature::window_stream::parse_output_stream_options(rest)?,
            ));
        }
        ("window-streams", []) => return Ok(Request::WindowStreams),
        ("window-streams", _) => return Err("window-streams takes no arguments".to_string()),
        ("window-stream-stop", []) | ("window-stream-stop", ["all"]) => {
            return Ok(Request::WindowStreamStop(None));
        }
        ("window-stream-stop", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a stream or window id"))?;
            return Ok(Request::WindowStreamStop(Some(id)));
        }
        ("window-stream-stop", _) => {
            return Err("window-stream-stop takes a stream/window ID or `all`".to_string());
        }
        ("phone-cast", rest) => {
            return Ok(Request::PhoneCast(
                crate::feature::phone_cast::parse_cast_options(rest)?,
            ));
        }
        ("phone-casts", []) => return Ok(Request::PhoneCasts),
        ("phone-casts", _) => return Err("phone-casts takes no arguments".to_string()),
        ("phone-cast-stop", []) | ("phone-cast-stop", ["all"]) => {
            return Ok(Request::PhoneCastStop(None));
        }
        ("phone-cast-stop", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a cast id"))?;
            return Ok(Request::PhoneCastStop(Some(id)));
        }
        ("phone-cast-stop", _) => {
            return Err("phone-cast-stop takes a cast ID or `all`".to_string());
        }
        ("screenshot-area", []) => return Ok(Request::ScreenshotArea),
        ("screenshot-fullscreen", []) => return Ok(Request::ScreenshotFullscreen),
        ("screenshot-area" | "screenshot-fullscreen", _) => {
            return Err(format!("{command} takes no arguments"));
        }
        ("move-cursor", [x, y]) => {
            let coord = |word: &str| {
                word.parse::<i32>()
                    .map_err(|_| format!("{word:?} is not a whole number of pixels"))
            };
            return Ok(Request::MoveCursor(coord(x)?, coord(y)?));
        }
        ("move-cursor", _) => return Err("move-cursor needs X and Y".to_string()),
        ("move-cursor-rel", [dx, dy]) => {
            let delta = |word: &str| {
                word.parse::<i32>()
                    .map_err(|_| format!("{word:?} is not a whole number of pixels"))
            };
            return Ok(Request::MoveCursorRel(delta(dx)?, delta(dy)?));
        }
        ("move-cursor-rel", _) => {
            return Err("move-cursor-rel needs DX and DY".to_string());
        }
        ("cursor-position", []) => return Ok(Request::CursorPosition),
        ("cursor-position", _) => return Err("cursor-position takes no arguments".to_string()),
        ("cursor-image", []) => return Ok(Request::CursorImage(None)),
        ("cursor-image", [number]) => {
            let number = number
                .parse()
                .map_err(|_| format!("{number:?} is not a number of `cursor-image`"))?;
            return Ok(Request::CursorImage(Some(number)));
        }
        ("cursor-image", _) => return Err("cursor-image takes one number".to_string()),
        ("ping", []) => return Ok(Request::Ping),
        ("ping", _) => return Err("ping takes no arguments".to_string()),
        ("pointer-stream", []) => return Ok(Request::PointerStream),
        ("pointer-stream", _) => return Err("pointer-stream takes no arguments".to_string()),
        ("click", ["left"]) => return Ok(Request::Click(ClickButton::Left)),
        ("click", ["right"]) => return Ok(Request::Click(ClickButton::Right)),
        ("click", ["middle"]) => return Ok(Request::Click(ClickButton::Middle)),
        ("click", _) => return Err("click needs left, right or middle".to_string()),
        ("scroll", [direction @ ("up" | "down" | "left" | "right")]) => {
            return Ok(Request::Scroll(parse_scroll_direction(direction), 1));
        }
        ("scroll", [direction @ ("up" | "down" | "left" | "right"), clicks]) => {
            let clicks = match clicks.parse::<u32>() {
                Ok(n) if (1..=MAX_SCROLL_CLICKS).contains(&n) => n,
                _ => {
                    return Err(format!(
                        "{clicks:?} is not a number of notches from 1 to {MAX_SCROLL_CLICKS}"
                    ))
                }
            };
            return Ok(Request::Scroll(parse_scroll_direction(direction), clicks));
        }
        ("scroll", _) => {
            return Err("scroll needs up, down, left or right and optionally a number of notches".to_string());
        }
        ("type-key", [key]) => return Ok(Request::TypeKey((*key).to_string())),
        ("type-key", _) => {
            return Err("type-key needs one key, like a, Return or ctrl+c".to_string());
        }
        ("type-key-only", [key, rest @ ..]) if rest.len() < 2 => {
            let times = match rest {
                [times] => times
                    .parse()
                    .ok()
                    .filter(|times| (1..=1000).contains(times))
                    .ok_or_else(|| format!("{times:?} is not a number from 1 to 1000"))?,
                _ => 1,
            };
            return Ok(Request::TypeKeyOnly((*key).to_string(), times));
        }
        ("type-key-only", _) => {
            return Err("type-key-only needs one key, like Return or ctrl+c, and optionally how many times".to_string());
        }
        ("hold-key", [key]) => return Ok(Request::HoldKey((*key).to_string(), None)),
        ("hold-key", [key, time]) => {
            return Ok(Request::HoldKey(
                (*key).to_string(),
                Some(parse_hold_ms(time)?),
            ));
        }
        ("click-hold", [button @ ("left" | "right" | "middle")]) => {
            return Ok(Request::ClickHold(parse_click_button(button), None));
        }
        ("click-hold", [button @ ("left" | "right" | "middle"), time]) => {
            return Ok(Request::ClickHold(
                parse_click_button(button),
                Some(parse_hold_ms(time)?),
            ));
        }
        ("click-hold", _) => {
            return Err(
                "click-hold needs left, right or middle and optionally a time in milliseconds, like click-hold left 500"
                    .to_string(),
            );
        }
        ("click-release", []) => return Ok(Request::ClickRelease(None)),
        ("click-release", [button @ ("left" | "right" | "middle")]) => {
            return Ok(Request::ClickRelease(Some(parse_click_button(button))));
        }
        ("click-release", _) => {
            return Err("click-release takes left, right or middle, or nothing for every held button".to_string());
        }
        ("hold-key", _) => {
            return Err(
                "hold-key needs a key and optionally a time in milliseconds, like hold-key b 100"
                    .to_string(),
            );
        }
        ("release-key", []) => return Ok(Request::ReleaseKey(None)),
        ("release-key", [key]) => return Ok(Request::ReleaseKey(Some((*key).to_string()))),
        ("release-key", _) => {
            return Err("release-key takes a key, or nothing for every held key".to_string());
        }
        ("workspace", ["next"]) => return Ok(Request::Workspace(Goto::Next)),
        ("workspace", ["prev"]) => return Ok(Request::Workspace(Goto::Prev)),
        ("tag", []) => return Ok(Request::Tag(None, TagOp::Show)),
        ("tag", [name]) => return Ok(Request::Tag(None, TagOp::Set((*name).to_string()))),
        ("tag", [name, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::Tag(Some(id), TagOp::Set((*name).to_string())));
        }
        ("tag", _) => return Err("tag takes a name and optionally a window id".to_string()),
        ("move-to-container" | "container-with", [target, rest @ ..]) if rest.len() < 2 => {
            let number = |word: &str| {
                word.parse::<u64>()
                    .map_err(|_| format!("{word:?} is not an id"))
            };
            let id = rest.first().map(|word| number(word)).transpose()?;
            let target = number(target)?;
            return Ok(if command == "move-to-container" {
                Request::MoveToContainer(target, id)
            } else {
                Request::ContainerWith(target, id)
            });
        }
        ("move-to-container", _) => {
            return Err(
                "move-to-container takes a container id and optionally a window id".to_string(),
            );
        }
        ("container-with", _) => {
            return Err("container-with takes a window id and optionally another".to_string());
        }
        ("layout-save" | "layout-apply", [name]) => {
            return Ok(layout_request(command, name, None));
        }
        ("layout-save" | "layout-apply", [name, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(layout_request(command, name, Some(id)));
        }
        ("layout-save" | "layout-apply", _) => {
            return Err(format!(
                "{command} takes a layout name and optionally a window id"
            ));
        }
        ("layout-list", []) => return Ok(Request::LayoutList),
        ("layout-list", _) => return Err("layout-list takes no arguments".to_string()),
        ("layout-delete", [name]) => return Ok(Request::LayoutDelete((*name).to_string())),
        ("layout-delete", _) => return Err("layout-delete takes a layout name".to_string()),
        ("clipboard-history", []) => return Ok(Request::ClipboardHistory),
        ("clipboard-history", _) => {
            return Err("clipboard-history takes no arguments".to_string());
        }
        ("clipboard-select", [id]) => {
            return id.parse::<u64>().map(Request::ClipboardSelect).map_err(|_| {
                format!("{id:?} is not a clipboard entry id (see clipboard-history)")
            });
        }
        ("clipboard-select", _) => {
            return Err("clipboard-select takes an entry id".to_string());
        }
        ("clipboard-clear", []) => return Ok(Request::ClipboardClear),
        ("clipboard-clear", _) => return Err("clipboard-clear takes no arguments".to_string()),
        ("workspace", [n]) => {
            return Ok(Request::Workspace(Goto::To(parse_workspace_number(n)? - 1)));
        }
        ("workspace", _) => return Err("workspace needs a number, next or prev".to_string()),
        ("move-to-workspace", [n]) => {
            return Ok(Request::MoveToWorkspace(None, parse_workspace_number(n)?));
        }
        ("move-to-workspace", [n, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::MoveToWorkspace(
                Some(id),
                parse_workspace_number(n)?,
            ));
        }
        ("move-to-workspace", _) => {
            return Err(
                "move-to-workspace needs a workspace number and optionally a window id".to_string(),
            );
        }
        ("window-scale", rest) => return parse_window_scale(rest, false),
        ("window-fps", rest) => return parse_window_fps(rest),
        // `fullscreen` alone or with a window id is the plain one, anything else is a size.
        ("fullscreen", rest) if rest.iter().any(|word| word.parse::<u64>().is_err()) => {
            return parse_window_scale(rest, true);
        }
        ("focus-monitor", [word]) => return Ok(Request::FocusMonitor(parse_monitor(word)?)),
        ("focus-monitor", _) => {
            return Err(format!(
                "focus-monitor needs one monitor: {}",
                MonitorTarget::WORDS
            ));
        }
        ("move-to-monitor", [word]) => {
            return Ok(Request::MoveToMonitor(None, parse_monitor(word)?));
        }
        ("move-to-monitor", [word, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::MoveToMonitor(Some(id), parse_monitor(word)?));
        }
        ("move-to-monitor", _) => {
            return Err(format!(
                "move-to-monitor needs a monitor ({}) and optionally a window id",
                MonitorTarget::WORDS
            ));
        }
        ("move-workspace-to-monitor", [word]) => {
            return Ok(Request::MoveWorkspaceToMonitor(parse_monitor(word)?));
        }
        ("move-workspace-to-monitor", _) => {
            return Err(format!(
                "move-workspace-to-monitor needs one monitor: {}",
                MonitorTarget::WORDS
            ));
        }
        _ => {}
    }
    let id = match words.next() {
        None => None,
        Some(word) => Some(
            word.parse::<u64>()
                .map_err(|_| format!("{word:?} is not a window id"))?,
        ),
    };
    if words.next().is_some() {
        return Err(format!("too many arguments to {command}"));
    }
    let no_id = |request| match id {
        None => Ok(request),
        Some(_) => Err(format!("{command} takes no window id")),
    };

    match command {
        "windows" => no_id(Request::Windows),
        "focused" => no_id(Request::Focused),
        "containers" => no_id(Request::Containers),
        "leave-container" => Ok(Request::LeaveContainer(id)),
        "screenshot-window" => Ok(Request::ScreenshotWindow(id)),
        "window-info" => Ok(Request::Info(id)),
        "untag" => Ok(Request::Tag(id, TagOp::Clear)),
        "close" => Ok(Request::Close(id)),
        "toggle-freeze" => Ok(Request::ToggleFreeze(id)),
        "maximize" => Ok(Request::Maximize(id, Maximize::On)),
        "unmaximize" => Ok(Request::Maximize(id, Maximize::Off)),
        "toggle-maximize" => Ok(Request::Maximize(id, Maximize::Toggle)),
        "minimize" => Ok(Request::Minimize(id, true)),
        "unminimize" => Ok(Request::Minimize(id, false)),
        "move-to-scratchpad" => Ok(Request::MoveToScratchpad(id)),
        "scratchpad" => Ok(Request::Scratchpad(id)),
        "fullscreen" => Ok(Request::Fullscreen(id, true)),
        "unfullscreen" => Ok(Request::Fullscreen(id, false)),
        "always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::On)),
        "not-always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::Off)),
        "toggle-always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::Toggle)),
        "sticky" => Ok(Request::Sticky(id, Stick::On)),
        "unsticky" => Ok(Request::Sticky(id, Stick::Off)),
        "toggle-sticky" => Ok(Request::Sticky(id, Stick::Toggle)),
        "focus-urgent" => no_id(Request::FocusUrgent),
        "focus" => id
            .map(Request::Focus)
            .ok_or_else(|| "focus needs a window id".to_string()),
        other => Err(format!("unknown command {other:?}, see `jff msg help`")),
    }
}

/// The name and the program of `run-on-seat NAME [--] PROG [ARG...]`.
pub(super) fn split_run_on_seat(words: &[String]) -> Result<(&str, &[String]), String> {
    const USAGE: &str = "usage: run-on-seat NAME [--] PROG [ARG...], or run-on-seat NAME nested-x WxH [...] -- PROG [ARG...]";
    let (name, program) = words.split_first().ok_or(USAGE)?;
    if name != "auto" {
        crate::input::player_seat::check_name(name)?;
    }
    let program = match program {
        [dashes, rest @ ..] if dashes == "--" => rest,
        all => all,
    };
    if program.is_empty() {
        return Err(USAGE.to_string());
    }
    Ok((name, program))
}

/// `nested-x WxH … -- PROG` with `seat=NAME` after the size.
pub(super) fn nested_on_seat(name: &str, words: &[String]) -> Vec<String> {
    let mut words = words.to_vec();
    if words.len() > 2 {
        words.insert(2, format!("seat={name}"));
    }
    words
}
