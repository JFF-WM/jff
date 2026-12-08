//! The strip of a tabbed container.
//!
//! A container shown as tabs (`snap-bottom`, `container-tabs`, see `desk::Container::tabs`)
//! shows its focused window, which fills what the strip leaves. The strip holds one tab per
//! window, in tree order, with the app's icon and the title. It is painted on the CPU once per
//! change, like a toast, and drawn as a memory buffer right behind the shown window.
//!
//! A tab taken with the left button and moved carries its window like a drag by the title bar
//! (`input::grabs::tile_move`): its tab and picture are left out of the strip while it goes. Let
//! go over its own container it stays, at an edge or off the container it leaves it.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::input::AxisSource;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::input::pointer::GrabStartData;
use smithay::utils::{Logical, Physical, Point, Serial, Transform};

use crate::config::{Config, TabsConfig};
use crate::desk::{ContainerId, Desk, Entry};
use crate::feature::app_icons::{icon_for, scale as scale_icon, Icon, ICON_PX};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, smoothstep, text_width, toplevel_names, Fonts,
    Pixel,
};
use crate::feature::overview_mode::thumb_elements;
use crate::input::grabs::tile_move::TileMoveEnd;
use crate::input::{BTN_LEFT, BTN_MIDDLE};
use crate::primitives::overview_grid::Thumb;
use crate::primitives::tab_strip::{self, Tabs};
use crate::primitives::tile_tree::Rect;
use crate::protocol::layer_shell::{ABOVE_WINDOWS, BELOW_WINDOWS};
use crate::protocol::toplevel_icon;
use crate::render::elements::JffElement;
use crate::state::JffState;

/// Icon and text sizes (px at scale 1), and the room round a tab's contents.
const ICON_SIDE: f32 = 16.0;
const TEXT_PX: f32 = 13.0;
const PAD: f32 = 8.0;
const GAP: f32 = 8.0;
/// Room between a tab and the edge of its cell.
const INSET: f32 = 2.0;

/// The strips painted, one per tabbed container.
#[derive(Default)]
pub struct TabStrips {
    painted: HashMap<ContainerId, Painted>,
    /// The window being carried by its tab: its tab and picture are not drawn.
    carried: Option<Window>,
}

struct Painted {
    /// What it was painted from: painted again when this changes.
    key: u64,
    buffer: MemoryRenderBuffer,
    /// The strip in the shared space.
    at: Rect,
    /// The size of the picture, in its own pixels (the strip's size at the monitor's scale).
    pixels: (i32, i32),
}

/// What a tab shows.
struct Label {
    app_id: String,
    title: String,
    active: bool,
    /// Being carried away: the tab is left empty.
    hidden: bool,
}

impl TabStrips {
    /// Paint the strips of the tabbed containers on the monitor at `monitor` (all of them when
    /// `None`) that changed since the last frame. `scale` is the monitor's, the strip is painted
    /// in its pixels. The monitor is told by place: a container's output name is empty without
    /// per-output workspaces.
    pub fn prepare(
        &mut self,
        desk: &Desk<Window>,
        config: &Config,
        monitor: Option<Rect>,
        fonts: Option<&Fonts>,
        scale: f64,
        carried: Option<&Window>,
    ) {
        self.carried = carried.cloned();
        self.painted
            .retain(|id, _| desk.container(*id).is_some_and(|c| c.tabs().is_some()));
        let style = config.tabs();
        for container in desk.containers() {
            let (Some(tabs), Some(area)) = (container.tabs(), container.area()) else {
                continue;
            };
            let strip = tab_strip::strip_rect(area, tabs);
            if monitor.is_some_and(|monitor| {
                !tab_strip::contains(monitor, (f64::from(strip.0), f64::from(strip.1)))
            }) {
                continue;
            }
            if strip.2 <= 0 || strip.3 <= 0 {
                continue;
            }
            let members = desk.members(container.id());
            let labels: Vec<Label> = members
                .iter()
                .map(|entry| {
                    let (app_id, title) = names_of(entry);
                    Label {
                        app_id,
                        title,
                        active: entry.id == container.focused(),
                        hidden: carried == Some(&entry.window),
                    }
                })
                .collect();
            let mut hasher = DefaultHasher::new();
            (strip, tabs, scale.to_bits(), fonts.is_some(), style.radius).hash(&mut hasher);
            for color in [
                style.background,
                style.active,
                style.inactive,
                style.text,
                style.inactive_text,
            ] {
                color.map(f32::to_bits).hash(&mut hasher);
            }
            for label in &labels {
                (&label.app_id, &label.title, label.active, label.hidden).hash(&mut hasher);
            }
            let key = hasher.finish();
            if self
                .painted
                .get(&container.id())
                .is_some_and(|p| p.key == key)
            {
                continue;
            }
            let icons: Vec<Option<Arc<Icon>>> = members
                .iter()
                .zip(&labels)
                .map(|(entry, label)| icon_of(entry, &label.app_id))
                .collect();
            let (rgba, width, height) =
                paint(fonts, &labels, &icons, strip, tabs, &style, scale as f32);
            let buffer = MemoryRenderBuffer::from_slice(
                &rgba,
                Fourcc::Abgr8888,
                (width, height),
                1,
                Transform::Normal,
                None,
            );
            self.painted.insert(
                container.id(),
                Painted {
                    key,
                    buffer,
                    at: strip,
                    pixels: (width, height),
                },
            );
        }
    }

    /// The window carried by its tab right now, whose picture is left out too.
    pub fn carried(&self) -> Option<&Window> {
        self.carried.as_ref()
    }

    /// The painted strip of `container`, where it is in the shared space, and the size of the
    /// picture in its own pixels.
    pub fn painted(
        &self,
        container: ContainerId,
    ) -> Option<(&MemoryRenderBuffer, Rect, (i32, i32))> {
        self.painted
            .get(&container)
            .map(|painted| (&painted.buffer, painted.at, painted.pixels))
    }

    /// The strip of `container` as a frame element, if it has one painted. Call it right after
    /// the elements of the container's shown window: the strip goes behind them.
    pub fn elements(
        &self,
        renderer: &mut GlesRenderer,
        container: ContainerId,
        origin: Point<i32, Logical>,
        scale: f64,
        out: &mut Vec<JffElement>,
    ) {
        let Some(painted) = self.painted.get(&container) else {
            return;
        };
        let loc: Point<f64, Physical> = (
            f64::from(painted.at.0 - origin.x) * scale,
            f64::from(painted.at.1 - origin.y) * scale,
        )
            .into();
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            loc,
            &painted.buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::Memory(element)),
            Err(err) => tracing::warn!("error drawing a tab strip: {err:?}"),
        }
    }
}

/// The pictures of the windows of container `container` under their tabs, for a strip on the
/// left or right (they come in front of the strip, so call it before [`TabStrips::elements`]).
/// Each is the live window, shrunk to fit the room its tab leaves, the same as a thumbnail in
/// the overview. `radius` rounds the corners.
pub fn thumb_elements_of(
    renderer: &mut GlesRenderer,
    desk: &Desk<Window>,
    container: ContainerId,
    origin: Point<i32, Logical>,
    radius: i32,
    carried: Option<&Window>,
    out: &mut Vec<JffElement>,
) {
    let Some(shown) = desk.container(container) else {
        return;
    };
    let (Some(tabs), Some(area)) = (shown.tabs(), shown.area()) else {
        return;
    };
    if !tabs.position.vertical() {
        return;
    }
    let members = desk.members(container);
    let rects = tab_strip::tab_rects(tab_strip::strip_rect(area, tabs), tabs, members.len());
    for (member, rect) in members.iter().zip(rects) {
        if carried == Some(&member.window) {
            continue;
        }
        let Some(room) = tab_strip::thumb_area(rect, tabs) else {
            continue;
        };
        let size = member.window.geometry().size;
        if size.w <= 0 || size.h <= 0 {
            continue;
        }
        let scale =
            (f64::from(room.2) / f64::from(size.w)).min(f64::from(room.3) / f64::from(size.h));
        let shown = (
            ((f64::from(size.w) * scale).round() as i32).max(1),
            ((f64::from(size.h) * scale).round() as i32).max(1),
        );
        let thumb = Thumb {
            pos: (
                room.0 + (room.2 - shown.0) / 2,
                room.1 + (room.3 - shown.1) / 2,
            ),
            size: shown,
            scale,
        };
        thumb_elements(
            renderer,
            &member.window,
            &thumb,
            origin,
            None,
            radius,
            out,
            None,
        );
    }
}

fn names_of(entry: &Entry<Window>) -> (String, String) {
    entry
        .window
        .toplevel()
        .map(|toplevel| toplevel_names(toplevel.wl_surface()))
        .unwrap_or_default()
}

/// What the window says about itself first, else the icon of its app id.
fn icon_of(entry: &Entry<Window>, app_id: &str) -> Option<Arc<Icon>> {
    let own = entry
        .window
        .toplevel()
        .and_then(|toplevel| toplevel_icon::client_icon(toplevel.wl_surface()));
    match own {
        Some((icon, true)) => Some(icon),
        other => icon_for(app_id).or_else(|| other.map(|(icon, _)| icon)),
    }
}

/// The strip as premultiplied RGBA, `strip` painted at `scale` physical pixels per logical one.
fn paint(
    fonts: Option<&Fonts>,
    labels: &[Label],
    icons: &[Option<Arc<Icon>>],
    strip: Rect,
    tabs: Tabs,
    style: &TabsConfig,
    scale: f32,
) -> (Vec<u8>, i32, i32) {
    let cw = ((strip.2 as f32 * scale).round() as i32).max(1);
    let ch = ((strip.3 as f32 * scale).round() as i32).max(1);
    let mut canvas: Vec<Pixel> = vec![[0.0; 4]; (cw * ch) as usize];
    let bg = style.background;
    for pixel in &mut canvas {
        over(pixel, [bg[0], bg[1], bg[2]], bg[3]);
    }
    let rects = tab_strip::tab_rects(strip, tabs, labels.len());
    for ((rect, label), icon) in rects.iter().zip(labels).zip(icons) {
        if label.hidden {
            continue;
        }
        let fill = if label.active {
            style.active
        } else {
            style.inactive
        };
        let inset = INSET * scale;
        let x0 = (rect.0 - strip.0) as f32 * scale + inset;
        let y0 = (rect.1 - strip.1) as f32 * scale + inset;
        let x1 = (rect.0 - strip.0 + rect.2) as f32 * scale - inset;
        let y1 = (rect.1 - strip.1 + rect.3) as f32 * scale - inset;
        let (half_w, half_h) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
        if half_w <= 0.0 || half_h <= 0.0 {
            continue;
        }
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        // On the side the tab also holds the picture of its window: icon and title sit in the
        // row at its top.
        let label_cy = if tabs.position.vertical() {
            ((rect.1 - strip.1) as f32 + tabs.height.min(rect.3) as f32 / 2.0) * scale
        } else {
            cy
        };
        let radius = (style.radius as f32 * scale).min(half_w).min(half_h);
        let rows = (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(ch);
        let cols = (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(cw);
        for py in rows {
            for px in cols.clone() {
                let d = sd_round_box(
                    px as f32 + 0.5,
                    py as f32 + 0.5,
                    cx,
                    cy,
                    half_w,
                    half_h,
                    radius,
                );
                let cover = 1.0 - smoothstep(-0.5, 0.5, d);
                if cover > 0.0 {
                    over(
                        &mut canvas[(py * cw + px) as usize],
                        [fill[0], fill[1], fill[2]],
                        fill[3] * cover,
                    );
                }
            }
        }

        let pad = PAD * scale;
        let side = ((ICON_SIDE * scale).round() as u32).max(8);
        let mut text_x = x0 + pad;
        if let Some(icon) = icon {
            if x1 - x0 >= 2.0 * pad + side as f32 {
                let picture = scale_icon(&icon.rgba, ICON_PX as u32, ICON_PX as u32, side);
                let left = (x0 + pad).round() as i32;
                let top = (label_cy - side as f32 / 2.0).round() as i32;
                for iy in 0..side as i32 {
                    for ix in 0..side as i32 {
                        let (dx, dy) = (left + ix, top + iy);
                        if !(0..cw).contains(&dx) || !(0..ch).contains(&dy) {
                            continue;
                        }
                        let at = ((iy * side as i32 + ix) * 4) as usize;
                        let alpha = f32::from(picture[at + 3]) / 255.0;
                        if alpha > 0.0 {
                            over(
                                &mut canvas[(dy * cw + dx) as usize],
                                [
                                    f32::from(picture[at]) / 255.0,
                                    f32::from(picture[at + 1]) / 255.0,
                                    f32::from(picture[at + 2]) / 255.0,
                                ],
                                alpha,
                            );
                        }
                    }
                }
                text_x += side as f32 + GAP * scale;
            }
        }
        if let Some(fonts) = fonts {
            let font = if label.active {
                &fonts.medium
            } else {
                &fonts.regular
            };
            let px = TEXT_PX * scale;
            let room = x1 - pad - text_x;
            let title = if label.title.is_empty() {
                &label.app_id
            } else {
                &label.title
            };
            if room > px && !title.is_empty() {
                let shown = elide(title, room, |s| text_width(font, s, px));
                let color = if label.active {
                    style.text
                } else {
                    style.inactive_text
                };
                draw_text(
                    &mut canvas,
                    cw,
                    ch,
                    font,
                    &shown,
                    px,
                    text_x,
                    label_cy + half_line(font, px),
                    [color[0], color[1], color[2]],
                );
            }
        }
    }

    let mut rgba = Vec::with_capacity(canvas.len() * 4);
    for pixel in &canvas {
        for channel in pixel {
            rgba.push((channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
    }
    (rgba, cw, ch)
}

/// How long after a tab change the wheel is ignored, so a spin changes one tab.
const TAB_SCROLL_COOLDOWN: Duration = Duration::from_millis(150);

/// The container whose strip is under `at`, among the strips on show, topmost first.
fn strip_container_at(desk: &Desk<Window>, at: (f64, f64)) -> Option<ContainerId> {
    let mut seen: Vec<ContainerId> = Vec::new();
    for entry in desk.top_down() {
        let Some(id) = entry.container else {
            continue;
        };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let container = desk.container(id)?;
        if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
            if tab_strip::contains(tab_strip::strip_rect(area, tabs), at) {
                return Some(id);
            }
        }
    }
    None
}

/// What a pointer over a strip is on.
pub enum StripHit {
    Tab(Window),
    /// The strip, but no tab: the click is still the strip's.
    Strip,
}

/// What is under `at` in the strips of the containers on show, topmost first. `above` is the
/// window the pointer is over, if any: a strip stacked below it is covered and doesn't count,
/// one above it (a window behind the container) does.
pub fn strip_hit(desk: &Desk<Window>, at: (f64, f64), above: Option<&Window>) -> Option<StripHit> {
    let mut seen: Vec<ContainerId> = Vec::new();
    for entry in desk.top_down() {
        if let Some(id) = entry.container.filter(|id| !seen.contains(id)) {
            seen.push(id);
            if let Some(container) = desk.container(id) {
                if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
                    let strip = tab_strip::strip_rect(area, tabs);
                    if tab_strip::contains(strip, at) {
                        let members = desk.members(id);
                        let rects = tab_strip::tab_rects(strip, tabs, members.len());
                        return Some(match tab_strip::tab_at(&rects, at) {
                            Some(index) => match members.get(index) {
                                Some(member) => StripHit::Tab(member.window.clone()),
                                None => StripHit::Strip,
                            },
                            None => StripHit::Strip,
                        });
                    }
                }
            }
        }
        if above.is_some_and(|window| *window == entry.window) {
            return None;
        }
    }
    None
}

impl JffState {
    /// `container-tabs`: the focused window's container as tabs, or tiled by its tree again.
    pub fn toggle_container_tabs(&mut self) {
        let Some(window) = self.focused_window() else {
            return;
        };
        let Some(id) = self.desk.container_of(|w| *w == window) else {
            return;
        };
        let on = self.desk.container(id).is_some_and(|c| c.tabs().is_none());
        self.set_container_tabs(id, on);
    }

    /// Show container `id` as tabs (`on`) or tile it by its tree, and lay it out again.
    pub(crate) fn set_container_tabs(&mut self, id: ContainerId, on: bool) {
        let tabs = on.then(|| self.config.tabs().layout);
        if self.desk.set_container_tabs(id, tabs) {
            self.retile_container(id);
        }
    }

    /// A button went down at `at`. When that is on a tab, its window gets the focus and the tab
    /// is shown (the middle button closes the window instead), and when it is on the rest of a
    /// strip nothing happens. `above` is the window under the pointer: one in front of the
    /// container keeps the click, one behind it does not get it. Returns true when the strip took
    /// the click. Not under a panel, which gets the click itself.
    pub fn tab_click(
        &mut self,
        at: Point<f64, Logical>,
        button: u32,
        above: Option<&Window>,
        serial: Serial,
    ) -> bool {
        if !self.config.tiling_containers() {
            return false;
        }
        if self.layer_under(at, &ABOVE_WINDOWS).is_some()
            || self.layer_popup_under(at, &BELOW_WINDOWS).is_some()
        {
            return false;
        }
        match strip_hit(&self.desk, (at.x, at.y), above) {
            Some(StripHit::Tab(window)) => {
                if button == BTN_MIDDLE {
                    if let Some(toplevel) = window.toplevel().cloned() {
                        self.request_close(&toplevel);
                    }
                } else {
                    self.focus_window(&window);
                    // Taken by the left button it goes with the pointer: the window is carried
                    // like one dragged by its title bar, its tab hidden while it is, and a
                    // click that does not move is only a click.
                    if button == BTN_LEFT {
                        let start_data = GrabStartData {
                            focus: None,
                            button,
                            location: at,
                        };
                        self.start_tile_move(
                            &window,
                            start_data,
                            serial,
                            TileMoveEnd::Release,
                            true,
                        );
                    }
                }
                true
            }
            Some(StripHit::Strip) => true,
            None => false,
        }
    }
}

impl JffState {
    /// Scroll over the strip of a tabbed container shows the next tab (scrolling down) or the
    /// previous one (up), wrapping round: one window per wheel spin or per touchpad gesture, never
    /// more. Returns true when the strip took the event, false when it belongs to
    /// whatever is under the pointer (not under a panel, which gets the scroll itself).
    pub fn tab_scroll(
        &mut self,
        source: AxisSource,
        amount: f64,
        v120: Option<f64>,
        stop: bool,
    ) -> bool {
        if !self.config.tiling_containers() {
            return false;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let at = pointer.current_location();
        if self.layer_under(at, &ABOVE_WINDOWS).is_some()
            || self.layer_popup_under(at, &BELOW_WINDOWS).is_some()
        {
            self.tab_scroll_acc.reset();
            return false;
        }
        let Some(id) = strip_container_at(&self.desk, (at.x, at.y)) else {
            self.tab_scroll_acc.reset();
            return false;
        };
        let steps = match source {
            AxisSource::Wheel | AxisSource::WheelTilt => {
                let notches = v120.unwrap_or(amount * 120.0 / 15.0);
                self.tab_scroll_acc
                    .wheel_paced(notches, Instant::now(), TAB_SCROLL_COOLDOWN)
            }
            _ => self.tab_scroll_acc.touch(amount, stop),
        };
        if steps != 0 {
            self.step_tab(id, steps > 0);
        }
        true
    }

    /// Give the focus to the window after (`forward`) or before the shown one in container
    /// `id`, in tree order, wrapping: the tab of that window is shown.
    fn step_tab(&mut self, id: ContainerId, forward: bool) {
        let Some(window) = self
            .desk
            .container(id)
            .and_then(|container| self.desk.find_by_id(container.focused()))
            .map(|entry| entry.window.clone())
        else {
            return;
        };
        let next = self
            .desk
            .step_in_container(|w| *w == window, forward)
            .map(|entry| entry.window.clone());
        if let Some(next) = next.filter(|next| *next != window) {
            self.focus_window(&next);
        }
    }
}
