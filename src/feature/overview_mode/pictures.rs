//! The pictures of the overview that are kept while it is closed: painting them made every
//! opening miss a frame.

use std::collections::HashMap;
use std::sync::Arc;

use smithay::backend::renderer::element::memory::MemoryRenderBuffer;

use super::{buffer_of, search_ui, Icon};
use crate::feature::osd::{Fonts, FontsSlot};
use crate::primitives::overview_grid::STACK_SHOWN;
use crate::primitives::theme::{self, Palette};

/// Room for this many of each kind before it starts over.
const MAX_KEPT: usize = 64;

/// The app id and the fingerprint of the icon a window set itself.
pub type BadgeKey = (String, u64);

/// What the pictures are painted from. Another one empties them.
struct PaintedFor {
    palette: Palette,
    fonts: FontsSlot,
    /// The lettered fallback needs the font, which is loaded in the background.
    fonts_ready: bool,
    /// The version of the app list, where the icons come from.
    apps: u64,
}

pub struct Badge {
    pub picture: MemoryRenderBuffer,
    /// The same with its own render id, for the icon being carried: it moves alone, while the
    /// shared one sits still on the other thumbnails of its app.
    pub carried: MemoryRenderBuffer,
    pub icon: Option<Arc<Icon>>,
    pub name: String,
}

#[derive(Default)]
pub struct Pictures {
    painted_for: Option<PaintedFor>,
    /// At rest and under the pointer, by side.
    close: HashMap<i32, (MemoryRenderBuffer, MemoryRenderBuffer)>,
    urgent: HashMap<i32, MemoryRenderBuffer>,
    badges: HashMap<BadgeKey, Badge>,
    /// The title bars, by what is on them.
    bars: HashMap<u64, MemoryRenderBuffer>,
    /// The captions with their width, by what they say.
    captions: HashMap<u64, (MemoryRenderBuffer, i32)>,
    accent: Option<MemoryRenderBuffer>,
    stack_cards: Option<[MemoryRenderBuffer; STACK_SHOWN]>,
    /// The search box before anything is typed, and what it was painted for.
    pub empty_box: Option<(u64, MemoryRenderBuffer)>,
}

impl Pictures {
    /// Forget the pictures when what they are painted from changed.
    pub fn refresh(&mut self, fonts: &FontsSlot, apps: u64) {
        let palette = theme::colors();
        let fonts_ready = fonts.get().is_some_and(Option::is_some);
        let same = self.painted_for.as_ref().is_some_and(|last| {
            last.palette == palette
                && Arc::ptr_eq(&last.fonts, fonts)
                && last.fonts_ready == fonts_ready
                && last.apps == apps
        });
        if !same {
            *self = Self {
                painted_for: Some(PaintedFor {
                    palette,
                    fonts: Arc::clone(fonts),
                    fonts_ready,
                    apps,
                }),
                ..Self::default()
            };
        }
    }

    /// The close button of `side` pixels.
    pub fn close_button(&mut self, side: i32, hot: bool) -> MemoryRenderBuffer {
        let (rest, under_pointer) = self.close.entry(side).or_insert_with(|| {
            let paint = |hot| buffer_of(&search_ui::paint_close_button(side, hot));
            (paint(false), paint(true))
        });
        if hot { under_pointer } else { rest }.clone()
    }

    pub fn urgent_badge(&mut self, side: i32) -> MemoryRenderBuffer {
        self.urgent
            .entry(side)
            .or_insert_with(|| buffer_of(&search_ui::paint_urgent_badge(side)))
            .clone()
    }

    /// A pixel of the accent colour.
    pub fn accent_pixel(&mut self) -> MemoryRenderBuffer {
        self.accent
            .get_or_insert_with(|| {
                let [r, g, b] = theme::colors().accent.map(|c| (c * 255.0).round() as u8);
                buffer_of(&crate::feature::osd::Picture {
                    rgba: vec![r, g, b, 255],
                    width: 1,
                    height: 1,
                })
            })
            .clone()
    }

    /// A pixel for each card behind a stack, the nearest first: between the colours of a window
    /// and of its text, so the edges show on any window.
    pub fn stack_cards(&mut self) -> [MemoryRenderBuffer; STACK_SHOWN] {
        self.stack_cards
            .get_or_insert_with(|| {
                let Palette { surface, text, .. } = theme::colors();
                std::array::from_fn(|depth| {
                    let share = 0.42 - 0.16 * depth as f32;
                    let mut rgba = vec![255; 4];
                    for (byte, (from, to)) in rgba.iter_mut().zip(surface.into_iter().zip(text)) {
                        *byte = ((from + (to - from) * share) * 255.0).round() as u8;
                    }
                    buffer_of(&crate::feature::osd::Picture {
                        rgba,
                        width: 1,
                        height: 1,
                    })
                })
            })
            .clone()
    }

    pub fn badge(&self, key: &BadgeKey) -> Option<&Badge> {
        self.badges.get(key)
    }

    pub fn paint_badge(
        &mut self,
        key: BadgeKey,
        fonts: Option<&Fonts>,
        icon: Option<Arc<Icon>>,
        name: &str,
    ) {
        crate::zone!("overview: paint badge");
        let painted = search_ui::paint_badge(fonts, icon.as_deref(), name);
        let badge = Badge {
            picture: buffer_of(&painted),
            carried: buffer_of(&painted),
            icon,
            name: name.to_owned(),
        };
        self.badges.insert(key, badge);
    }

    /// Before the badges of one frame are asked for: drop those of windows that are gone when
    /// there are many.
    pub fn trim_badges(&mut self, wanted: impl Fn(&BadgeKey) -> bool) {
        if self.badges.len() > MAX_KEPT {
            self.badges.retain(|key, _| wanted(key));
        }
    }

    pub fn trim_bars(&mut self) {
        if self.bars.len() > MAX_KEPT {
            self.bars.clear();
        }
    }

    /// The title bar `key` stands for, painted by `paint` the first time.
    pub fn bar(
        &mut self,
        key: u64,
        paint: impl FnOnce() -> crate::feature::osd::Picture,
    ) -> MemoryRenderBuffer {
        self.bars
            .entry(key)
            .or_insert_with(|| {
                crate::zone!("overview: paint title bar");
                buffer_of(&paint())
            })
            .clone()
    }

    /// The caption `key` stands for and how wide it is, painted by `paint` the first time.
    pub fn caption(
        &mut self,
        key: u64,
        paint: impl FnOnce() -> crate::feature::osd::Picture,
    ) -> (MemoryRenderBuffer, i32) {
        if self.captions.len() > MAX_KEPT {
            self.captions.clear();
        }
        self.captions
            .entry(key)
            .or_insert_with(|| {
                let painted = paint();
                (buffer_of(&painted), painted.width)
            })
            .clone()
    }

    /// How many pictures are kept, without the search box.
    pub fn len(&self) -> usize {
        self.close.len() + self.urgent.len() + self.badges.len() + self.bars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
