//! Screen brightness arithmetic: where one step of a brightness key lands, and which backlight
//! device of the machine is the one to drive.

/// The step, in percent of the range, a brightness key without a number of its own moves by.
pub const DEFAULT_STEP: u32 = 5;

/// The lowest level a step down reaches, in percent of the range. A backlight at 0 can be
/// off altogether on some panels, and nobody could tell where the keyboard is.
pub const FLOOR_PERCENT: u32 = 1;

/// Which way a step goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Brighter.
    Up,
    /// Dimmer.
    Down,
}

/// `level` as a percentage of `max`, rounded to the nearest whole percent. 0 when `max` is 0.
pub fn percent(level: u32, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    let scaled = (u64::from(level.min(max)) * 100 + u64::from(max) / 2) / u64::from(max);
    scaled as u32
}

/// The raw level for `percent` of `max`, rounded to the nearest level and never below 1 (a
/// raw 0 can switch the panel off), never above `max`.
pub fn level_for(percent: u32, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    let raw = (u64::from(percent.min(100)) * u64::from(max) + 50) / 100;
    (raw as u32).clamp(1, max)
}

/// The level one step from `current`, `step` percent of `max` up or down.
///
/// A step always changes the level when there is room to, even on a device with so few levels
/// that a percent is less than one of them. Going down stops at [`FLOOR_PERCENT`], going up at
/// `max`.
pub fn stepped(current: u32, max: u32, direction: Direction, step: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    let current = current.min(max);
    let delta = level_for(step.clamp(1, 100), max).max(1);
    match direction {
        Direction::Up => current.saturating_add(delta).min(max),
        Direction::Down => {
            let floor = level_for(FLOOR_PERCENT, max);
            current.saturating_sub(delta).max(floor.min(current))
        }
    }
}

/// How much the kernel trusts a backlight device, lowest is best. `firmware` is the machine's
/// own control, `platform` a vendor driver, `raw` the panel's registers: the order systemd uses
/// to pick one when a machine has several for the same panel.
pub fn class_rank(class: &str) -> u8 {
    match class {
        "firmware" => 0,
        "platform" => 1,
        "raw" => 2,
        _ => 3,
    }
}

/// The index in `devices` (`(type, max_brightness)` pairs, in the order given) of the device to
/// drive: the best [`class_rank`], then the one with more levels, then the first. A device that
/// has no range is skipped. `None` when no device is usable.
pub fn pick_device<'a>(devices: impl IntoIterator<Item = (&'a str, u32)>) -> Option<usize> {
    devices
        .into_iter()
        .enumerate()
        .filter(|(_, (_, max))| *max > 0)
        .min_by_key(|(index, (class, max))| (class_rank(class), std::cmp::Reverse(*max), *index))
        .map(|(index, _)| index)
}

/// The displays `ddcutil detect` lists, as `(DRM connector, i2c bus number)` pairs. A display
/// without a connector (some docks and virtual ones) gets an empty connector, so a lone one can
/// still be used. Anything that does not look like a display block is ignored.
pub fn parse_detect(text: &str) -> Vec<(String, u32)> {
    let mut displays = Vec::new();
    let mut open: Option<(String, Option<u32>)> = None;
    let mut close = |open: &mut Option<(String, Option<u32>)>| {
        if let Some((connector, Some(bus))) = open.take() {
            displays.push((connector, bus));
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Display ") && !line.starts_with(char::is_whitespace) {
            close(&mut open);
            open = Some((String::new(), None));
        } else if let Some((connector, bus)) = open.as_mut() {
            if let Some(path) = trimmed.strip_prefix("I2C bus:") {
                *bus = path
                    .trim()
                    .strip_prefix("/dev/i2c-")
                    .and_then(|number| number.parse().ok());
            } else if let Some(name) = trimmed
                .strip_prefix("DRM_connector:")
                .or_else(|| trimmed.strip_prefix("DRM connector:"))
            {
                *connector = name.trim().to_owned();
            }
        }
    }
    close(&mut open);
    displays
}

/// `(current, max)` from `ddcutil --brief getvcp 10`, which prints `VCP 10 C 100 100`.
pub fn parse_vcp_brief(text: &str) -> Option<(u32, u32)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    match words.as_slice() {
        ["VCP", _, "C", current, max, ..] => {
            let (current, max) = (current.parse().ok()?, max.parse().ok()?);
            (max > 0).then_some((current, max))
        }
        _ => None,
    }
}

/// Whether a DRM connector (`card1-DP-1`) is the output `output` (`card1-DP-1` or `DP-1`): the
/// `cardN-` prefix may be on either side or neither.
pub fn connector_matches(output: &str, connector: &str) -> bool {
    fn bare(name: &str) -> &str {
        match name.strip_prefix("card") {
            Some(rest) => match rest.split_once('-') {
                Some((digits, tail)) if digits.bytes().all(|b| b.is_ascii_digit()) => tail,
                _ => name,
            },
            None => name,
        }
    }
    !connector.is_empty() && bare(output) == bare(connector)
}

/// The i2c bus of the display for `output`: the one whose connector matches, else the only
/// display there is. `None` when it is ambiguous or there is none.
pub fn pick_display(displays: &[(String, u32)], output: &str) -> Option<u32> {
    displays
        .iter()
        .find(|(connector, _)| connector_matches(output, connector))
        .or_else(|| match displays {
            [only] => Some(only),
            _ => None,
        })
        .map(|(_, bus)| *bus)
}
