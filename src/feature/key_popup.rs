//! The accent and emoji popups, drawn by the compositor itself.
//!
//! The key engine says when a held letter opens its accents or the emoji chord opens the grid
//! (`ShellEvent`), this file paints them. The accents are one row of cells above the text cursor
//! with a number under each letter and the chosen cell highlighted. The emoji are a grid under
//! a search line, with the name of the chosen one at the bottom. The picture is painted on the
//! CPU once per change, the same way the toasts in `osd.rs` are, and drawn as a memory buffer.
//! The CPU font cannot paint colour, so the emoji are the pictures of a bitmap emoji font
//! (`emoji_art.rs`), the plain text glyph stands in when there is no such font. A desktop shell
//! listening on the `keyboard` group still gets every event.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Transform};

use crate::feature::emoji_art::{blit, EmojiArt};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, smoothstep, text_width, Fonts, Picture, Pixel,
};
use crate::feature::outputs::output_rect;
use crate::primitives::key_types::{Caret, PopupItem, PopupKind, PopupView, ShellEvent};
use crate::primitives::layout::{contains, Rect};
use crate::primitives::theme::{self, mix};
use crate::render::elements::JffElement;

pub const CELL_W: i32 = 44;
pub const CELL_H: i32 = 58;
pub const PAD: i32 = 8;
/// Room on every side of the box, for the shadow.
pub(crate) const SHADOW: i32 = 20;
/// Between the text cursor and the box.
const GAP: i32 = 6;
const RADIUS: f32 = 12.0;
const SELECT_RADIUS: f32 = 8.0;
const GLYPH_PX: f32 = 24.0;
const LABEL_PX: f32 = 11.0;

/// The emoji grid: a search line, square cells, the name of the chosen one.
pub const EMOJI_CELL: i32 = 40;
pub const EMOJI_HEADER: i32 = 30;
pub const EMOJI_FOOTER: i32 = 26;
const SEARCH_PX: f32 = 14.0;

/// The list of a program: one entry on each row, more than these scroll.
pub const LIST_W: i32 = 420;
pub const LIST_ROW: i32 = 34;
pub const LIST_ROWS: usize = 8;
const LIST_PX: f32 = 15.0;
/// Where the text of a row starts, behind its number.
const LIST_INDENT: i32 = 34;

/// Where the box is on the desktop, kept from the last frame to tell what a click hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

struct Shown {
    kind: PopupKind,
    caret: Caret,
    view: PopupView,
    painted: Option<MemoryRenderBuffer>,
    area: Option<Area>,
}

/// The accent or emoji popup that is on screen, if any.
#[derive(Default)]
pub struct KeyPopup {
    shown: Option<Shown>,
    /// The colour pictures of the emoji, loaded when the grid is first painted.
    art: EmojiArt,
}

impl KeyPopup {
    /// Follows what the key engine told the shell. `fallback` is where the box goes when the text
    /// field never said where its cursor is.
    pub fn apply(&mut self, event: &ShellEvent, fallback: Option<Caret>) {
        match event {
            ShellEvent::Open { kind, caret, view } => {
                let caret = caret.or(fallback).unwrap_or(Caret {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                });
                self.shown = Some(Shown {
                    kind: *kind,
                    caret,
                    view: view.clone(),
                    painted: None,
                    area: None,
                });
            }
            ShellEvent::Update { kind, view } => {
                if let Some(shown) = self
                    .shown
                    .as_mut()
                    .filter(|s| s.kind == *kind && s.view != *view)
                {
                    shown.view = view.clone();
                    shown.painted = None;
                }
            }
            ShellEvent::Close { kind, .. } => {
                if self.shown.as_ref().is_some_and(|s| s.kind == *kind) {
                    self.shown = None;
                }
            }
            _ => {}
        }
    }

    pub fn is_open(&self) -> bool {
        self.shown.is_some()
    }

    /// Whether the desktop point `at` is on the box drawn in the last frame.
    pub fn contains(&self, at: Point<f64, Logical>) -> bool {
        self.shown
            .as_ref()
            .and_then(|shown| shown.area)
            .is_some_and(|area| {
                at.x >= f64::from(area.x)
                    && at.x < f64::from(area.x + area.width)
                    && at.y >= f64::from(area.y)
                    && at.y < f64::from(area.y + area.height)
            })
    }

    /// The cell under the desktop point `at`, counted from 0.
    pub fn cell_at(&self, at: Point<f64, Logical>) -> Option<usize> {
        let shown = self.shown.as_ref()?;
        let (area, count) = (shown.area?, shown.view.items.len());
        match shown.kind {
            PopupKind::Accent => cell_index(area, count, at.x, at.y),
            PopupKind::Emoji => emoji_cell_index(area, count, shown.view.columns, at.x, at.y),
            PopupKind::Suggest => {
                suggest_cell_index(area, &suggest_widths(&shown.view.items), at.x, at.y)
            }
            PopupKind::List => {
                list_cell_index(area, count, shown.view.selected as usize, at.x, at.y)
            }
        }
    }

    /// Draws the box when the text cursor is on `output`.
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        fonts: Option<&Fonts>,
        out: &mut Vec<JffElement>,
    ) {
        let Some(shown) = self.shown.as_mut() else {
            return;
        };
        // font still loading
        let Some(fonts) = fonts else {
            return;
        };
        let count = shown.view.items.len();
        let monitor = output_rect(output);
        let caret_at = (f64::from(shown.caret.x), f64::from(shown.caret.y));
        let emoji = matches!(shown.kind, PopupKind::Emoji);
        let suggest = matches!(shown.kind, PopupKind::Suggest);
        let list = matches!(shown.kind, PopupKind::List);
        // A search that found no emoji still shows its box, to say so.
        if (count == 0 && !emoji) || !contains(monitor, caret_at) {
            return;
        }
        let size = if emoji {
            emoji_box_size(count, shown.view.columns)
        } else if suggest {
            suggest_box_size(&suggest_widths(&shown.view.items))
        } else if list {
            list_box_size(count)
        } else {
            box_size(count)
        };
        let (x, y) = place(shown.caret, size, monitor);
        shown.area = Some(Area {
            x,
            y,
            width: size.0,
            height: size.1,
        });
        let buffer = shown.painted.get_or_insert_with(|| {
            let picture = if emoji {
                paint_emoji(fonts, &shown.view, &mut self.art)
            } else if suggest {
                paint_suggest(fonts, &shown.view)
            } else if list {
                paint_list(fonts, &shown.view)
            } else {
                paint(fonts, &shown.view)
            };
            MemoryRenderBuffer::from_slice(
                &picture.rgba,
                Fourcc::Abgr8888,
                (picture.width, picture.height),
                1,
                Transform::Normal,
                None,
            )
        });
        let loc: Point<f64, Physical> = (
            f64::from(x - SHADOW - monitor.0),
            f64::from(y - SHADOW - monitor.1),
        )
            .into();
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            loc,
            buffer,
            Some(1.0),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::Memory(element)),
            Err(err) => tracing::warn!("error drawing the key popup: {err:?}"),
        }
    }
}

/// Width and height of the box that holds `count` cells.
pub fn box_size(count: usize) -> (i32, i32) {
    (count as i32 * CELL_W + 2 * PAD, CELL_H + 2 * PAD)
}

/// Top-left corner of a box of `size` on the desktop: above the text cursor, below it when
/// there is no room above, and inside `monitor`.
pub fn place(caret: Caret, size: (i32, i32), monitor: Rect) -> (i32, i32) {
    let (mx, my, mw, mh) = monitor;
    let above = caret.y - GAP - size.1;
    let y = if above >= my {
        above
    } else {
        caret.y + caret.h + GAP
    };
    let x = caret.x.min(mx + mw - size.0).max(mx);
    (x, y.min(my + mh - size.1).max(my))
}

/// The cell of `count` that the desktop point (`x`, `y`) is on, for a box at `area`.
pub fn cell_index(area: Area, count: usize, x: f64, y: f64) -> Option<usize> {
    let (rel_x, rel_y) = (x - f64::from(area.x + PAD), y - f64::from(area.y + PAD));
    if rel_x < 0.0 || rel_y < 0.0 || rel_y >= f64::from(CELL_H) {
        return None;
    }
    let index = (rel_x / f64::from(CELL_W)) as usize;
    (index < count).then_some(index)
}

/// A canvas for a box of `width` x `height` with its shadow, the box painted in. Returns the
/// canvas and its own width and height, which are the box's plus the room for the shadow.
pub(crate) fn new_canvas(width: i32, height: i32) -> (Vec<Pixel>, i32, i32) {
    let theme = theme::colors();
    let (cw, ch) = (width + 2 * SHADOW, height + 2 * SHADOW);
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (cw * ch) as usize];

    let (half_w, half_h) = (width as f32 / 2.0, height as f32 / 2.0);
    let (cx, cy) = (SHADOW as f32 + half_w, SHADOW as f32 + half_h);
    for py in 0..ch {
        for px in 0..cw {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let pixel = &mut canvas[(py * cw + px) as usize];
            let shadow_d = sd_round_box(fx, fy - 3.0, cx, cy, half_w, half_h, RADIUS);
            over(
                pixel,
                [0.0; 3],
                0.45 * (1.0 - smoothstep(-4.0, 14.0, shadow_d)),
            );
            let d = sd_round_box(fx, fy, cx, cy, half_w, half_h, RADIUS);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(pixel, theme.surface, cover);
                let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.08);
            }
        }
    }
    (canvas, cw, ch)
}

/// The highlight of the chosen cell: the rectangle `w` x `h` with its corner at (`left`, `top`).
fn paint_selection(canvas: &mut [Pixel], cw: i32, left: i32, top: i32, w: i32, h: i32) {
    let theme = theme::colors();
    let (sx, sy) = (left as f32 + w as f32 / 2.0, top as f32 + h as f32 / 2.0);
    for py in top..top + h {
        for px in left..left + w {
            let d = sd_round_box(
                px as f32 + 0.5,
                py as f32 + 0.5,
                sx,
                sy,
                w as f32 / 2.0 - 2.0,
                h as f32 / 2.0 - 2.0,
                SELECT_RADIUS,
            );
            over(
                &mut canvas[(py * cw + px) as usize],
                mix(theme.surface, theme.accent, 0.45),
                (0.5 - d).clamp(0.0, 1.0),
            );
        }
    }
}

pub(crate) fn to_picture(canvas: &[Pixel], cw: i32, ch: i32) -> Picture {
    let mut rgba = Vec::with_capacity(canvas.len() * 4);
    for p in canvas {
        for c in p {
            rgba.push((c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
    }
    Picture {
        rgba,
        width: cw,
        height: ch,
    }
}

fn paint(fonts: &Fonts, view: &PopupView) -> Picture {
    let theme = theme::colors();
    let count = view.items.len();
    let (width, height) = box_size(count);
    let (mut canvas, cw, ch) = new_canvas(width, height);

    let top = SHADOW + PAD;
    let left_of = |index: usize| SHADOW + PAD + index as i32 * CELL_W;
    let selected = view.selected as usize;
    if selected < count {
        paint_selection(&mut canvas, cw, left_of(selected), top, CELL_W, CELL_H);
    }

    for (index, item) in view.items.iter().enumerate() {
        let left = left_of(index) as f32;
        let glyph_w = text_width(&fonts.medium, &item.text, GLYPH_PX);
        let base = top as f32 + 22.0 + half_line(&fonts.medium, GLYPH_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.medium,
            &item.text,
            GLYPH_PX,
            left + (CELL_W as f32 - glyph_w) / 2.0,
            base,
            theme.text,
        );
        let label = (index + 1).to_string();
        let label_w = text_width(&fonts.regular, &label, LABEL_PX);
        let base = (top + CELL_H) as f32 - 12.0 + half_line(&fonts.regular, LABEL_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            &label,
            LABEL_PX,
            left + (CELL_W as f32 - label_w) / 2.0,
            base,
            if index == selected {
                theme.text
            } else {
                theme.text_dim
            },
        );
    }

    to_picture(&canvas, cw, ch)
}

/// Suggestions are words, so their cells are as wide as the word, within these limits.
const SUGGEST_MIN_W: i32 = 56;
const SUGGEST_MAX_W: i32 = 240;
const SUGGEST_CHAR_W: i32 = 10;
const SUGGEST_PX: f32 = 18.0;

/// The width of each cell of a suggestion row. Counted from the characters, not measured, so a
/// click can be placed without the font.
pub fn suggest_widths(items: &[PopupItem]) -> Vec<i32> {
    items
        .iter()
        .map(|item| {
            let chars = item.text.chars().count() as i32;
            (chars * SUGGEST_CHAR_W + 28).clamp(SUGGEST_MIN_W, SUGGEST_MAX_W)
        })
        .collect()
}

/// Width and height of the box that holds cells of `widths`.
pub fn suggest_box_size(widths: &[i32]) -> (i32, i32) {
    (widths.iter().sum::<i32>() + 2 * PAD, CELL_H + 2 * PAD)
}

/// The suggestion of `widths` that the desktop point (`x`, `y`) is on, for a box at `area`.
pub fn suggest_cell_index(area: Area, widths: &[i32], x: f64, y: f64) -> Option<usize> {
    let (rel_x, rel_y) = (x - f64::from(area.x + PAD), y - f64::from(area.y + PAD));
    if rel_x < 0.0 || rel_y < 0.0 || rel_y >= f64::from(CELL_H) {
        return None;
    }
    let mut edge = 0.0;
    widths.iter().position(|w| {
        edge += f64::from(*w);
        rel_x < edge
    })
}

fn paint_suggest(fonts: &Fonts, view: &PopupView) -> Picture {
    let theme = theme::colors();
    let widths = suggest_widths(&view.items);
    let (width, height) = suggest_box_size(&widths);
    let (mut canvas, cw, ch) = new_canvas(width, height);

    let top = SHADOW + PAD;
    let mut lefts = Vec::with_capacity(widths.len());
    let mut edge = SHADOW + PAD;
    for w in &widths {
        lefts.push(edge);
        edge += w;
    }
    let selected = view.selected as usize;
    if selected < widths.len() {
        paint_selection(
            &mut canvas,
            cw,
            lefts[selected],
            top,
            widths[selected],
            CELL_H,
        );
    }

    for (index, item) in view.items.iter().enumerate() {
        let (left, cell_w) = (lefts[index] as f32, widths[index] as f32);
        let text = elide(&item.text, cell_w - 16.0, |t| {
            text_width(&fonts.medium, t, SUGGEST_PX)
        });
        let text_w = text_width(&fonts.medium, &text, SUGGEST_PX);
        let base = top as f32 + 22.0 + half_line(&fonts.medium, SUGGEST_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.medium,
            &text,
            SUGGEST_PX,
            left + (cell_w - text_w) / 2.0,
            base,
            theme.text,
        );
        let label = if view.base == "alt" {
            format!("Alt+{}", index + 1)
        } else {
            (index + 1).to_string()
        };
        let label_w = text_width(&fonts.regular, &label, LABEL_PX);
        let base = (top + CELL_H) as f32 - 12.0 + half_line(&fonts.regular, LABEL_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            &label,
            LABEL_PX,
            left + (cell_w - label_w) / 2.0,
            base,
            if index == selected {
                theme.text
            } else {
                theme.text_dim
            },
        );
    }

    to_picture(&canvas, cw, ch)
}

/// Width and height of the box of a list of `count` entries.
pub fn list_box_size(count: usize) -> (i32, i32) {
    (LIST_W, count.min(LIST_ROWS) as i32 * LIST_ROW + 2 * PAD)
}

/// The entries on screen: `selected` in the middle, where there is room.
pub fn list_rows(count: usize, selected: usize) -> std::ops::Range<usize> {
    let shown = count.min(LIST_ROWS);
    let first = selected.saturating_sub(LIST_ROWS / 2).min(count - shown);
    first..first + shown
}

/// The entry that the desktop point (`x`, `y`) is on, for a box at `area`.
pub fn list_cell_index(area: Area, count: usize, selected: usize, x: f64, y: f64) -> Option<usize> {
    let (rel_x, rel_y) = (x - f64::from(area.x + PAD), y - f64::from(area.y + PAD));
    if rel_x < 0.0 || rel_y < 0.0 || rel_x >= f64::from(LIST_W - 2 * PAD) {
        return None;
    }
    list_rows(count, selected).nth((rel_y / f64::from(LIST_ROW)) as usize)
}

fn paint_list(fonts: &Fonts, view: &PopupView) -> Picture {
    let theme = theme::colors();
    let count = view.items.len();
    let (width, height) = list_box_size(count);
    let (mut canvas, cw, ch) = new_canvas(width, height);
    let left = SHADOW + PAD;
    let selected = view.selected as usize;
    for (row, index) in list_rows(count, selected).enumerate() {
        let top = SHADOW + PAD + row as i32 * LIST_ROW;
        let middle = (top + LIST_ROW / 2) as f32;
        if index == selected {
            paint_selection(&mut canvas, cw, left, top, LIST_W - 2 * PAD, LIST_ROW);
        }
        let number = (index + 1).to_string();
        let number_w = text_width(&fonts.regular, &number, LABEL_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            &number,
            LABEL_PX,
            left as f32 + (LIST_INDENT as f32 - number_w) / 2.0,
            middle + half_line(&fonts.regular, LABEL_PX),
            if index == selected {
                theme.text
            } else {
                theme.text_dim
            },
        );
        let room = (LIST_W - 2 * PAD - LIST_INDENT - 12) as f32;
        let text = elide(&view.items[index].text, room, |t| {
            text_width(&fonts.medium, t, LIST_PX)
        });
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.medium,
            &text,
            LIST_PX,
            (left + LIST_INDENT) as f32,
            middle + half_line(&fonts.medium, LIST_PX),
            theme.text,
        );
    }
    to_picture(&canvas, cw, ch)
}

/// Width and height of the emoji box for `count` results in `columns` columns. It is as wide as
/// the columns even with fewer results, so it does not jump about as the search narrows.
pub fn emoji_box_size(count: usize, columns: u32) -> (i32, i32) {
    let columns = columns.max(1) as i32;
    let rows = ((count as i32 + columns - 1) / columns).max(1);
    (
        columns * EMOJI_CELL + 2 * PAD,
        EMOJI_HEADER + rows * EMOJI_CELL + EMOJI_FOOTER + 2 * PAD,
    )
}

/// The emoji of `count` that the desktop point (`x`, `y`) is on, for a box at `area`.
pub fn emoji_cell_index(area: Area, count: usize, columns: u32, x: f64, y: f64) -> Option<usize> {
    let columns = columns.max(1) as usize;
    let rel_x = x - f64::from(area.x + PAD);
    let rel_y = y - f64::from(area.y + PAD + EMOJI_HEADER);
    if rel_x < 0.0 || rel_y < 0.0 {
        return None;
    }
    let (col, row) = (
        (rel_x / f64::from(EMOJI_CELL)) as usize,
        (rel_y / f64::from(EMOJI_CELL)) as usize,
    );
    if col >= columns {
        return None;
    }
    let index = row * columns + col;
    (index < count).then_some(index)
}

fn paint_emoji(fonts: &Fonts, view: &PopupView, art: &mut EmojiArt) -> Picture {
    let theme = theme::colors();
    let count = view.items.len();
    let columns = view.columns.max(1) as usize;
    let rows = ((count + columns - 1) / columns).max(1) as i32;
    let grid_w = columns as i32 * EMOJI_CELL;
    let (width, height) = emoji_box_size(count, view.columns);
    let (mut canvas, cw, ch) = new_canvas(width, height);
    let (left0, top0) = (SHADOW + PAD, SHADOW + PAD);
    let grid_top = top0 + EMOJI_HEADER;

    // The search line, and a hairline under it.
    let (line, color) = if view.query.is_empty() {
        ("Type to search".to_owned(), theme.text_dim)
    } else {
        (view.query.clone(), theme.text)
    };
    let line = elide(&line, (grid_w - 12) as f32, |s| {
        text_width(&fonts.regular, s, SEARCH_PX)
    });
    let base = top0 as f32 + EMOJI_HEADER as f32 / 2.0 - 1.0 + half_line(&fonts.regular, SEARCH_PX);
    draw_text(
        &mut canvas,
        cw,
        ch,
        &fonts.regular,
        &line,
        SEARCH_PX,
        (left0 + 6) as f32,
        base,
        color,
    );
    let rule = grid_top - 3;
    for px in left0..left0 + grid_w {
        over(&mut canvas[(rule * cw + px) as usize], [1.0; 3], 0.08);
    }

    let selected = view.selected as usize;
    if selected < count {
        let (row, col) = ((selected / columns) as i32, (selected % columns) as i32);
        paint_selection(
            &mut canvas,
            cw,
            left0 + col * EMOJI_CELL,
            grid_top + row * EMOJI_CELL,
            EMOJI_CELL,
            EMOJI_CELL,
        );
    }

    for (index, item) in view.items.iter().enumerate() {
        let (row, col) = ((index / columns) as i32, (index % columns) as i32);
        let (left, top) = (left0 + col * EMOJI_CELL, grid_top + row * EMOJI_CELL);
        if let Some(glyph) = art.glyph(&item.text) {
            let inset = (EMOJI_CELL - glyph.side) / 2;
            blit(&mut canvas, cw, ch, glyph, left + inset, top + inset);
        } else {
            // No colour font, or it lacks this one: the plain glyph.
            let glyph_w = text_width(&fonts.medium, &item.text, GLYPH_PX);
            let base = top as f32 + EMOJI_CELL as f32 / 2.0 + half_line(&fonts.medium, GLYPH_PX);
            draw_text(
                &mut canvas,
                cw,
                ch,
                &fonts.medium,
                &item.text,
                GLYPH_PX,
                left as f32 + (EMOJI_CELL as f32 - glyph_w) / 2.0,
                base,
                theme.text,
            );
        }
    }

    if count == 0 {
        let message = "No emoji found";
        let message_w = text_width(&fonts.regular, message, SEARCH_PX);
        let base = grid_top as f32 + EMOJI_CELL as f32 / 2.0 + half_line(&fonts.regular, SEARCH_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            message,
            SEARCH_PX,
            left0 as f32 + (grid_w as f32 - message_w) / 2.0,
            base,
            theme.text_dim,
        );
    }

    // The name of the chosen one.
    if let Some(item) = view.items.get(selected) {
        let name = elide(&item.name, (grid_w - 12) as f32, |s| {
            text_width(&fonts.regular, s, LABEL_PX)
        });
        let base = (grid_top + rows * EMOJI_CELL) as f32
            + EMOJI_FOOTER as f32 / 2.0
            + half_line(&fonts.regular, LABEL_PX);
        draw_text(
            &mut canvas,
            cw,
            ch,
            &fonts.regular,
            &name,
            LABEL_PX,
            (left0 + 6) as f32,
            base,
            theme.text_dim,
        );
    }

    to_picture(&canvas, cw, ch)
}
