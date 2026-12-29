//! Pure geometry of the window overview, no Smithay/Wayland types, so it can be unit-tested on
//! its own (like `layout.rs` and `geom.rs`).
//!
//! The overview shows every window of one monitor as a thumbnail in a grid. A `Thumb` says
//! where a window's geometry rect goes and how much it is scaled down.

use std::time::Duration;

use crate::primitives::geom::{Pos, Size};
use crate::primitives::layout::{self, Rect};

/// Where a window is drawn in the overview, in the shared desktop space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumb {
    /// Top-left of the (scaled) window geometry.
    pub pos: Pos,
    /// Size of the (scaled) window geometry.
    pub size: Size,
    /// How much smaller than the real window it's drawn. 1.0 for real size.
    pub scale: f64,
}

impl Thumb {
    pub fn rect(&self) -> Rect {
        (self.pos.0, self.pos.1, self.size.0, self.size.1)
    }
}

/// A direction for keyboard navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Lay out windows of `sizes` in a grid inside `area`, `gap` px apart.
///
/// Tries every column count from 1 to N. Within a cell a window is scaled to fit, never above
/// real size, and centered. Among the column counts that leave nearly the most window area on
/// screen (within 10% of the best), the grid whose shape is closest to the area's wins. Rows
/// that aren't full (the last one) are centered as a whole. One entry per size, in order.
pub fn arrange(sizes: &[Size], area: Rect, gap: i32) -> Vec<Thumb> {
    arrange_with(sizes, &[], area, gap)
}

/// [`arrange`] with room kept free above and below each window for what is written there, in
/// pixels that don't shrink: one entry of `extra` per size, none for the ones past its end.
pub fn arrange_with(sizes: &[Size], extra: &[(i32, i32)], area: Rect, gap: i32) -> Vec<Thumb> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let area = (area.0, area.1, area.2.max(1), area.3.max(1));
    let sizes: Vec<Size> = sizes.iter().map(|s| (s.0.max(1), s.1.max(1))).collect();

    // (window area on screen, how far the grid's shape is from the area's, the thumbnails)
    let mut candidates: Vec<(f64, f64, Vec<Thumb>)> = Vec::new();
    for cols in 1..=n {
        let thumbs = grid(&sizes, extra, area, gap, cols);
        let covered: f64 = thumbs
            .iter()
            .map(|t| t.size.0 as f64 * t.size.1 as f64)
            .sum();
        let rows = n.div_ceil(cols);
        let shape = (cols as f64 / rows as f64) / (area.2 as f64 / area.3 as f64);
        candidates.push((covered, shape.ln().abs(), thumbs));
    }
    let most = candidates.iter().map(|c| c.0).fold(0.0, f64::max);
    // Grids that show nearly as much as the best are equals: a few percent of window area is
    // not worth a lopsided layout (two wide windows stacked in a column instead of side by
    // side, because they are a hair wider than the area).
    candidates
        .into_iter()
        .filter(|c| c.0 >= most * NEARLY_AS_MUCH)
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.0.total_cmp(&a.0)))
        .map(|c| c.2)
        .unwrap_or_default()
}

/// How much of the best grid's window area another grid must show to count as equally good.
const NEARLY_AS_MUCH: f64 = 0.9;

/// The grid with exactly `cols` columns.
fn grid(sizes: &[Size], extra: &[(i32, i32)], area: Rect, gap: i32, cols: usize) -> Vec<Thumb> {
    let n = sizes.len();
    let rows = n.div_ceil(cols);
    let gap_f = gap as f64;
    let cell_w = ((area.2 as f64 - gap_f * (cols as f64 - 1.0)) / cols as f64).max(1.0);
    let cell_h = ((area.3 as f64 - gap_f * (rows as f64 - 1.0)) / rows as f64).max(1.0);

    sizes
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| {
            let (row, col) = (i / cols, i % cols);
            let in_row = if row == rows - 1 {
                n - row * cols
            } else {
                cols
            };
            // A row that isn't full sits in the middle of the area.
            let row_w = in_row as f64 * cell_w + (in_row as f64 - 1.0) * gap_f;
            let row_x = area.0 as f64 + (area.2 as f64 - row_w) / 2.0;
            let cell_x = row_x + col as f64 * (cell_w + gap_f);
            let cell_y = area.1 as f64 + row as f64 * (cell_h + gap_f);

            let (above, below) = extra.get(i).copied().unwrap_or_default();
            let (above, below) = (f64::from(above), f64::from(below));
            let room_h = (cell_h - above - below).max(1.0);
            let scale = (cell_w / w as f64).min(room_h / h as f64).min(1.0);
            let tw = (w as f64 * scale).round().max(1.0);
            let th = (h as f64 * scale).round().max(1.0);
            let x = cell_x + (cell_w - tw) / 2.0;
            let y = cell_y + above + (room_h - th) / 2.0;
            Thumb {
                pos: (x.round() as i32, y.round() as i32),
                size: (tw as i32, th as i32),
                scale,
            }
        })
        .collect()
}

/// Windows in one row at a fixed size, `gap` px apart: the layout of the window switcher.
///
/// Every thumbnail is `height` tall (or its real height, if that is less) however many windows
/// there are, and no wider than `area`. The row starts at the left edge of `area` and is
/// centered vertically, it may be longer than `area`. `strip_offset` says how far to slide it.
/// One entry per size, in order.
pub fn strip(sizes: &[Size], area: Rect, gap: i32, height: i32) -> Vec<Thumb> {
    let area = (area.0, area.1, area.2.max(1), area.3.max(1));
    let height = height.clamp(1, area.3) as f64;
    let gap = gap.max(0);
    let mut x = area.0;
    sizes
        .iter()
        .map(|&(w, h)| {
            let (w, h) = (w.max(1), h.max(1));
            let scale = (height / h as f64).min(area.2 as f64 / w as f64).min(1.0);
            let size = (
                (w as f64 * scale).round().max(1.0) as i32,
                (h as f64 * scale).round().max(1.0) as i32,
            );
            let thumb = Thumb {
                pos: (x, area.1 + (area.3 - size.1) / 2),
                size,
                scale,
            };
            x += size.0 + gap;
            thumb
        })
        .collect()
}

/// How far to slide a row made by `strip` sideways so that `selected` is in the middle of
/// `area`. A row that fits in `area` doesn't scroll, it is centered as a whole. An index past
/// the end counts as the first thumbnail.
pub fn strip_offset(thumbs: &[Thumb], selected: usize, area: Rect) -> i32 {
    let (Some(first), Some(last)) = (thumbs.first(), thumbs.last()) else {
        return 0;
    };
    let middle = area.0 + area.2 / 2;
    let (left, right) = (first.pos.0, last.pos.0 + last.size.0);
    if right - left <= area.2 {
        return middle - (left + right) / 2;
    }
    let t = thumbs.get(selected).unwrap_or(first);
    middle - (t.pos.0 + t.size.0 / 2)
}

/// `thumb`, `dx` px further right.
pub fn shifted(thumb: Thumb, dx: i32) -> Thumb {
    Thumb {
        pos: (thumb.pos.0 + dx, thumb.pos.1),
        ..thumb
    }
}

/// `slot` shrunk to leave `pad` px free on every side and `bar` px above it, for windows that
/// float with a title bar on top. Keeps the shape and at least half of the size.
pub fn framed(slot: Thumb, pad: i32, bar: i32) -> Thumb {
    let (w, h) = (f64::from(slot.size.0.max(1)), f64::from(slot.size.1.max(1)));
    let room = (w - f64::from(2 * pad), h - f64::from(2 * pad + bar));
    let ratio = (room.0 / w).min(room.1 / h).clamp(0.5, 1.0);
    let size = (
        ((w * ratio).round() as i32).max(1),
        ((h * ratio).round() as i32).max(1),
    );
    Thumb {
        pos: (
            slot.pos.0 + (slot.size.0 - size.0) / 2,
            slot.pos.1 + (slot.size.1 - size.1 + bar) / 2,
        ),
        size,
        scale: slot.scale * ratio,
    }
}

/// How many windows of a stack stick out behind the front one.
pub const STACK_SHOWN: usize = 2;

/// The place of window `depth` of a stack whose front window is at `front`: its top edge `step` px
/// above that of the one before it and a bit narrower, like a deck of cards seen from the front.
/// The ones past [`STACK_SHOWN`] are right behind the last that sticks out.
pub fn stack_rect(front: Rect, depth: usize, step: i32) -> Rect {
    let depth = depth.min(STACK_SHOWN) as i32;
    let side = front.2 * 7 * depth / 200;
    let up = step * depth;
    // It ends inside the front one, whose corners would show it otherwise.
    let h = if depth == 0 {
        front.3
    } else {
        (front.3 * 9 / 10 + up).max(1)
    };
    (front.0 + side, front.1 - up, (front.2 - 2 * side).max(1), h)
}

/// A window of real `size` shrunk to cover all of `rect`, whatever its shape: what is outside has
/// to be cut off.
pub fn cover(size: Size, rect: Rect) -> Thumb {
    let (w, h) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let scale = (f64::from(rect.2) / w).max(f64::from(rect.3) / h);
    Thumb {
        pos: (rect.0, rect.1),
        size: (
            ((w * scale).round() as i32).max(1),
            ((h * scale).round() as i32).max(1),
        ),
        scale,
    }
}

/// What a container without a name is called: its apps in order, with how many windows when there
/// are more ("Firefox + 3 kitty").
pub fn app_list(apps: &[String]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for app in apps {
        match counts.iter_mut().find(|(name, _)| name == app) {
            Some((_, count)) => *count += 1,
            None => counts.push((app, 1)),
        }
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(name, count)| match count {
            1 => name.to_owned(),
            _ => format!("{count} {name}"),
        })
        .collect();
    parts.join(" + ")
}

/// Room in a [`tab_column`]: `desk` px on the desk, which shrink with the window, and `outlines`
/// for what is drawn around the two sides, which doesn't.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gap {
    pub desk: i32,
    pub outlines: i32,
}

impl Gap {
    fn at(self, scale: f64) -> i32 {
        (f64::from(self.desk) * scale).round() as i32 + self.outlines
    }
}

/// A tabbed container whose windows float: the window shown, `size` px on the desk, in the
/// middle of `room` with `bar` px above it, and beside it a card with its shape for each of the
/// `count` tabs, level with the title bar and with `card_bar` px for one of its own. The cards go on the `right`, or else on the left,
/// `beside` away from the window and `between` from each other.
pub fn tab_column(
    room: Rect,
    size: Size,
    (bar, card_bar): (i32, i32),
    count: usize,
    right: bool,
    (beside, between): (Gap, Gap),
) -> (Thumb, Vec<Rect>) {
    let n = i32::try_from(count).unwrap_or(i32::MAX);
    let width = (room.2 / 4).clamp(1, 220);
    let (w, h) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let scale = (f64::from((room.2 - width - beside.outlines).max(1))
        / (w + f64::from(beside.desk)))
    .min(f64::from((room.3 - bar).max(1)) / h)
    .min(1.0);
    let (beside, between) = (beside.at(scale), between.at(scale));
    let side = width + beside;
    let shown = (
        ((w * scale).round() as i32).max(1),
        ((h * scale).round() as i32).max(1),
    );
    let x = room.0 + (room.2 - side - shown.0) / 2;
    let y = room.1 + (room.3 - bar - shown.1) / 2;
    let window = Thumb {
        pos: (if right { x } else { x + side }, y + bar),
        size: shown,
        scale,
    };
    // They share the height of the window when they don't all fit.
    let natural = (f64::from(width) * h / w).round() as i32 + card_bar;
    let gaps = between.saturating_mul(n - 1);
    let each = natural.min((bar + shown.1 - gaps) / n.max(1)).max(1);
    let x = if right { x + shown.0 + beside } else { x };
    let cards = (0..n)
        .map(|i| (x, y + i * (each + between), width, each))
        .collect();
    (window, cards)
}

/// Where the windows at `rects` go when they share the place of one: `frame`, which shows the
/// bounds of them all and has room for a title bar above it. Each gets `bar` px for a title bar
/// of its own and they are `gap` px apart. Tiled windows fill a rectangle again, each with its
/// own shape, so those with fewer title bars beside or above them end up a bit larger.
pub fn spread(rects: &[Rect], frame: Thumb, gap: i32, bar: i32) -> Vec<Thumb> {
    if let [_] = rects {
        return vec![frame];
    }
    let all: Vec<usize> = (0..rects.len()).collect();
    tiled_together(rects, &all, frame, gap, bar)
        .unwrap_or_else(|| shrunk_together(rects, frame, gap, bar))
}

/// How tall some tiled windows are, title bars and gaps included, when they are `w` px wide:
/// `slope * w + fixed`.
#[derive(Clone, Copy)]
struct Tall {
    slope: f64,
    fixed: f64,
}

impl Tall {
    fn at(self, width: f64) -> f64 {
        self.slope * width + self.fixed
    }

    fn width_for(self, height: f64) -> f64 {
        (height - self.fixed) / self.slope
    }
}

/// The windows `of` split where nothing crosses: the parts below each other (`true`) or side
/// by side. `None` when there is no such split.
fn split(rects: &[Rect], of: &[usize]) -> Option<(bool, Vec<Vec<usize>>)> {
    // Windows don't always keep to the pixel to the size they were given.
    const SLACK: i32 = 2;
    for below in [true, false] {
        let span = |i: usize| {
            let (x, y, w, h) = rects[i];
            if below {
                (y, y + h)
            } else {
                (x, x + w)
            }
        };
        let mut sorted = of.to_vec();
        sorted.sort_by_key(|i| span(*i));
        let mut parts: Vec<Vec<usize>> = Vec::new();
        let mut end = i32::MIN;
        for i in sorted {
            let (from, to) = span(i);
            match parts.last_mut() {
                Some(part) if from < end - SLACK => part.push(i),
                _ => parts.push(vec![i]),
            }
            end = end.max(to);
        }
        if parts.len() > 1 {
            return Some((below, parts));
        }
    }
    None
}

fn tall(rects: &[Rect], of: &[usize], gap: f64, bar: f64) -> Option<Tall> {
    if let [i] = of {
        let (_, _, w, h) = rects[*i];
        return (w > 0 && h > 0).then(|| Tall {
            slope: f64::from(h) / f64::from(w),
            fixed: bar,
        });
    }
    let (below, parts) = split(rects, of)?;
    let gaps = gap * (parts.len() - 1) as f64;
    let parts: Vec<Tall> = parts
        .iter()
        .map(|part| tall(rects, part, gap, bar))
        .collect::<Option<_>>()?;
    let sum = |of: fn(&Tall) -> f64| parts.iter().map(of).sum::<f64>();
    Some(if below {
        Tall {
            slope: sum(|t| t.slope),
            fixed: sum(|t| t.fixed) + gaps,
        }
    } else {
        // As tall as each other: their widths for that height add up to the whole.
        let slope = 1.0 / sum(|t| 1.0 / t.slope);
        Tall {
            slope,
            fixed: slope * (sum(|t| t.fixed / t.slope) - gaps),
        }
    })
}

/// `None` for windows that are not tiled (one covers the others), and where a window would be
/// too small to see.
fn tiled_together(
    rects: &[Rect],
    all: &[usize],
    frame: Thumb,
    gap: i32,
    bar: i32,
) -> Option<Vec<Thumb>> {
    const LEAST: f64 = 24.0;
    let (gap, bar) = (f64::from(gap), f64::from(bar));
    let whole = tall(rects, all, gap, bar)?;
    let room = (f64::from(frame.size.0), f64::from(frame.size.1) + bar);
    let width = room.0.min(whole.width_for(room.1));
    let height = whole.at(width);
    let corner = (
        f64::from(frame.pos.0) + (room.0 - width) / 2.0,
        f64::from(frame.pos.1) - bar + (room.1 - height) / 2.0,
    );
    let mut thumbs = vec![frame; rects.len()];
    let mut left = vec![(all.to_vec(), corner, (width, height))];
    while let Some((of, (x, y), (w, h))) = left.pop() {
        if w < LEAST || h < LEAST + bar {
            return None;
        }
        if let [i] = of[..] {
            // Rounded by its edges, so neighbours stay aligned.
            let (x0, y0) = (x.round(), (y + bar).round());
            thumbs[i] = Thumb {
                pos: (x0 as i32, y0 as i32),
                size: (
                    ((x + w).round() - x0).max(1.0) as i32,
                    ((y + h).round() - y0).max(1.0) as i32,
                ),
                scale: w / f64::from(rects[i].2),
            };
            continue;
        }
        let (below, parts) = split(rects, &of)?;
        let mut at = (x, y);
        for part in parts {
            let shape = tall(rects, &part, gap, bar)?;
            if below {
                let size = (w, shape.at(w));
                left.push((part, at, size));
                at.1 += size.1 + gap;
            } else {
                let size = (shape.width_for(h), h);
                left.push((part, at, size));
                at.0 += size.0 + gap;
            }
        }
    }
    Some(thumbs)
}

/// The windows at `rects` in `frame`, all shrunk by the same factor, `gap` px more between them
/// than on the desk and `bar` px above each of those below another.
fn shrunk_together(rects: &[Rect], frame: Thumb, gap: i32, bar: i32) -> Vec<Thumb> {
    let Some(left) = rects.iter().map(|r| r.0).min() else {
        return Vec::new();
    };
    let top = rects.iter().map(|r| r.1).min().unwrap_or_default();
    // How many other edges are before this one: that many gaps.
    let before = |edges: &[i32], at: i32| edges.iter().filter(|edge| **edge < at).count() as i32;
    let edges = |of: fn(&Rect) -> i32| {
        let mut edges: Vec<i32> = rects.iter().map(of).collect();
        edges.sort_unstable();
        edges.dedup();
        edges
    };
    let (columns, rows) = (edges(|r| r.0), edges(|r| r.1));
    let (across, down) = (gap, gap + bar);
    let room = (
        frame.size.0 - (columns.len() as i32 - 1) * across,
        frame.size.1 - (rows.len() as i32 - 1) * down,
    );
    let shrink = (f64::from(room.0) / f64::from(frame.size.0.max(1)))
        .min(f64::from(room.1) / f64::from(frame.size.1.max(1)))
        .clamp(0.5, 1.0);
    let scale = frame.scale * shrink;
    let small = |length: i32| (f64::from(length) * scale).round() as i32;
    let mut thumbs: Vec<Thumb> = rects
        .iter()
        .map(|rect| Thumb {
            pos: (
                frame.pos.0 + small(rect.0 - left) + before(&columns, rect.0) * across,
                frame.pos.1 + small(rect.1 - top) + before(&rows, rect.1) * down,
            ),
            size: (small(rect.2).max(1), small(rect.3).max(1)),
            scale,
        })
        .collect();
    // In the middle of the frame, with what the gaps left over.
    let end = |of: fn(&Thumb) -> i32| thumbs.iter().map(of).max().unwrap_or_default();
    let spare = (
        frame.pos.0 + frame.size.0 - end(|t| t.pos.0 + t.size.0),
        frame.pos.1 + frame.size.1 - end(|t| t.pos.1 + t.size.1),
    );
    for thumb in &mut thumbs {
        thumb.pos.0 += (spare.0 / 2).max(0);
        thumb.pos.1 += (spare.1 / 2).max(0);
    }
    thumbs
}

/// `thumb` with the title bar `bar` px tall that sits on top of it.
pub fn with_bar(thumb: Thumb, bar: i32) -> Thumb {
    Thumb {
        pos: (thumb.pos.0, thumb.pos.1 - bar),
        size: (thumb.size.0, thumb.size.1 + bar),
        ..thumb
    }
}

/// The close button at the right end of the title bar on top of `thumb`.
pub fn bar_close_rect(thumb: Rect, bar: i32) -> Rect {
    (thumb.0 + thumb.2 - bar, thumb.1 - bar, bar, bar)
}

/// Where a slide from `from` to `to` is `elapsed` into its `total` time: fast start, gentle stop.
pub fn slide_at(from: f64, to: f64, elapsed: Duration, total: Duration) -> f64 {
    lerp(from, to, ease_out_cubic(progress(elapsed, total)))
}

/// Which of alt, ctrl and logo are held (in that order).
pub type Held = (bool, bool, bool);

/// Whether a modifier that was in `held` is no longer in `now`.
pub fn modifier_released(held: Held, now: Held) -> bool {
    (held.0 && !now.0) || (held.1 && !now.1) || (held.2 && !now.2)
}

/// The thumbnail under `p`. Later entries are drawn on top, so they're checked first.
pub fn hit_test(thumbs: &[Thumb], p: (f64, f64)) -> Option<usize> {
    thumbs.iter().rposition(|t| layout::contains(t.rect(), p))
}

/// The thumbnail nearest to `from` in direction `dir`, if there's one.
///
/// Thumbnails inside a 90 degree cone around the direction win, so "right" stays in the same
/// row. When the cone is empty any thumbnail on that side will do.
pub fn neighbor(thumbs: &[Thumb], from: usize, dir: Dir) -> Option<usize> {
    let origin = thumbs.get(from)?;
    let (fx, fy) = layout::center(origin.pos, origin.size);

    // (index, distance along the direction, distance across it)
    let scored: Vec<(usize, f64, f64)> = thumbs
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != from)
        .filter_map(|(i, t)| {
            let (cx, cy) = layout::center(t.pos, t.size);
            let (dx, dy) = (cx - fx, cy - fy);
            let (along, across) = match dir {
                Dir::Right => (dx, dy.abs()),
                Dir::Left => (-dx, dy.abs()),
                Dir::Down => (dy, dx.abs()),
                Dir::Up => (-dy, dx.abs()),
            };
            (along > 0.0).then_some((i, along, across))
        })
        .collect();

    cheapest(scored.iter().copied().filter(|c| c.2 <= c.1))
        .or_else(|| cheapest(scored.iter().copied()))
}

fn cheapest(candidates: impl Iterator<Item = (usize, f64, f64)>) -> Option<usize> {
    candidates
        .min_by(|a, b| (a.1 + 2.0 * a.2).total_cmp(&(b.1 + 2.0 * b.2)))
        .map(|c| c.0)
}

/// Where `p` lies on `thumb`, as fractions of its width and height, clamped to the thumbnail.
pub fn anchor_in(thumb: &Thumb, p: (f64, f64)) -> (f64, f64) {
    let fraction =
        |at: f64, start: i32, len: i32| ((at - start as f64) / len.max(1) as f64).clamp(0.0, 1.0);
    (
        fraction(p.0, thumb.pos.0, thumb.size.0),
        fraction(p.1, thumb.pos.1, thumb.size.1),
    )
}

/// Whether `to` is at least `threshold` px away from `from`.
pub fn moved_past(from: (f64, f64), to: (f64, f64), threshold: f64) -> bool {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    dx * dx + dy * dy >= threshold * threshold
}

/// `thumb` moved so its `anchor` (see `anchor_in`) is under `p`.
pub fn dragged_thumb(thumb: Thumb, anchor: (f64, f64), p: (f64, f64)) -> Thumb {
    Thumb {
        pos: (
            (p.0 - anchor.0 * thumb.size.0 as f64).round() as i32,
            (p.1 - anchor.1 * thumb.size.1 as f64).round() as i32,
        ),
        ..thumb
    }
}

/// Where a window of real `size` goes when its thumbnail is dropped with the pointer at `p` on
/// `target`: the grabbed point stays under the pointer, and the window is pulled inside the
/// monitor as far as it fits.
pub fn drop_pos(anchor: (f64, f64), p: (f64, f64), size: Size, target: Rect) -> Pos {
    let pos = (
        (p.0 - anchor.0 * size.0 as f64).round() as i32,
        (p.1 - anchor.1 * size.1 as f64).round() as i32,
    );
    layout::fit_into(pos, size, target)
}

/// The squares of the workspace wall: one per workspace, in a row centered along the bottom of
/// `area`, `bottom_gap` px above its lower edge. Every square has the shape of a monitor of
/// `monitor` size and is `height` px tall, shrunk (all together) if the row would be wider than
/// 90% of `area`. Empty for no workspaces.
pub fn wall(
    count: usize,
    area: Rect,
    monitor: Size,
    height: i32,
    gap: i32,
    bottom_gap: i32,
) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let (mw, mh) = (monitor.0.max(1) as f64, monitor.1.max(1) as f64);
    let n = count as f64;
    let gaps = (count as i32 - 1) * gap;
    let mut h = height.max(1) as f64;
    let mut w = h * mw / mh;
    let room = area.2 as f64 * 0.9 - gaps as f64;
    if n * w > room {
        let shrink = (room / (n * w)).max(0.05);
        w *= shrink;
        h *= shrink;
    }
    let (w, h) = ((w.round() as i32).max(1), (h.round() as i32).max(1));
    let total = count as i32 * w + gaps;
    let x0 = area.0 + (area.2 - total) / 2;
    let y = area.1 + area.3 - bottom_gap - h;
    (0..count as i32)
        .map(|i| (x0 + i * (w + gap), y, w, h))
        .collect()
}

/// Where a window at `pos` with geometry `size` goes inside the wall square `cell`, which shows
/// the whole of the monitor at `monitor`: the monitor shrunk to the square's width.
pub fn wall_thumb(cell: Rect, monitor: Rect, pos: Pos, size: Size) -> Thumb {
    let scale = f64::from(cell.2) / f64::from(monitor.2.max(1));
    let at =
        |v: i32, origin: i32, start: i32| start + (f64::from(v - origin) * scale).round() as i32;
    Thumb {
        pos: (at(pos.0, monitor.0, cell.0), at(pos.1, monitor.1, cell.1)),
        size: (
            ((f64::from(size.0) * scale).round() as i32).max(1),
            ((f64::from(size.1) * scale).round() as i32).max(1),
        ),
        scale,
    }
}

/// The square of the wall `p` is in, if any.
pub fn wall_hit(cells: &[Rect], p: (f64, f64)) -> Option<usize> {
    cells.iter().position(|cell| layout::contains(*cell, p))
}

/// The next (or previous) index out of `len`, wrapping around.
pub fn cycle(len: usize, current: usize, backwards: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let current = current % len;
    if backwards {
        (current + len - 1) % len
    } else {
        (current + 1) % len
    }
}

/// How far along an animation of length `total` is after `elapsed`, 0.0 to 1.0.
pub fn progress(elapsed: Duration, total: Duration) -> f64 {
    if total.is_zero() {
        return 1.0;
    }
    (elapsed.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
}

/// Fast start, gentle stop.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// A CSS-style cubic Bézier easing with control points (`x1`, `y1`) and (`x2`, `y2`): the
/// value of the curve at time `t`, 0.0 to 1.0. `x1` and `x2` must be in 0.0 to 1.0, which keeps
/// the curve a function of time.
pub fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let at = |a: f64, b: f64, s: f64| {
        3.0 * (1.0 - s) * (1.0 - s) * s * a + 3.0 * (1.0 - s) * s * s * b + s * s * s
    };
    // Bisection for the curve parameter whose x is `t`: x grows with it, 24 halvings are far
    // finer than a pixel.
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, 0.5 * (lo + hi))
}

/// The curve of the overview opening and closing: a gentle start and a long, soft stop.
pub fn ease_overview(t: f64) -> f64 {
    cubic_bezier(0.2, 0.0, 0.0, 1.0, t)
}

pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Between where a window really is (`from`, normally scale 1.0) and its thumbnail (`to`).
/// `t` is 0.0 at the real window, 1.0 at the thumbnail.
pub fn lerp_thumb(from: Thumb, to: Thumb, t: f64) -> Thumb {
    let mix = |a: i32, b: i32| lerp(a as f64, b as f64, t).round() as i32;
    Thumb {
        pos: (mix(from.pos.0, to.pos.0), mix(from.pos.1, to.pos.1)),
        size: (mix(from.size.0, to.size.0), mix(from.size.1, to.size.1)),
        scale: lerp(from.scale, to.scale, t),
    }
}

/// [`lerp_thumb`] for a plain rectangle.
pub fn lerp_rect(from: Rect, to: Rect, t: f64) -> Rect {
    let mix = |a: i32, b: i32| lerp(a.into(), b.into(), t).round() as i32;
    (
        mix(from.0, to.0),
        mix(from.1, to.1),
        mix(from.2, to.2),
        mix(from.3, to.3),
    )
}

/// Thumbnails whose short side is under this get no app icon: it would cover them.
pub const BADGE_MIN_THUMB: i32 = 72;
/// Smallest and biggest side of an app icon badge, in pixels.
pub const BADGE_MIN: i32 = 32;
pub const BADGE_MAX: i32 = 80;

/// The thumbnails smaller than this (their short side) get no close button.
pub const CLOSE_MIN_THUMB: i32 = 72;
/// Smallest and largest side of a close button.
pub const CLOSE_MIN: i32 = 20;
pub const CLOSE_MAX: i32 = 32;

/// The square the close button covers on a thumbnail at `thumb`: in its top right corner, a
/// little in from both edges. `None` when the thumbnail is too small to carry one.
pub fn close_rect(thumb: Rect) -> Option<Rect> {
    let short = thumb.2.min(thumb.3);
    if short < CLOSE_MIN_THUMB {
        return None;
    }
    let side = ((f64::from(short) * 0.14).round() as i32).clamp(CLOSE_MIN, CLOSE_MAX);
    let inset = (side / 4).max(6);
    Some((
        thumb.0 + thumb.2 - side - inset,
        thumb.1 + inset,
        side,
        side,
    ))
}

/// The square the badge of an urgent window covers on a thumbnail at `thumb`: in its top left
/// corner, the same size and inset as the close button on the other side. `None` when the
/// thumbnail is too small to carry one.
pub fn urgent_rect(thumb: Rect) -> Option<Rect> {
    let (_, y, side, _) = close_rect(thumb)?;
    let inset = (side / 4).max(6);
    Some((thumb.0 + inset, y, side, side))
}

/// The square an app icon badge covers on a thumbnail at `thumb`: centred along the bottom
/// edge, a little above it. `None` when the thumbnail is too small to carry one.
pub fn badge_rect(thumb: Rect) -> Option<Rect> {
    let short = thumb.2.min(thumb.3);
    if short < BADGE_MIN_THUMB {
        return None;
    }
    let side = ((f64::from(short) * 0.28).round() as i32).clamp(BADGE_MIN, BADGE_MAX);
    let inset = (side / 4).max(6);
    Some((
        thumb.0 + (thumb.2 - side) / 2,
        thumb.1 + thumb.3 - side - inset,
        side,
        side,
    ))
}

#[cfg(test)]
mod arrange_tests {
    use super::*;

    #[test]
    fn two_wide_windows_sit_side_by_side() {
        // Slightly wider than the area, which used to tip the choice towards a single column.
        let thumbs = arrange(&[(1920, 1020), (1920, 1020)], (0, 0, 1477, 810), 24);
        assert_eq!(thumbs[0].pos.1, thumbs[1].pos.1);
        assert!(thumbs[0].pos.0 < thumbs[1].pos.0);
    }

    #[test]
    fn room_for_a_caption_only_costs_height_that_is_needed() {
        let sizes = [(1920, 1040), (1920, 1040)];
        let area = (0, 0, 1480, 810);
        // Side by side the width is what limits them, there is height to spare.
        let plain = arrange(&sizes, area, 24);
        let captioned = arrange_with(&sizes, &[(12, 60), (0, 60)], area, 24);
        assert_eq!(plain[0].size, captioned[0].size);
        // One alone is limited by the height, and stays clear of the room.
        let one = arrange_with(&sizes[..1], &[(12, 60)], area, 24)[0].rect();
        assert!(one.1 >= 12 && one.1 + one.3 <= 750);
    }

    #[test]
    fn a_stack_sticks_out_at_the_top_and_stops() {
        let front = (10, 100, 200, 120);
        assert_eq!(stack_rect(front, 0, 14), front);
        let (one, two) = (stack_rect(front, 1, 14), stack_rect(front, 2, 14));
        assert_eq!((one.1, two.1), (86, 72));
        assert!(two.0 > one.0 && one.0 > front.0);
        for (x, y, w, h) in [one, two] {
            assert!(x + w < 210 && y + h < 220);
        }
        assert_eq!(stack_rect(front, 7, 14), two);
    }

    #[test]
    fn a_container_without_a_name_is_its_apps() {
        let apps = ["Firefox", "kitty", "kitty", "kitty"].map(String::from);
        assert_eq!(app_list(&apps), "Firefox + 3 kitty");
        assert_eq!(app_list(&apps[..1]), "Firefox");
    }

    #[test]
    fn a_covering_window_leaves_no_gap() {
        for size in [(1920, 1080), (500, 1400), (300, 40)] {
            let thumb = cover(size, (0, 0, 320, 200));
            assert!(thumb.size.0 >= 320 && thumb.size.1 >= 200);
        }
    }
}
