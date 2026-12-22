//! The strip of a tabbed container.
//!
//! A container shown as tabs (`snap-bottom`, `container-tabs`, see `desk::Container::tabs`)
//! shows its focused window, which fills what the strip leaves. The strip holds one tab per
//! window, in tree order, with the app's icon and the title. It is painted on the CPU once per
//! change, like a toast, and drawn as a memory buffer right behind the shown window.
//!
//! A tab taken with the left button and moved carries its window like a drag by the title bar
//! (`input::grabs::tile_move`): its tab and picture are left out of the strip while it goes. Let
//! go over its own strip it moves to the place the bar marks there (the tabs are reordered),
//! over the shown tab of its own container it is tiled with it, at an edge or off the container it
//! leaves it.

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
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::input::pointer::GrabStartData;
use smithay::utils::{Logical, Physical, Point, Serial, Transform};

use crate::config::{Config, TabsConfig};
use crate::desk::{ContainerId, Desk, Entry, WindowMode};
use crate::feature::app_icons::{icon_for, scale as scale_icon, Icon, ICON_PX};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, smoothstep, text_width, toplevel_names, Fonts,
    Pixel,
};
use crate::feature::overview_mode::thumb_elements;
use crate::input::grabs::tile_move::TileMoveEnd;
use crate::input::{BTN_LEFT, BTN_MIDDLE};
use crate::ipc::window_is_urgent;
use crate::primitives::overview_grid::Thumb;
use crate::primitives::tab_strip::{self, Tabs};
use crate::primitives::tile_tree::Rect;
use crate::protocol::layer_shell::{Under, ABOVE_WINDOWS, BELOW_WINDOWS};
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
/// The dot of a tab that asks for attention: its radius (px at scale 1), and how strongly its
/// colour tints the whole tab.
const DOT_RADIUS: f32 = 4.0;
const URGENT_TINT: f32 = 0.22;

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
    /// A window of the tab asks for attention (a chat message, a finished build): the tab shows
    /// a dot, which goes when the window gets the keyboard, so it is seen in a hidden tab.
    urgent: bool,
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
            let members = desk.tab_members(container.id());
            let tab_windows = desk.tab_windows(container.id());
            let labels: Vec<Label> = members
                .iter()
                .zip(container.tab_views())
                .enumerate()
                .map(|(i, (entry, tab))| {
                    // A group is urgent when any window in it is, not only the one it names.
                    let urgent = tab_windows.get(i).map_or_else(
                        || window_is_urgent(&entry.window),
                        |windows| windows.iter().any(|e| window_is_urgent(&e.window)),
                    );
                    let (app_id, mut title) = names_of(entry);
                    // A group says how many windows it holds, after the title of the focused one.
                    if tab.count > 1 {
                        let name = if title.is_empty() { &app_id } else { &title };
                        title = format!("{name} ({})", tab.count);
                    }
                    Label {
                        app_id,
                        title,
                        active: tab.active,
                        hidden: carried == Some(&entry.window),
                        urgent,
                    }
                })
                .collect();
            let mut hasher = DefaultHasher::new();
            (strip, tabs, scale.to_bits(), fonts.is_some(), style.radius).hash(&mut hasher);
            for color in [
                style.urgent,
                style.background,
                style.active,
                style.inactive,
                style.text,
                style.inactive_text,
            ] {
                color.map(f32::to_bits).hash(&mut hasher);
            }
            for label in &labels {
                (
                    &label.app_id,
                    &label.title,
                    label.active,
                    label.hidden,
                    label.urgent,
                )
                    .hash(&mut hasher);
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

    /// [`TabStrips::elements`] for a picture of the container, drawn at `scale`: smaller than on
    /// the monitor the strip was painted for.
    pub fn picture_elements(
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
        let corner: Point<i32, Physical> =
            Point::<i32, Logical>::from((painted.at.0 - origin.x, painted.at.1 - origin.y))
                .to_physical_precise_round(scale);
        // The buffer is in pixels of the monitor, the picture in logical ones.
        let zoom = f64::from(painted.at.2) / f64::from(painted.pixels.0.max(1));
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            corner.to_f64(),
            &painted.buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        ) {
            Ok(element) => out.push(JffElement::ScaledMemory(
                RescaleRenderElement::from_element(element, corner, zoom),
            )),
            Err(err) => tracing::warn!("error drawing a tab strip in a picture: {err:?}"),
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
    let tab_windows = desk.tab_windows(container);
    let rects = tab_strip::tab_rects(tab_strip::strip_rect(area, tabs), tabs, tab_windows.len());
    // What the windows of a tab fill when it is shown: the picture is that, shrunk.
    let content = tab_strip::content_rect(area, tabs);
    if content.2 <= 0 || content.3 <= 0 {
        return;
    }
    for (windows, rect) in tab_windows.iter().zip(rects) {
        let Some(room) = tab_strip::thumb_area(rect, tabs) else {
            continue;
        };
        if windows.len() == 1 {
            // A tab that is one window: the picture is the window itself.
            let member = windows[0];
            if carried == Some(&member.window) {
                continue;
            }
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
            continue;
        }
        // A group of tiled windows: the picture is the whole tab, every window where it sits in
        // the content area, all shrunk by the same factor so the tiling keeps its shape.
        let fit = (f64::from(room.2) / f64::from(content.2))
            .min(f64::from(room.3) / f64::from(content.3));
        let whole = (
            (f64::from(content.2) * fit).round() as i32,
            (f64::from(content.3) * fit).round() as i32,
        );
        let origin_of_whole = (
            room.0 + (room.2 - whole.0) / 2,
            room.1 + (room.3 - whole.1) / 2,
        );
        for member in windows {
            if carried == Some(&member.window) {
                continue;
            }
            let size = member.window.geometry().size;
            if size.w <= 0 || size.h <= 0 {
                continue;
            }
            let shown = (
                ((f64::from(size.w) * fit).round() as i32).max(1),
                ((f64::from(size.h) * fit).round() as i32).max(1),
            );
            let thumb = Thumb {
                pos: (
                    origin_of_whole.0 + (f64::from(member.pos.0 - content.0) * fit).round() as i32,
                    origin_of_whole.1 + (f64::from(member.pos.1 - content.1) * fit).round() as i32,
                ),
                size: shown,
                scale: fit,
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

        // A window that asks for attention tints its tab, and a dot at the end of the label row
        // says so where a hidden tab would not.
        if label.urgent {
            let tint = style.urgent;
            for py in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(ch) {
                for px in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(cw) {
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
                            [tint[0], tint[1], tint[2]],
                            URGENT_TINT * tint[3] * cover,
                        );
                    }
                }
            }
        }
        let pad = PAD * scale;
        let dot = if label.urgent {
            DOT_RADIUS * scale
        } else {
            0.0
        };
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
            // The dot takes the end of the row, the title is cut short before it.
            let room = x1
                - pad
                - text_x
                - if dot > 0.0 {
                    2.0 * dot + GAP * scale
                } else {
                    0.0
                };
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
        if label.urgent {
            let dot_x = x1 - pad - dot;
            let dot_color = style.urgent;
            let (rows, cols) = (
                (label_cy - dot).floor() as i32 - 1..(label_cy + dot).ceil() as i32 + 1,
                (dot_x - dot).floor() as i32 - 1..(dot_x + dot).ceil() as i32 + 1,
            );
            for py in rows.start.max(0)..rows.end.min(ch) {
                for px in cols.start.max(0)..cols.end.min(cw) {
                    let d = sd_round_box(
                        px as f32 + 0.5,
                        py as f32 + 0.5,
                        dot_x,
                        label_cy,
                        dot,
                        dot,
                        dot,
                    );
                    let cover = 1.0 - smoothstep(-0.5, 0.5, d);
                    if cover > 0.0 {
                        over(
                            &mut canvas[(py * cw + px) as usize],
                            [dot_color[0], dot_color[1], dot_color[2]],
                            dot_color[3] * cover,
                        );
                    }
                }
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

/// Whether `entry` is a fullscreen window that is drawn over the point `at`. Everything stacked
/// below it is hidden there, a tab strip included, even the strip of the container the
/// fullscreen window itself is a member of: that strip is not on show while the window covers
/// it, so it must neither take the click nor the scroll that belongs to the window.
///
/// `areas` are the monitors: a window with a `view` hides its whole monitor, bars included.
fn fullscreen_over(entry: &Entry<Window>, at: (f64, f64), areas: &[Rect]) -> bool {
    if entry.mode != WindowMode::Fullscreen {
        return false;
    }
    let area = areas
        .iter()
        .copied()
        .find(|area| entry.view_display_on(*area).is_some());
    tab_strip::contains(entry.cover_rect(area.unwrap_or_default()), at)
}

/// The container whose strip is under `at`, among the strips on show, topmost first. `above` is
/// the window the pointer is over, as for [`strip_hit`]: a strip stacked below it is covered.
fn strip_container_at(
    desk: &Desk<Window>,
    at: (f64, f64),
    above: Option<&Window>,
    areas: &[Rect],
) -> Option<ContainerId> {
    let mut seen: Vec<ContainerId> = Vec::new();
    for entry in desk.top_down() {
        // A fullscreen window over `at` hides every strip at that point, its own included.
        if fullscreen_over(entry, at, areas) {
            return None;
        }
        if let Some(id) = entry.container.filter(|id| !seen.contains(id)) {
            seen.push(id);
            let container = desk.container(id)?;
            if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
                if tab_strip::contains(tab_strip::strip_rect(area, tabs), at) {
                    return Some(id);
                }
            }
        }
        if above.is_some_and(|window| *window == entry.window) {
            return None;
        }
    }
    None
}

/// What a pointer over a strip is on.
pub enum StripHit {
    Tab(Window),
    /// The tab of a group of tiled windows: the window is the one it has focused, and the tab
    /// is carried as a whole.
    Group(Window),
    /// The strip, but no tab: the click is still the strip's.
    Strip,
}

/// What is under `at` in the strips of the containers on show, topmost first. `above` is the
/// window the pointer is over, if any: a strip stacked below it is covered and doesn't count,
/// one above it (a window behind the container) does.
pub fn strip_hit(
    desk: &Desk<Window>,
    at: (f64, f64),
    above: Option<&Window>,
    areas: &[Rect],
) -> Option<StripHit> {
    let mut seen: Vec<ContainerId> = Vec::new();
    for entry in desk.top_down() {
        // A fullscreen window over `at` covers every strip at that point, the strip of its own
        // container too: the click is the window's, not the strip's.
        if fullscreen_over(entry, at, areas) {
            return None;
        }
        if let Some(id) = entry.container.filter(|id| !seen.contains(id)) {
            seen.push(id);
            if let Some(container) = desk.container(id) {
                if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
                    let strip = tab_strip::strip_rect(area, tabs);
                    if tab_strip::contains(strip, at) {
                        let members = desk.tab_members(id);
                        let rects = tab_strip::tab_rects(strip, tabs, members.len());
                        return Some(match tab_strip::tab_at(&rects, at) {
                            Some(index) => match members.get(index) {
                                Some(member) if container.group_of(member.id).is_some() => {
                                    StripHit::Group(member.window.clone())
                                }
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

/// [`tab_slot`] for a point over the strip itself: the place a window let go there takes as a
/// tab of its own, and the bar that marks it. `None` over the rest of the container.
pub fn strip_slot(desk: &Desk<Window>, id: ContainerId, p: (f64, f64)) -> Option<(usize, Rect)> {
    let container = desk.container(id)?;
    let (tabs, area) = (container.tabs()?, container.area()?);
    if !tab_strip::contains(tab_strip::strip_rect(area, tabs), p) {
        return None;
    }
    tab_slot(desk, id, p)
}

/// Where a container carried to the point `p` of the tabbed container `id` would become a tab:
/// the place in the strip (before the tab under the pointer for its first half, after it for
/// its second, last past the tabs) and the bar that marks it. Over the rest of the container
/// it is the place after the shown tab, and the mark is what the strip leaves of the area.
/// `None` for a point outside the container, and for a container that is not tabbed or not
/// laid out.
pub fn tab_slot(desk: &Desk<Window>, id: ContainerId, p: (f64, f64)) -> Option<(usize, Rect)> {
    let container = desk.container(id)?;
    let (tabs, area) = (container.tabs()?, container.area()?);
    if !tab_strip::contains(area, p) {
        return None;
    }
    let views = container.tab_views();
    let strip = tab_strip::strip_rect(area, tabs);
    if !tab_strip::contains(strip, p) {
        let shown = views
            .iter()
            .position(|tab| tab.active)
            .map_or(views.len(), |i| i + 1);
        return Some((shown, tab_strip::content_rect(area, tabs)));
    }
    let vertical = tabs.position.vertical();
    // A bar across the strip, `MARK` thick, on the near or far edge of `tab`.
    let mark = |tab: Rect, near: bool| -> Rect {
        if vertical {
            let y = if near { tab.1 } else { tab.1 + tab.3 };
            (tab.0, y - MARK / 2, tab.2, MARK)
        } else {
            let x = if near { tab.0 } else { tab.0 + tab.2 };
            (x - MARK / 2, tab.1, MARK, tab.3)
        }
    };
    let rects = tab_strip::tab_rects(strip, tabs, views.len());
    match tab_strip::tab_at(&rects, p) {
        Some(i) => {
            let tab = rects[i];
            let (at, mid) = if vertical {
                (p.1, f64::from(tab.1) + f64::from(tab.3) / 2.0)
            } else {
                (p.0, f64::from(tab.0) + f64::from(tab.2) / 2.0)
            };
            let before = at < mid;
            Some((if before { i } else { i + 1 }, mark(tab, before)))
        }
        None => rects.last().map(|tab| (views.len(), mark(*tab, false))),
    }
}

/// How thick the bar is that marks the place of a tab dropped on a strip.
const MARK: i32 = 4;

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
        let hit = strip_hit(&self.desk, (at.x, at.y), above, &self.output_rects());
        if hit.is_some() {
            // A click outside a menu closes it, and the menu's grab does not see this one.
            self.end_popup_grab();
        }
        match hit {
            Some(StripHit::Tab(window)) => {
                self.tab_pressed(&window, false, at, button, serial);
                true
            }
            Some(StripHit::Group(window)) => {
                self.tab_pressed(&window, true, at, button, serial);
                true
            }
            Some(StripHit::Strip) => true,
            None => false,
        }
    }

    /// A button went down on the tab of `window`, which is the focused window of a group of
    /// tiled windows with `group`.
    fn tab_pressed(
        &mut self,
        window: &Window,
        group: bool,
        at: Point<f64, Logical>,
        button: u32,
        serial: Serial,
    ) {
        if button == BTN_MIDDLE {
            if let Some(toplevel) = window.toplevel().cloned() {
                self.request_close(&toplevel);
            }
            return;
        }
        // Taken by the left button it goes with the pointer: the window is carried like one
        // dragged by its title bar, its tab hidden while it is, and a click that does not move
        // is only a click. The tab of a group takes all of its windows with it. The shown tab
        // stays where it is while the tab goes, so it can be let go on it and tiled with it:
        // the grab gives the focus to the tab when it ends.
        if button != BTN_LEFT {
            self.focus_window(window);
        }
        if button == BTN_LEFT {
            let start_data = GrabStartData {
                focus: None,
                button,
                location: at,
            };
            let started =
                self.start_tile_move(window, start_data, serial, TileMoveEnd::Release, true);
            if !started {
                self.focus_window(window);
            }
            if started && group {
                if let Some(carry) = self.tile_carry.as_mut() {
                    carry.whole = true;
                }
            }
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
        let behind = match self.under(at) {
            Some(Under::Window(window, ..)) => Some(window),
            _ => None,
        };
        let Some(id) = strip_container_at(
            &self.desk,
            (at.x, at.y),
            behind.as_ref(),
            &self.output_rects(),
        ) else {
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

    /// Give the focus to the window of the tab after (`forward`) or before the shown one in
    /// container `id`, in the order of the strip, wrapping: that tab is shown, and a group
    /// has the focus on the window it had.
    fn step_tab(&mut self, id: ContainerId, forward: bool) {
        let Some(tabs) = self
            .desk
            .container(id)
            .map(|container| container.tab_views())
        else {
            return;
        };
        let count = tabs.len();
        let Some(shown) = tabs.iter().position(|tab| tab.active).filter(|_| count > 1) else {
            return;
        };
        let to = if forward {
            (shown + 1) % count
        } else {
            (shown + count - 1) % count
        };
        let next = self
            .desk
            .find_by_id(tabs[to].window)
            .map(|entry| entry.window.clone());
        if let Some(next) = next {
            self.focus_window(&next);
        }
    }
}
