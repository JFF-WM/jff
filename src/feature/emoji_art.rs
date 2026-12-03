//! The colour pictures of the emoji popup.
//!
//! The CPU text path in `osd.rs` cannot paint colour glyphs, so the emoji grid takes them from
//! the PNGs in a bitmap emoji font (`primitives/color_font.rs`). Each picture is decoded and
//! scaled to a small square once, the first time a popup shows that emoji, and kept as
//! premultiplied pixels ready to be laid over the popup's canvas. The font is looked for when
//! the first emoji popup is painted, not at start-up. An emoji the font does not have, or no
//! font at all, leaves the caller to draw the plain text glyph.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::feature::app_icons::{decode, scale};
use crate::feature::osd::{locate, Pixel};
use crate::primitives::color_font::ColorFont;

/// Side of the square one emoji is scaled into.
pub const GLYPH_SIDE: u32 = 30;

/// Where the colour emoji font lives on the common distributions. Fontconfig is asked after
/// these, for the rest.
const FONT_PATHS: &[&str] = &[
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji-color-fonts/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto-color-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/opentype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/TTF/NotoColorEmoji.ttf",
    "/usr/share/fonts/NotoColorEmoji.ttf",
];

/// One emoji as a `side` x `side` square of premultiplied colour.
pub struct Glyph {
    pub side: i32,
    pub pixels: Vec<Pixel>,
}

/// The colour emoji the popup has loaded so far.
#[derive(Default)]
pub struct EmojiArt {
    /// `None` until the font was looked for, then the font or `Some(None)` when there is none.
    font: Option<Option<ColorFont>>,
    glyphs: HashMap<String, Option<Glyph>>,
}

impl EmojiArt {
    /// The picture of `text`, or `None` when the font cannot draw it.
    pub fn glyph(&mut self, text: &str) -> Option<&Glyph> {
        if !self.glyphs.contains_key(text) {
            let font = self.font.get_or_insert_with(load_font).as_ref();
            let built = font.and_then(|font| build(font, text));
            self.glyphs.insert(text.to_owned(), built);
        }
        self.glyphs.get(text)?.as_ref()
    }
}

fn build(font: &ColorFont, text: &str) -> Option<Glyph> {
    let png = font.png(font.glyph_for(text)?)?;
    let (rgba, width, height) = decode(&png)?;
    let scaled = scale(&rgba, width, height, GLYPH_SIDE);
    // `scale` gives straight alpha, the canvas holds colour multiplied by alpha.
    let pixels = scaled
        .chunks_exact(4)
        .map(|p| {
            let alpha = f32::from(p[3]) / 255.0;
            [
                f32::from(p[0]) / 255.0 * alpha,
                f32::from(p[1]) / 255.0 * alpha,
                f32::from(p[2]) / 255.0 * alpha,
                alpha,
            ]
        })
        .collect();
    Some(Glyph {
        side: GLYPH_SIDE as i32,
        pixels,
    })
}

/// Lays `glyph` over `canvas` (`cw` x `ch`, premultiplied) with its top-left corner at (`x`, `y`).
pub fn blit(canvas: &mut [Pixel], cw: i32, ch: i32, glyph: &Glyph, x: i32, y: i32) {
    for gy in 0..glyph.side {
        for gx in 0..glyph.side {
            let (px, py) = (x + gx, y + gy);
            if px < 0 || py < 0 || px >= cw || py >= ch {
                continue;
            }
            let src = glyph.pixels[(gy * glyph.side + gx) as usize];
            if src[3] <= 0.0 {
                continue;
            }
            let dst = &mut canvas[(py * cw + px) as usize];
            let keep = 1.0 - src[3];
            for (d, s) in dst.iter_mut().zip(src) {
                *d = s + *d * keep;
            }
        }
    }
}

fn load_font() -> Option<ColorFont> {
    let mut tried: Vec<PathBuf> = Vec::new();
    let mut try_path = |path: PathBuf| -> Option<ColorFont> {
        if tried.contains(&path) || !path.is_file() {
            return None;
        }
        tried.push(path.clone());
        let font = ColorFont::open(&path);
        match &font {
            Some(_) => tracing::info!("emoji popup: colour glyphs from {}", path.display()),
            None => tracing::warn!(
                "emoji popup: {} is not a bitmap colour emoji font this can read (CBDT)",
                path.display()
            ),
        }
        font
    };
    for path in FONT_PATHS {
        if let Some(font) = try_path(PathBuf::from(*path)) {
            return Some(font);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for relative in [
            ".local/share/fonts/NotoColorEmoji.ttf",
            ".fonts/NotoColorEmoji.ttf",
        ] {
            if let Some(font) = try_path(home.join(relative)) {
                return Some(font);
            }
        }
    }
    for pattern in ["Noto Color Emoji", "emoji"] {
        if let Some(font) = locate(pattern).and_then(&mut try_path) {
            return Some(font);
        }
    }
    tracing::warn!(
        "emoji popup: no colour emoji font found (install Noto Color Emoji), drawing plain glyphs"
    );
    None
}
