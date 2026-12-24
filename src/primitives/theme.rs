//! The `theme { … }` block: the colours jff draws with, which the programs that belong to it ask
//! for with `jff msg theme`. A colour set in another block wins there.

use std::sync::RwLock;

use crate::primitives::json::json_str;

/// Red, green and blue.
pub type Rgb = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Behind everything: the background of a window.
    pub base: Rgb,
    /// Cards, lists, notices.
    pub surface: Rgb,
    /// Buttons, and what is on a surface.
    pub raised: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub text_dim: Rgb,
    pub accent: Rgb,
    /// Text on the accent.
    pub on_accent: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
}

const fn rgb(hex: u32) -> Rgb {
    [
        (hex >> 16 & 0xff) as f32 / 255.0,
        (hex >> 8 & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

pub const DARK: Palette = Palette {
    base: rgb(0x14171f),
    surface: rgb(0x1c1c23),
    raised: rgb(0x2a2b36),
    border: rgb(0x4a4c5c),
    text: rgb(0xf2f2f7),
    text_dim: rgb(0xa3a3b2),
    accent: rgb(0x6b9bf5),
    on_accent: rgb(0x0b1020),
    success: rgb(0x73d98c),
    warning: rgb(0xfac24d),
    error: rgb(0xf07070),
};

pub const LIGHT: Palette = Palette {
    base: rgb(0xe9eaf0),
    surface: rgb(0xfafafc),
    raised: rgb(0xe1e3eb),
    border: rgb(0x8a8d9e),
    text: rgb(0x1c1c23),
    text_dim: rgb(0x5a5b6b),
    accent: rgb(0x2857bd),
    on_accent: rgb(0xffffff),
    success: rgb(0x1a6b35),
    warning: rgb(0x855700),
    error: rgb(0xb52828),
};

impl Palette {
    /// The colour called `name` in the config.
    pub fn slot(&mut self, name: &str) -> Option<&mut Rgb> {
        Some(match name {
            "base" => &mut self.base,
            "surface" => &mut self.surface,
            "raised" => &mut self.raised,
            "border" => &mut self.border,
            "text" => &mut self.text,
            "text-dim" => &mut self.text_dim,
            "accent" => &mut self.accent,
            "on-accent" => &mut self.on_accent,
            "success" => &mut self.success,
            "warning" => &mut self.warning,
            "error" => &mut self.error,
            _ => return None,
        })
    }

    fn json(&self) -> String {
        let colors = [
            ("base", self.base),
            ("surface", self.surface),
            ("raised", self.raised),
            ("border", self.border),
            ("text", self.text),
            ("text-dim", self.text_dim),
            ("accent", self.accent),
            ("on-accent", self.on_accent),
            ("success", self.success),
            ("warning", self.warning),
            ("error", self.error),
        ];
        let colors = colors.map(|(name, color)| format!("\"{name}\":{}", json_str(&hex(color))));
        format!("{{{}}}", colors.join(","))
    }
}

fn hex(color: Rgb) -> String {
    let [r, g, b] = color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// `mode "light"`: which of the two is in use.
    pub is_light: bool,
    pub dark: Palette,
    pub light: Palette,
}

impl Default for Theme {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Theme {
    const DEFAULT: Self = Self {
        is_light: false,
        dark: DARK,
        light: LIGHT,
    };

    /// The colours in use.
    pub fn palette(&self) -> &Palette {
        if self.is_light {
            &self.light
        } else {
            &self.dark
        }
    }

    pub fn json(&self) -> String {
        format!(
            "{{\"mode\":\"{}\",\"dark\":{},\"light\":{}}}",
            if self.is_light { "light" } else { "dark" },
            self.dark.json(),
            self.light.json()
        )
    }
}

static CURRENT: RwLock<Theme> = RwLock::new(Theme::DEFAULT);

/// The theme of the config that was just read.
pub fn set(theme: Theme) {
    *CURRENT.write().unwrap_or_else(|err| err.into_inner()) = theme;
}

/// The colours to draw with.
pub fn colors() -> Palette {
    *CURRENT
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .palette()
}

pub fn with_alpha([r, g, b]: Rgb, a: f32) -> [f32; 4] {
    [r, g, b, a]
}

/// `share` of `over` on `under`.
pub fn mix(under: Rgb, over: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| under[i] + (over[i] - under[i]) * share)
}
