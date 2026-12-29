//! What the overview's search looks like: a search box and, below the windows, a grid of
//! matching apps, an icon over a name per tile, like GNOME Shell's app grid.
//!
//! Both are painted on the CPU into a picture, the same way the toasts in `osd.rs` are, and
//! drawn as memory buffers. The caller only paints again when the text, the results or the
//! selection change. Without a font (still loading, or not found) the shapes are painted and
//! the text is skipped.
//!
//! An app with no drawable icon gets a round badge with the first letter of its name instead.

use std::sync::Arc;

use crate::feature::app_icons::{Icon, ICON_PX};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, smoothstep, text_width, Fonts, Picture, Pixel,
    SHADOW,
};
use crate::primitives::i18n::tr;
use crate::primitives::theme::{self, with_alpha, DARK, LIGHT};

/// Width of the search box and the list, as long as the monitor is wide enough.
pub const BOX_WIDTH: i32 = 520;
pub const BOX_HEIGHT: i32 = 52;
/// Size of one tile of the app grid.
pub const TILE_W: i32 = 132;
pub const TILE_H: i32 = 120;
/// Padding around the tiles, inside the panel.
pub const LIST_PAD: i32 = 10;
/// Most tiles in a row.
const MAX_COLUMNS: i32 = 4;
/// Space between the search box and whatever sits under it.
pub const GAP: i32 = 12;
/// Distance from the top of the usable area to the search box.
pub const TOP_OFFSET: i32 = 8;

const QUERY_PX: f32 = 18.0;
const NAME_PX: f32 = 13.5;
const INITIAL_PX: f32 = 26.0;
pub const BOX_RADIUS: i32 = BOX_HEIGHT / 2;
const LIST_RADIUS: i32 = 26;
const TILE_RADIUS: i32 = 16;
/// Space from the top of a tile to its icon.
const ICON_TOP: i32 = 12;
/// From the bottom of a tile to the middle of the dot of an open app.
const OPEN_DOT: i32 = 10;

/// How much of the fill's opacity a translucent panel keeps.
const TRANSLUCENT_FILL: f32 = 0.45;
const BADGES: [[f32; 3]; 6] = [
    [0.26, 0.46, 0.80],
    [0.30, 0.64, 0.46],
    [0.78, 0.50, 0.22],
    [0.66, 0.38, 0.74],
    [0.80, 0.34, 0.40],
    [0.24, 0.62, 0.68],
];

/// The colours the user chose for the search box and the app list (`search-background-color`
/// and `search-font-color` in `overview { … }`). `None` keeps the built-in one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Colors {
    /// Fill of the box and of the list, straight alpha.
    pub background: Option<[f32; 4]>,
    /// Colour of the text, the caret and the app names. Its alpha mixes it with the fill.
    pub font: Option<[f32; 4]>,
}

impl Colors {
    /// The fill's colour and opacity. Built in, the box lets what is behind show through when
    /// `translucent` and the list is opaque, a colour of the user's is as opaque as its alpha.
    fn fill(self, translucent: bool) -> ([f32; 3], f32) {
        let theme = theme::colors();
        match self.background {
            Some([r, g, b, a]) => ([r, g, b], a),
            None => (
                theme.surface,
                if translucent { TRANSLUCENT_FILL } else { 1.0 },
            ),
        }
    }

    /// The colour of the text, mixed with the fill by its alpha.
    fn text(self) -> [f32; 3] {
        let theme = theme::colors();
        match self.font {
            Some([r, g, b, a]) => mix(self.fill(false).0, [r, g, b], a),
            None => theme.text,
        }
    }

    /// The hint, the placeholder and the magnifier: the text's colour, half faded into the fill.
    fn hint(self) -> [f32; 3] {
        let theme = theme::colors();
        match self.font {
            Some(_) => mix(self.fill(false).0, self.text(), 0.55),
            None => mix(theme.surface, theme.text, 0.5),
        }
    }

    /// What goes into the key of a painted picture, so a change of colour paints it again.
    pub fn key(self) -> [u32; 8] {
        let theme = theme::colors();
        // The alpha tells a built-in colour from the same one of the user.
        let [a, b, c, d] = self.background.unwrap_or(with_alpha(theme.surface, -1.0));
        let [e, f, g, h] = self.font.unwrap_or(with_alpha(theme.text, -1.0));
        [a, b, c, d, e, f, g, h].map(f32::to_bits)
    }
}

/// `from` moved `t` of the way to `to`.
fn mix(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * t.clamp(0.0, 1.0))
}

/// Width of the picture for something `width` wide: room for the shadow on both sides.
pub fn picture_width(width: i32) -> i32 {
    width + 2 * SHADOW
}

/// Tiles per row for `count` apps in a panel at most `max_width` wide.
pub fn columns(count: usize, max_width: i32) -> i32 {
    let fit = ((max_width - 2 * LIST_PAD) / TILE_W).clamp(1, MAX_COLUMNS);
    (count as i32).clamp(1, fit)
}

/// Tiles per row in a panel `width` wide (as made by [`grid_size`]).
pub fn columns_for_width(width: i32) -> i32 {
    ((width - 2 * LIST_PAD) / TILE_W).max(1)
}

/// Width and height of the panel for `count` apps, at most `max_width` wide. `(0, 0)` for none.
pub fn grid_size(count: usize, max_width: i32) -> (i32, i32) {
    if count == 0 {
        return (0, 0);
    }
    let cols = columns(count, max_width);
    let rows = (count as i32 + cols - 1) / cols;
    (cols * TILE_W + 2 * LIST_PAD, rows * TILE_H + 2 * LIST_PAD)
}

/// The tile under (`x`, `y`), measured from the panel's top-left, in a panel `width` wide with
/// `count` tiles.
pub fn tile_at(x: i32, y: i32, width: i32, count: usize) -> Option<usize> {
    let (x, y) = (x - LIST_PAD, y - LIST_PAD);
    let cols = columns_for_width(width);
    if x < 0 || y < 0 || x >= cols * TILE_W {
        return None;
    }
    let index = (y / TILE_H * cols + x / TILE_W) as usize;
    (index < count).then_some(index)
}

/// One tile of the app grid.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub name: String,
    /// The generic name ("Web Browser"). Not drawn - only tells tiles apart.
    pub detail: String,
    /// The app's icon, `None` for the lettered badge.
    pub icon: Option<Arc<Icon>>,
    /// It has a window open.
    pub open: bool,
}

fn new_canvas(width: i32, height: i32) -> (Vec<Pixel>, i32, i32) {
    let (cw, ch) = (picture_width(width), height + 2 * SHADOW);
    (vec![[0.0; 4]; (cw * ch) as usize], cw, ch)
}

fn into_picture(canvas: Vec<Pixel>, width: i32, height: i32) -> Picture {
    let mut rgba = Vec::with_capacity(canvas.len() * 4);
    for pixel in &canvas {
        for channel in pixel {
            rgba.push((channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
    }
    Picture {
        rgba,
        width,
        height,
    }
}

/// A rounded panel `width` x `height` with a soft shadow and a faint rim, at the canvas's
/// shadow margin. `translucent` lets what is behind show through the fill, and keeps the
/// shadow outside the panel.
#[allow(clippy::too_many_arguments)]
fn panel(
    canvas: &mut [Pixel],
    cw: i32,
    ch: i32,
    width: i32,
    height: i32,
    radius: i32,
    translucent: bool,
    colors: Colors,
) {
    let (fill, fill_alpha) = colors.fill(translucent);
    // A fill that lets the background through must not show the shadow under it.
    let see_through = translucent || fill_alpha < 1.0;
    let (half_w, half_h, radius) = (width as f32 / 2.0, height as f32 / 2.0, radius as f32);
    for py in 0..ch {
        for px in 0..cw {
            let fx = px as f32 + 0.5 - SHADOW as f32;
            let fy = py as f32 + 0.5 - SHADOW as f32;
            let pixel = &mut canvas[(py * cw + px) as usize];
            let shadow = sd_round_box(fx, fy - 4.0, half_w, half_h, half_w, half_h, radius);
            let d = sd_round_box(fx, fy, half_w, half_h, half_w, half_h, radius);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let hidden = if see_through { cover } else { 0.0 };
            over(
                pixel,
                [0.0; 3],
                0.5 * (1.0 - smoothstep(-6.0, 18.0, shadow)) * (1.0 - hidden),
            );
            if cover > 0.0 {
                over(pixel, fill, cover * fill_alpha);
                let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.08);
            }
        }
    }
}

/// A rounded rectangle at (`x`, `y`) of the canvas, blended over what's there.
#[allow(clippy::too_many_arguments)]
fn round_rect(
    canvas: &mut [Pixel],
    cw: i32,
    ch: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    radius: i32,
    color: [f32; 3],
    alpha: f32,
) {
    let (half_w, half_h) = (width as f32 / 2.0, height as f32 / 2.0);
    for py in (y - 1).max(0)..(y + height + 1).min(ch) {
        for px in (x - 1).max(0)..(x + width + 1).min(cw) {
            let fx = px as f32 + 0.5 - x as f32;
            let fy = py as f32 + 0.5 - y as f32;
            let d = sd_round_box(fx, fy, half_w, half_h, half_w, half_h, radius as f32);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(&mut canvas[(py * cw + px) as usize], color, cover * alpha);
            }
        }
    }
}

/// A filled circle centred on (`cx`, `cy`).
fn disc(canvas: &mut [Pixel], cw: i32, ch: i32, cx: f32, cy: f32, radius: f32, color: [f32; 3]) {
    let reach = radius.ceil() as i32 + 1;
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let px = (cx as i32 + dx).clamp(0, cw - 1);
            let py = (cy as i32 + dy).clamp(0, ch - 1);
            let (fx, fy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let d = (fx * fx + fy * fy).sqrt() - radius;
            over(
                &mut canvas[(py * cw + px) as usize],
                color,
                (0.5 - d).clamp(0.0, 1.0),
            );
        }
    }
}

/// `icon` with its top-left corner at (`x`, `y`) of the canvas, blended over what's there.
fn blit_icon(canvas: &mut [Pixel], cw: i32, ch: i32, x: i32, y: i32, icon: &Icon) {
    let side = ICON_PX;
    for iy in 0..side {
        for ix in 0..side {
            let (px, py) = (x + ix, y + iy);
            if px < 0 || py < 0 || px >= cw || py >= ch {
                continue;
            }
            let i = ((iy * side + ix) * 4) as usize;
            let Some(chunk) = icon.rgba.get(i..i + 4) else {
                continue;
            };
            let alpha = chunk[3] as f32 / 255.0;
            if alpha <= 0.0 {
                continue;
            }
            let rgb = [
                chunk[0] as f32 / 255.0,
                chunk[1] as f32 / 255.0,
                chunk[2] as f32 / 255.0,
            ];
            over(&mut canvas[(py * cw + px) as usize], rgb, alpha);
        }
    }
}

fn distance_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let length2 = abx * abx + aby * aby;
    let t = if length2 == 0.0 {
        0.0
    } else {
        (((px - a.0) * abx + (py - a.1) * aby) / length2).clamp(0.0, 1.0)
    };
    let (qx, qy) = (a.0 + t * abx, a.1 + t * aby);
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

/// A magnifying glass centred on (`cx`, `cy`), about 18 px across.
fn magnifier(canvas: &mut [Pixel], cw: i32, ch: i32, cx: f32, cy: f32, color: [f32; 3]) {
    let (lens_x, lens_y, lens_r) = (cx - 2.0, cy - 2.0, 6.5f32);
    let (from, to) = ((cx + 2.6, cy + 2.6), (cx + 8.0, cy + 8.0));
    for dy in -12..=12 {
        for dx in -12..=12 {
            let px = (cx as i32 + dx).clamp(0, cw - 1);
            let py = (cy as i32 + dy).clamp(0, ch - 1);
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let ring =
                (((fx - lens_x).powi(2) + (fy - lens_y).powi(2)).sqrt() - lens_r).abs() - 1.0;
            let handle = distance_to_segment(fx, fy, from, to) - 1.2;
            let d = ring.min(handle);
            over(
                &mut canvas[(py * cw + px) as usize],
                color,
                (0.5 - d).clamp(0.0, 1.0),
            );
        }
    }
}

/// `text` shortened from the left, with a leading `…`, until it fits in `max`: what's being
/// typed is at the end, so that's the part to keep.
fn keep_tail(text: &str, max: f32, width: impl Fn(&str) -> f32) -> String {
    if width(text) <= max {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    for skip in 1..chars.len() {
        let tail: String = chars[skip..].iter().collect();
        let candidate = format!("…{}", tail.trim_start());
        if width(&candidate) <= max {
            return candidate;
        }
    }
    "…".to_owned()
}

/// The search box with `query` in it, or a hint when it's empty. `width` is the box itself,
/// the picture is wider by the shadow.
pub fn paint_box(
    fonts: Option<&Fonts>,
    query: &str,
    width: i32,
    translucent: bool,
    colors: Colors,
) -> Picture {
    let (text, hint) = (colors.text(), colors.hint());
    let (mut canvas, cw, ch) = new_canvas(width, BOX_HEIGHT);
    panel(
        &mut canvas,
        cw,
        ch,
        width,
        BOX_HEIGHT,
        BOX_RADIUS,
        translucent,
        colors,
    );

    let middle = SHADOW as f32 + BOX_HEIGHT as f32 / 2.0;
    let glass_x = (SHADOW + 26) as f32;
    magnifier(&mut canvas, cw, ch, glass_x, middle, hint);

    if let Some(f) = fonts {
        let left = glass_x + 22.0;
        let room = (width - 26 - 22 - 24) as f32;
        let base = middle + half_line(&f.regular, QUERY_PX);
        if query.is_empty() {
            draw_text(
                &mut canvas,
                cw,
                ch,
                &f.regular,
                tr("Type to search"),
                QUERY_PX,
                left + 4.0,
                base,
                hint,
            );
            round_rect(
                &mut canvas,
                cw,
                ch,
                left as i32,
                middle as i32 - 10,
                2,
                20,
                1,
                text,
                0.9,
            );
        } else {
            let shown = keep_tail(query, room, |s| text_width(&f.regular, s, QUERY_PX));
            draw_text(
                &mut canvas,
                cw,
                ch,
                &f.regular,
                &shown,
                QUERY_PX,
                left,
                base,
                text,
            );
            let end = left + text_width(&f.regular, &shown, QUERY_PX);
            round_rect(
                &mut canvas,
                cw,
                ch,
                end as i32 + 1,
                middle as i32 - 10,
                2,
                20,
                1,
                text,
                0.9,
            );
        }
    }
    into_picture(canvas, cw, ch)
}

/// The grid of apps, `selected` highlighted. `width` is the panel's own width, which decides
/// how many tiles go in a row (see [`grid_size`]).
pub fn paint_list(
    fonts: Option<&Fonts>,
    rows: &[Row],
    selected: Option<usize>,
    width: i32,
    colors: Colors,
) -> Picture {
    let theme = theme::colors();
    let text = colors.text();
    let cols = columns_for_width(width) as usize;
    let lines = rows.len().div_ceil(cols.max(1)) as i32;
    let height = if rows.is_empty() {
        0
    } else {
        lines * TILE_H + 2 * LIST_PAD
    };
    let (mut canvas, cw, ch) = new_canvas(width, height);
    panel(
        &mut canvas,
        cw,
        ch,
        width,
        height,
        LIST_RADIUS,
        false,
        colors,
    );

    for (i, row) in rows.iter().enumerate() {
        let left = SHADOW + LIST_PAD + (i % cols) as i32 * TILE_W;
        let top = SHADOW + LIST_PAD + (i / cols) as i32 * TILE_H;
        if selected == Some(i) {
            round_rect(
                &mut canvas,
                cw,
                ch,
                left + 2,
                top + 2,
                TILE_W - 4,
                TILE_H - 4,
                TILE_RADIUS,
                theme.accent,
                0.32,
            );
        }
        let center_x = left as f32 + TILE_W as f32 / 2.0;
        let icon_top = top + ICON_TOP;
        let icon_middle = icon_top as f32 + ICON_PX as f32 / 2.0;
        if let Some(icon) = &row.icon {
            blit_icon(
                &mut canvas,
                cw,
                ch,
                center_x as i32 - ICON_PX / 2,
                icon_top,
                icon,
            );
        } else {
            let color = BADGES[row.name.chars().map(|c| c as usize).sum::<usize>() % BADGES.len()];
            disc(
                &mut canvas,
                cw,
                ch,
                center_x,
                icon_middle,
                ICON_PX as f32 / 2.0,
                color,
            );
            if let Some(f) = fonts {
                if let Some(initial) = row.name.chars().find(|c| c.is_alphanumeric()) {
                    let initial = initial.to_uppercase().to_string();
                    let w = text_width(&f.medium, &initial, INITIAL_PX);
                    draw_text(
                        &mut canvas,
                        cw,
                        ch,
                        &f.medium,
                        &initial,
                        INITIAL_PX,
                        center_x - w / 2.0,
                        icon_middle + half_line(&f.medium, INITIAL_PX),
                        [1.0; 3],
                    );
                }
            }
        }

        if row.open {
            let y = (top + TILE_H - OPEN_DOT) as f32;
            disc(&mut canvas, cw, ch, center_x, y, 3.0, theme.accent);
        }
        let Some(f) = fonts else {
            continue;
        };
        let room = (TILE_W - 16) as f32;
        let name =
            crate::feature::osd::elide(&row.name, room, |s| text_width(&f.medium, s, NAME_PX));
        let w = text_width(&f.medium, &name, NAME_PX);
        let label_middle = (icon_top + ICON_PX) as f32 + (TILE_H - ICON_TOP - ICON_PX) as f32 / 2.0;
        draw_text(
            &mut canvas,
            cw,
            ch,
            &f.medium,
            &name,
            NAME_PX,
            center_x - w / 2.0,
            label_middle + half_line(&f.medium, NAME_PX),
            text,
        );
    }
    into_picture(canvas, cw, ch)
}

/// Room around an app icon badge for its shadow.
pub const BADGE_MARGIN: i32 = 10;
/// Space between the icon and the edge of the badge.
const BADGE_PAD: i32 = 8;
/// Side of the badge itself, at the size it is painted.
pub const BADGE_BODY: i32 = ICON_PX + 2 * BADGE_PAD;
/// Side of the whole picture, shadow margin included. The caller scales it to fit a thumbnail.
pub const BADGE_PICTURE: i32 = BADGE_BODY + 2 * BADGE_MARGIN;
const BADGE_RADIUS: f32 = 22.0;

/// Shadow margin around the body of a close button whose body is `body` pixels wide.
pub fn close_margin(body: i32) -> i32 {
    (body + 4) / 5
}
/// Fill of the close button under the pointer.
const CLOSE_HOT: [f32; 3] = [0.86, 0.22, 0.22];

/// The close button of the selected thumbnail: a dark disc with a soft shadow and a white
/// cross, red while the pointer is on it (`hot`).
///
/// The disc is `body` pixels wide and the picture adds `close_margin(body)` around it, so the
/// picture maps 1:1 to screen pixels and is never resampled.
pub fn paint_close_button(body: i32, hot: bool) -> Picture {
    let theme = theme::colors();
    let margin = close_margin(body);
    let side = body + 2 * margin;
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (side * side) as usize];
    let center = side as f32 / 2.0;
    let radius = body as f32 / 2.0;
    let k = body as f32 / 24.0;
    let (reach, half_stroke) = (body as f32 * 0.19, (0.95 * k).max(0.9));
    for py in 0..side {
        for px in 0..side {
            let (fx, fy) = (px as f32 + 0.5 - center, py as f32 + 0.5 - center);
            let pixel = &mut canvas[(py * side + px) as usize];
            let shadow = (fx * fx + (fy - k) * (fy - k)).sqrt() - radius;
            over(
                pixel,
                [0.0; 3],
                0.45 * (1.0 - smoothstep(-k, 3.5 * k, shadow)),
            );
            let d = (fx * fx + fy * fy).sqrt() - radius;
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(
                    pixel,
                    if hot { CLOSE_HOT } else { theme.surface },
                    cover * 0.94,
                );
                let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.12);
            }
            // The two diagonals: distance to each segment from (-reach, -reach) to (reach, reach).
            for flip in [1.0f32, -1.0] {
                let (ax, ay) = (-reach, -reach * flip);
                let (bx, by) = (reach, reach * flip);
                let (dx, dy) = (bx - ax, by - ay);
                let t = (((fx - ax) * dx + (fy - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let (qx, qy) = (ax + t * dx, ay + t * dy);
                let dist = ((fx - qx) * (fx - qx) + (fy - qy) * (fy - qy)).sqrt();
                let ink = if hot { [1.0; 3] } else { theme.text };
                over(pixel, ink, (half_stroke + 0.5 - dist).clamp(0.0, 1.0));
            }
        }
    }
    into_picture(canvas, side, side)
}

/// What a title bar looks like, besides what it says.
#[derive(Clone, Copy)]
pub struct BarLook {
    pub width: i32,
    pub height: i32,
    /// Of the two corners at the top.
    pub radius: i32,
    /// Fill of the selected window's bar, `None` for the dark one of the others.
    pub fill: Option<[f32; 4]>,
    /// Colour of the dot of a window that asked for attention.
    pub urgent: Option<[f32; 4]>,
    /// The pointer is on the close button.
    pub hot: bool,
    /// The bar of a tab card: only the title, and no close button.
    pub card: bool,
}

impl BarLook {
    /// For the cache of painted bars.
    pub fn key(&self) -> impl std::hash::Hash {
        (
            self.width,
            self.height,
            self.radius,
            self.fill.map(|c| c.map(f32::to_bits)),
            self.urgent.map(|c| c.map(f32::to_bits)),
            self.hot,
            self.card,
        )
    }
}

/// `title` without the app's own `name` at its end, which the bar shows in front of it.
pub fn bar_title<'a>(name: &str, title: &'a str) -> &'a str {
    let title = title.trim();
    if name.is_empty() {
        return title;
    }
    match title.strip_suffix(name) {
        Some("") => "",
        Some(rest) => {
            let cut = rest
                .trim_end()
                .trim_end_matches(['-', '\u{2013}', '\u{2014}', '|', '\u{b7}']);
            if cut.len() == rest.trim_end().len() {
                title
            } else {
                cut.trim_end()
            }
        }
        None => title,
    }
}

const BAR_PX: f32 = 14.0;
const BAR_ICON: i32 = 18;

/// `icon` shrunk to `side` px at (`x`, `y`).
fn blit_icon_small(canvas: &mut [Pixel], cw: i32, x: i32, y: i32, side: i32, icon: &Icon) {
    let step = ICON_PX as f32 / side as f32;
    for py in 0..side {
        for px in 0..side {
            let span = |at: i32| {
                let from = (at as f32 * step) as i32;
                from..((((at + 1) as f32) * step).ceil() as i32).clamp(from + 1, ICON_PX)
            };
            let (mut sum, mut count) = ([0.0f32; 4], 0.0f32);
            for iy in span(py) {
                for ix in span(px) {
                    let i = ((iy * ICON_PX + ix) * 4) as usize;
                    let Some(c) = icon.rgba.get(i..i + 4) else {
                        continue;
                    };
                    let a = c[3] as f32 / 255.0;
                    for (to, from) in sum.iter_mut().zip([c[0], c[1], c[2]]) {
                        *to += from as f32 / 255.0 * a;
                    }
                    sum[3] += a;
                    count += 1.0;
                }
            }
            if sum[3] > 0.0 {
                let rgb = [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]];
                if let Some(pixel) = canvas.get_mut(((y + py) * cw + x + px) as usize) {
                    over(pixel, rgb, sum[3] / count);
                }
            }
        }
    }
}

/// The first letter of `name` on a coloured disc `side` px wide, for an app without an icon.
fn letter_icon(
    canvas: &mut [Pixel],
    w: i32,
    h: i32,
    fonts: Option<&Fonts>,
    name: &str,
    centre: (f32, f32),
    side: i32,
) {
    let color = BADGES[name.chars().map(|c| c as usize).sum::<usize>() % BADGES.len()];
    disc(canvas, w, h, centre.0, centre.1, side as f32 / 2.0, color);
    if let (Some(f), Some(first)) = (fonts, name.chars().find(|c| c.is_alphanumeric())) {
        let first = first.to_uppercase().to_string();
        let px = side as f32 * 0.61;
        let left = centre.0 - text_width(&f.medium, &first, px) / 2.0;
        let base = centre.1 + half_line(&f.medium, px);
        draw_text(canvas, w, h, &f.medium, &first, px, left, base, [1.0; 3]);
    }
}

/// Height of a caption, and of the icon in it.
pub const CAPTION_HEIGHT: i32 = 44;
const CAPTION_ICON: i32 = 28;
const CAPTION_PAD: i32 = 10;
const CAPTION_PX: f32 = 14.5;
const CAPTION_DETAIL_PX: f32 = 12.0;
const CAPTION_FILL_ALPHA: f32 = 0.82;

/// What is written under an app or a container in the overview: icon, `name`, and `detail` in a
/// second line, on a dark pill so it reads on any wallpaper. As wide as it needs, `max_width` px
/// at most.
pub fn paint_caption(
    fonts: Option<&Fonts>,
    icon: Option<&Icon>,
    name: &str,
    detail: &str,
    max_width: i32,
) -> Picture {
    let theme = theme::colors();
    let h = CAPTION_HEIGHT;
    let text_x = CAPTION_PAD + CAPTION_ICON + 9;
    let end = CAPTION_PAD + 6;
    let room = (max_width - text_x - end).max(0) as f32;
    let lines = fonts.map(|fonts| {
        let line = |text: &str, px: f32| elide(text, room, |t| text_width(&fonts.medium, t, px));
        let (name, detail) = (line(name, CAPTION_PX), line(detail, CAPTION_DETAIL_PX));
        let width = text_width(&fonts.medium, &name, CAPTION_PX).max(text_width(
            &fonts.medium,
            &detail,
            CAPTION_DETAIL_PX,
        ));
        (fonts, name, detail, width.ceil() as i32)
    });
    let w = match &lines {
        Some((.., width)) => text_x + width + end,
        None => CAPTION_ICON + 2 * CAPTION_PAD,
    };
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (w * h) as usize];
    let (half_w, half_h) = (w as f32 / 2.0, h as f32 / 2.0);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = sd_round_box(fx, fy, half_w, half_h, half_w, half_h, half_h);
            let cover = (0.5 - d).clamp(0.0, 1.0) * CAPTION_FILL_ALPHA;
            over(&mut canvas[(y * w + x) as usize], theme.surface, cover);
        }
    }
    let top = (h - CAPTION_ICON) / 2;
    match icon {
        Some(icon) => blit_icon_small(&mut canvas, w, CAPTION_PAD, top, CAPTION_ICON, icon),
        None => {
            let centre = (CAPTION_PAD as f32 + CAPTION_ICON as f32 / 2.0, half_h);
            // Not the count of a "2 kitty".
            let app = name.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
            letter_icon(&mut canvas, w, h, fonts, app, centre, CAPTION_ICON);
        }
    }
    if let Some((fonts, name, detail, _)) = lines {
        let quiet = mix(theme.surface, theme.text, 0.72);
        for (text, px, middle, ink) in [
            (&name, CAPTION_PX, 14.5, theme.text),
            (&detail, CAPTION_DETAIL_PX, 31.0, quiet),
        ] {
            let base = middle + half_line(&fonts.medium, px);
            let left = text_x as f32;
            draw_text(&mut canvas, w, h, &fonts.medium, text, px, left, base, ink);
        }
    }
    into_picture(canvas, w, h)
}

/// The title bar of a floating window: icon, app, title and a close button.
pub fn paint_bar(
    fonts: Option<&Fonts>,
    icon: Option<&Icon>,
    name: &str,
    title: &str,
    look: BarLook,
) -> Picture {
    let theme = theme::colors();
    let (w, h) = (look.width.max(1), look.height.max(1));
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (w * h) as usize];
    let (fill, alpha) = match look.fill {
        Some([r, g, b, _]) => ([r, g, b], 1.0),
        None => (theme.surface, 0.92),
    };
    let light = 0.299 * fill[0] + 0.587 * fill[1] + 0.114 * fill[2] > 0.55;
    let ink = if light { LIGHT.text } else { DARK.text };
    let radius = look.radius.clamp(0, h.min(w / 2)) as f32;
    // Twice as tall as it is, so the corners at the bottom are out of the picture.
    let (half_w, tall) = (w as f32 / 2.0, h as f32);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = sd_round_box(fx, fy, half_w, tall, half_w, tall, radius);
            over(
                &mut canvas[(y * w + x) as usize],
                fill,
                (0.5 - d).clamp(0.0, 1.0) * alpha,
            );
        }
    }

    let middle = h as f32 / 2.0;
    // The close button.
    let cross = (w as f32 - middle, middle);
    let strength = if look.hot { 1.0 } else { 0.65 };
    if w >= 2 * h && !look.card {
        for y in 0..h {
            for x in (w - h)..w {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let pixel = &mut canvas[(y * w + x) as usize];
                let mut color = ink;
                if look.hot {
                    let d = ((fx - cross.0).powi(2) + (fy - cross.1).powi(2)).sqrt();
                    over(pixel, CLOSE_HOT, (tall * 0.34 + 0.5 - d).clamp(0.0, 1.0));
                    color = [1.0; 3];
                }
                let arm = 4.5;
                for flip in [1.0f32, -1.0] {
                    let d = distance_to_segment(
                        fx,
                        fy,
                        (cross.0 - arm, cross.1 - arm * flip),
                        (cross.0 + arm, cross.1 + arm * flip),
                    );
                    over(pixel, color, (1.2 - d).clamp(0.0, 1.0) * strength);
                }
            }
        }
    }

    let mut x = if look.card { 6 } else { 10 };
    let end = if look.card { w - x } else { w - h };
    if let Some(color) = look.urgent.filter(|_| x + 14 < end) {
        let [r, g, b, _] = color;
        disc(&mut canvas, w, h, x as f32 + 4.0, middle, 4.0, [r, g, b]);
        x += 16;
    }
    if x + BAR_ICON < end {
        let centre = x as f32 + BAR_ICON as f32 / 2.0;
        if let Some(icon) = icon {
            blit_icon_small(&mut canvas, w, x, (h - BAR_ICON) / 2, BAR_ICON, icon);
        } else {
            letter_icon(&mut canvas, w, h, fonts, name, (centre, middle), BAR_ICON);
        }
        x += BAR_ICON + 8;
    }
    let Some(fonts) = fonts else {
        return into_picture(canvas, w, h);
    };
    let title = bar_title(name, title);
    let baseline = middle + half_line(&fonts.medium, BAR_PX);
    let room = (end - x) as f32;
    let name = if name.is_empty() || (look.card && !title.is_empty()) {
        title
    } else {
        name
    };
    let shown = elide(name, room, |text| text_width(&fonts.medium, text, BAR_PX));
    draw_text(
        &mut canvas,
        w,
        h,
        &fonts.medium,
        &shown,
        BAR_PX,
        x as f32,
        baseline,
        ink,
    );
    let after = x as f32 + text_width(&fonts.medium, &shown, BAR_PX) + 9.0;
    let left = end as f32 - after;
    if title != name && left > 24.0 {
        let soft = |i: usize| ink[i] * 0.62 + fill[i] * 0.38;
        let shown = elide(title, left, |text| text_width(&fonts.regular, text, BAR_PX));
        draw_text(
            &mut canvas,
            w,
            h,
            &fonts.regular,
            &shown,
            BAR_PX,
            after,
            baseline,
            [soft(0), soft(1), soft(2)],
        );
    }
    into_picture(canvas, w, h)
}

/// The badge of a window that asked for attention, on its thumbnail: the close button's dark disc
/// with its soft shadow, and a white exclamation mark. Same size and margin as the close button, so it maps
/// 1:1 to screen pixels.
pub fn paint_urgent_badge(body: i32) -> Picture {
    let theme = theme::colors();
    let margin = close_margin(body);
    let side = body + 2 * margin;
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (side * side) as usize];
    let center = side as f32 / 2.0;
    let radius = body as f32 / 2.0;
    let k = body as f32 / 24.0;
    // The mark: a bar over a dot, both with round ends.
    let (bar_half_w, bar_half_h) = (1.5 * k, 4.4 * k);
    let bar_y = center - 2.6 * k;
    let (dot_r, dot_y) = (1.7 * k, center + 6.0 * k);
    for py in 0..side {
        for px in 0..side {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let (dx, dy) = (fx - center, fy - center);
            let pixel = &mut canvas[(py * side + px) as usize];
            let shadow = (dx * dx + (dy - k) * (dy - k)).sqrt() - radius;
            over(
                pixel,
                [0.0; 3],
                0.45 * (1.0 - smoothstep(-k, 3.5 * k, shadow)),
            );
            let d = (dx * dx + dy * dy).sqrt() - radius;
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(pixel, theme.surface, cover * 0.94);
                let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.12);
            }
            let bar = sd_round_box(fx, fy, center, bar_y, bar_half_w, bar_half_h, bar_half_w);
            over(pixel, theme.text, (0.5 - bar).clamp(0.0, 1.0));
            let dot = ((fx - center).powi(2) + (fy - dot_y).powi(2)).sqrt() - dot_r;
            over(pixel, theme.text, (0.5 - dot).clamp(0.0, 1.0));
        }
    }
    into_picture(canvas, side, side)
}

/// The badge of an app that goes on its window's thumbnail: its icon on a dark rounded square
/// with a soft shadow. Without an icon, the lettered round badge of the search grid, with
/// `name`'s first letter (the letter is skipped while there's no font).
pub fn paint_badge(fonts: Option<&Fonts>, icon: Option<&Icon>, name: &str) -> Picture {
    let theme = theme::colors();
    let side = BADGE_PICTURE;
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (side * side) as usize];
    let center = side as f32 / 2.0;
    let half = BADGE_BODY as f32 / 2.0;
    for py in 0..side {
        for px in 0..side {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let pixel = &mut canvas[(py * side + px) as usize];
            let shadow = sd_round_box(fx, fy - 2.0, center, center, half, half, BADGE_RADIUS);
            over(pixel, [0.0; 3], 0.5 * (1.0 - smoothstep(-2.0, 9.0, shadow)));
            let d = sd_round_box(fx, fy, center, center, half, half, BADGE_RADIUS);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(pixel, theme.surface, cover * 0.92);
                let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.10);
            }
        }
    }
    let icon_left = BADGE_MARGIN + BADGE_PAD;
    match icon {
        Some(icon) => blit_icon(&mut canvas, side, side, icon_left, icon_left, icon),
        None => {
            let color = BADGES[name.chars().map(|c| c as usize).sum::<usize>() % BADGES.len()];
            disc(
                &mut canvas,
                side,
                side,
                center,
                center,
                ICON_PX as f32 / 2.0 - 2.0,
                color,
            );
            if let (Some(f), Some(initial)) = (fonts, name.chars().find(|c| c.is_alphanumeric())) {
                let initial = initial.to_uppercase().to_string();
                let w = text_width(&f.medium, &initial, INITIAL_PX);
                draw_text(
                    &mut canvas,
                    side,
                    side,
                    &f.medium,
                    &initial,
                    INITIAL_PX,
                    center - w / 2.0,
                    center + half_line(&f.medium, INITIAL_PX),
                    [1.0; 3],
                );
            }
        }
    }
    into_picture(canvas, side, side)
}
