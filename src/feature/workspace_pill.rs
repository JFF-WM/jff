//! Which workspace a slide goes to, for a moment: a dot per workspace and the number of the one
//! in use, at the bottom of the monitor that slides (`workspaces { indicator }`).
//!
//! While the fingers are down the number is the workspace a lift would lead to.

use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::layer_map_for_output;
use smithay::output::Output;
use smithay::utils::{Physical, Point, Transform};

use crate::feature::osd::{
    alpha_at, draw_text, half_line, over, sd_round_box, smoothstep, text_width, Fonts, Picture,
    Pixel, FADE_OUT,
};
use crate::feature::outputs::output_rect;
use crate::primitives::theme;
use crate::render::elements::JffElement;

/// How long it stays after the fingers lifted, before it fades.
const STAY: Duration = Duration::from_millis(600);
const HEIGHT: i32 = 40;
const SHADOW: i32 = 20;
const BOTTOM_MARGIN: i32 = 48;
const PAD: i32 = 16;
const DOT: i32 = 8;
const GAP: i32 = 10;
/// The capsule around the number.
const NUMBER: i32 = 28;
const NUMBER_PX: f32 = 16.0;
/// With more workspaces than this the dots are left out: `12 / 40`.
const MAX_DOTS: usize = 16;

#[derive(Default)]
pub struct WorkspacePill {
    shown: Option<Shown>,
}

struct Shown {
    /// The monitor that slides, `None` for all of them.
    output: Option<String>,
    current: usize,
    count: usize,
    born: Instant,
    /// When it starts to fade, `None` while the fingers are down.
    until: Option<Instant>,
    painted: Option<MemoryRenderBuffer>,
}

impl WorkspacePill {
    pub fn is_shown(&self) -> bool {
        self.shown.is_some()
    }

    /// Whether it is on `output`.
    pub fn is_on(&self, output: &str) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| shown.output.as_deref().is_none_or(|name| name == output))
    }

    /// The number shown, from 0.
    pub fn current(&self) -> Option<usize> {
        self.shown.as_ref().map(|shown| shown.current)
    }

    /// Workspace `current` of `count` on `output`. `held`: the fingers are still down.
    pub fn show(
        &mut self,
        output: Option<&str>,
        current: usize,
        count: usize,
        held: bool,
        now: Instant,
    ) {
        let last = self
            .shown
            .take()
            .filter(|last| last.output.as_deref() == output);
        // One that already fades starts over.
        let born = last
            .as_ref()
            .filter(|last| last.until.is_none_or(|until| until > now))
            .map_or(now, |last| last.born);
        let painted = last
            .filter(|last| (last.current, last.count) == (current, count))
            .and_then(|last| last.painted);
        self.shown = Some(Shown {
            output: output.map(str::to_owned),
            current,
            count,
            born,
            until: (!held).then(|| now + STAY),
            painted,
        });
    }

    /// The fingers are gone, however that went.
    pub fn let_go(&mut self, now: Instant) {
        if let Some(shown) = self.shown.as_mut() {
            shown.until.get_or_insert(now + STAY);
        }
    }

    /// Gone once it has faded.
    pub fn expire(&mut self, now: Instant) {
        let over = |shown: &Shown| shown.until.is_some_and(|until| now >= until + FADE_OUT);
        if self.shown.as_ref().is_some_and(over) {
            self.shown = None;
        }
    }

    pub fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        fonts: Option<&Fonts>,
    ) -> Option<JffElement> {
        if !self.is_on(&output.name()) {
            return None;
        }
        let shown = self.shown.as_mut()?;
        // font still loading
        let fonts = fonts?;
        let (width, label) = size(fonts, shown.current, shown.count);
        let buffer = shown.painted.get_or_insert_with(|| {
            let picture = paint(fonts, shown.current, shown.count, width, &label);
            MemoryRenderBuffer::from_slice(
                &picture.rgba,
                Fourcc::Abgr8888,
                (picture.width, picture.height),
                1,
                Transform::Normal,
                None,
            )
        });
        let rect = output_rect(output);
        let zone = layer_map_for_output(output).non_exclusive_zone();
        let bottom = if zone.size.h > 0 {
            zone.loc.y + zone.size.h
        } else {
            rect.3
        };
        let loc: Point<f64, Physical> = (
            f64::from((rect.2 - width) / 2 - SHADOW),
            f64::from(bottom - BOTTOM_MARGIN - HEIGHT - SHADOW),
        )
            .into();
        let now = Instant::now();
        let alpha = alpha_at(shown.born, shown.until.unwrap_or(now), now);
        match MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            loc,
            buffer,
            Some(alpha),
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => Some(JffElement::Memory(element)),
            Err(err) => {
                tracing::warn!("error drawing the workspace number: {err:?}");
                None
            }
        }
    }
}

/// The width of the pill and the text in its capsule.
fn size(fonts: &Fonts, current: usize, count: usize) -> (i32, String) {
    let dots = count <= MAX_DOTS;
    let label = if dots {
        (current + 1).to_string()
    } else {
        format!("{} / {count}", current + 1)
    };
    let capsule = capsule_width(fonts, &label);
    let others = if dots {
        count.saturating_sub(1) as i32
    } else {
        0
    };
    (2 * PAD + capsule + others * (DOT + GAP), label)
}

fn capsule_width(fonts: &Fonts, label: &str) -> i32 {
    (text_width(&fonts.medium, label, NUMBER_PX).ceil() as i32 + 16).max(NUMBER)
}

fn paint(fonts: &Fonts, current: usize, count: usize, width: i32, label: &str) -> Picture {
    let theme = theme::colors();
    let (cw, ch) = (width + 2 * SHADOW, HEIGHT + 2 * SHADOW);
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (cw * ch) as usize];
    let middle = ch as f32 / 2.0;

    let half = (width as f32 / 2.0, HEIGHT as f32 / 2.0);
    for (i, pixel) in canvas.iter_mut().enumerate() {
        let i = i as i32;
        let (x, y) = ((i % cw) as f32 + 0.5, (i / cw) as f32 + 0.5);
        let shape = |y: f32| sd_round_box(x, y, cw as f32 / 2.0, middle, half.0, half.1, half.1);
        over(
            pixel,
            [0.0; 3],
            0.4 * (1.0 - smoothstep(-4.0, 14.0, shape(y - 3.0))),
        );
        let d = shape(y);
        let cover = (0.5 - d).clamp(0.0, 1.0);
        over(pixel, theme.surface, cover);
        let inner = (-0.5 - d).clamp(0.0, 1.0);
        over(pixel, [1.0; 3], (cover - inner).max(0.0) * 0.08);
    }

    let mut round = |x: i32, w: i32, h: i32, color: [f32; 3]| {
        let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
        for py in 0..ch {
            for px in x..x + w {
                let at = (px as f32 + 0.5, py as f32 + 0.5);
                let d = sd_round_box(at.0, at.1, x as f32 + hw, middle, hw, hh, hh);
                over(
                    &mut canvas[(py * cw + px) as usize],
                    color,
                    (0.5 - d).clamp(0.0, 1.0),
                );
            }
        }
    };
    let dot = theme::mix(theme.surface, theme.text, 0.4);
    let capsule = capsule_width(fonts, label);
    let mut x = SHADOW + PAD;
    let mut number_at = x;
    let each = if count <= MAX_DOTS {
        0..count
    } else {
        current..current + 1
    };
    for workspace in each {
        if workspace == current {
            round(x, capsule, NUMBER, theme.accent);
            number_at = x;
            x += capsule + GAP;
        } else {
            round(x, DOT, DOT, dot);
            x += DOT + GAP;
        }
    }
    let text = text_width(&fonts.medium, label, NUMBER_PX);
    draw_text(
        &mut canvas,
        cw,
        ch,
        &fonts.medium,
        label,
        NUMBER_PX,
        number_at as f32 + (capsule as f32 - text) / 2.0,
        middle + half_line(&fonts.medium, NUMBER_PX),
        theme.on_accent,
    );
    crate::feature::key_popup::to_picture(&canvas, cw, ch)
}
