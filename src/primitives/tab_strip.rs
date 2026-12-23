//! Where the strip of a tabbed container sits, and where each tab is in it.

use std::time::Duration;

use crate::primitives::tile_tree::Rect;

/// The side of a tabbed container its strip is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TabPosition {
    Top,
    Bottom,
    #[default]
    Left,
    Right,
}

impl TabPosition {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    /// The tabs are stacked one under the other.
    pub fn vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// How the tabs look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TabStyle {
    /// Plain tabs on a strip, side by side without room between them.
    #[default]
    Flat,
    /// Each tab is a glass card of its own, with the blurred wallpaper behind it.
    Glass,
}

impl TabStyle {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "flat" => Some(Self::Flat),
            "glass" => Some(Self::Glass),
            _ => None,
        }
    }
}

/// Glass: room around the cards and between them, and between a card and its picture.
pub const CARD_GAP: i32 = 6;
pub const CARD_PAD: i32 = 5;

/// Room between a thumbnail and the edge of its tab, in a strip on the left or right.
pub const THUMB_GAP: i32 = 6;
/// A thumbnail smaller than this (either way) is not drawn.
const MIN_THUMB: i32 = 24;

pub const DEFAULT_TAB_HEIGHT: i32 = 34;
pub const DEFAULT_TAB_WIDTH: i32 = 220;

/// The shape of a strip. `height` is the height of one tab, `width` the width of one tab in a
/// strip along the top or bottom (the most it gets) and the width of the strip on the left or
/// right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tabs {
    pub position: TabPosition,
    pub height: i32,
    pub width: i32,
    /// Room between the strip and the windows, in pixels.
    pub gap: i32,
    pub style: TabStyle,
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            position: TabPosition::default(),
            height: DEFAULT_TAB_HEIGHT,
            width: DEFAULT_TAB_WIDTH,
            gap: 0,
            style: TabStyle::default(),
        }
    }
}

/// How thick the strip is in `area`: never more than half of it, so a window always remains.
fn thickness(area: Rect, tabs: Tabs) -> i32 {
    let (want, room) = if tabs.position.vertical() {
        (tabs.width, area.2)
    } else {
        (tabs.height, area.3)
    };
    want.min(room / 2).max(0)
}

/// The strip inside `area`.
pub fn strip_rect(area: Rect, tabs: Tabs) -> Rect {
    let (x, y, w, h) = area;
    let t = thickness(area, tabs);
    match tabs.position {
        TabPosition::Top => (x, y, w, t),
        TabPosition::Bottom => (x, y + h - t, w, t),
        TabPosition::Left => (x, y, t, h),
        TabPosition::Right => (x + w - t, y, t, h),
    }
}

/// What `area` has left for the windows once the strip and the gap after it are taken out. The
/// gap never takes more than half of what the strip leaves.
pub fn content_rect(area: Rect, tabs: Tabs) -> Rect {
    let (x, y, w, h) = area;
    let strip = thickness(area, tabs);
    let room = if tabs.position.vertical() { w } else { h } - strip;
    let t = strip + tabs.gap.clamp(0, room / 2);
    match tabs.position {
        TabPosition::Top => (x, y + t, w, h - t),
        TabPosition::Bottom => (x, y, w, h - t),
        TabPosition::Left => (x + t, y, w - t, h),
        TabPosition::Right => (x, y, w - t, h),
    }
}

/// The rectangles of `count` tabs in the strip of `area`, first to last: left to right, or top
/// to bottom in a vertical strip. Tabs shrink to share a strip that is too short for them.
pub fn tab_rects(area: Rect, tabs: Tabs, count: usize) -> Vec<Rect> {
    let Ok(n) = i32::try_from(count) else {
        return Vec::new();
    };
    if n == 0 {
        return Vec::new();
    }
    let (x, y, w, h) = strip_rect(area, tabs);
    if tabs.style == TabStyle::Glass {
        let gap = CARD_GAP;
        let (x, y) = (x + gap, y + gap);
        let (w, h) = ((w - 2 * gap).max(1), (h - 2 * gap).max(1));
        let gaps = gap * (n - 1);
        return if tabs.position.vertical() {
            // The picture has the shape of the windows, so it fills its card evenly.
            let shape = content_rect(area, tabs);
            let picture = i64::from((w - 2 * CARD_PAD).max(0)) * i64::from(shape.3.max(0))
                / i64::from(shape.2.max(1));
            let natural = i64::from(tabs.height + CARD_PAD) + picture;
            let each = natural.min(i64::from((h - gaps) / n)).max(1) as i32;
            (0..n).map(|i| (x, y + i * (each + gap), w, each)).collect()
        } else {
            let each = tabs.width.min((w - gaps) / n).max(1);
            (0..n).map(|i| (x + i * (each + gap), y, each, h)).collect()
        };
    }
    if tabs.position.vertical() {
        // A tab on the side is its label (`height` tall) and a 16:9 picture of its window.
        let each = (tabs.height + thumb_height(w)).min(h / n).max(1);
        (0..n).map(|i| (x, y + i * each, w, each)).collect()
    } else {
        let each = tabs.width.min(w / n).max(1);
        (0..n).map(|i| (x + i * each, y, each, h)).collect()
    }
}

/// The height of the picture under the label of a tab in a strip `width` wide.
fn thumb_height(width: i32) -> i32 {
    ((width - 2 * THUMB_GAP) * 9 / 16).max(0)
}

/// Where the picture of the window goes in `tab` (a rectangle of [`tab_rects`]): under its
/// label. `None` in a strip along the top or bottom, and where the tab has no room for one.
pub fn thumb_area(tab: Rect, tabs: Tabs) -> Option<Rect> {
    if !tabs.position.vertical() {
        return None;
    }
    let pad = match tabs.style {
        TabStyle::Flat => THUMB_GAP,
        TabStyle::Glass => CARD_PAD,
    };
    let (x, y, w, h) = tab;
    let area = (x + pad, y + tabs.height, w - 2 * pad, h - tabs.height - pad);
    (area.2 >= MIN_THUMB && area.3 >= MIN_THUMB).then_some(area)
}

/// The picture of a window of `size` in `room`: where it goes, its size and its scale. A flat
/// tab shows all of it, in the middle. On a glass card it is as wide as the room, and what does
/// not fit below is cut off there.
pub fn picture(room: Rect, size: (i32, i32), style: TabStyle) -> (Rect, f64) {
    let (across, down) = (
        f64::from(room.2) / f64::from(size.0.max(1)),
        f64::from(room.3) / f64::from(size.1.max(1)),
    );
    let scale = match style {
        TabStyle::Flat => across.min(down),
        TabStyle::Glass => across,
    };
    let w = ((f64::from(size.0) * scale).round() as i32).max(1);
    let h = ((f64::from(size.1) * scale).round() as i32).max(1);
    let y = room.1
        + ((room.3 - h) / 2).max(if style == TabStyle::Glass {
            0
        } else {
            i32::MIN
        });
    ((room.0 + (room.2 - w) / 2, y, w, h), scale)
}

/// How long the highlight takes to slide to another tab.
pub const SLIDE: Duration = Duration::from_millis(220);

/// The highlight on its way from the tab at `from` to the one at `to`, `elapsed` after it left:
/// quick at first, then settling.
pub fn slide(from: Rect, to: Rect, elapsed: Duration) -> [f64; 4] {
    let t = (elapsed.as_secs_f64() / SLIDE.as_secs_f64()).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    let mix = |a: i32, b: i32| f64::from(a) + f64::from(b - a) * eased;
    [
        mix(from.0, to.0),
        mix(from.1, to.1),
        mix(from.2, to.2),
        mix(from.3, to.3),
    ]
}

pub fn contains(rect: Rect, p: (f64, f64)) -> bool {
    p.0 >= f64::from(rect.0)
        && p.1 >= f64::from(rect.1)
        && p.0 < f64::from(rect.0 + rect.2)
        && p.1 < f64::from(rect.1 + rect.3)
}

/// The index of the tab under `p`.
pub fn tab_at(rects: &[Rect], p: (f64, f64)) -> Option<usize> {
    rects.iter().position(|rect| contains(*rect, p))
}
