//! The strip of a tabbed container.
//!
//! A container shown as tabs (`snap-bottom`, `container-tabs`, see `desk::Container::tabs`)
//! shows its focused window, which fills what the strip leaves. The strip holds one tab per
//! window, in tree order, with the app's icon and the title. It is painted on the CPU once per
//! change, like a toast, and drawn as a memory buffer right behind the shown window.
//!
//! With `style "glass"` the tabs are cards with the blurred wallpaper behind them, and the
//! highlight slides from tab to tab. On the desk such a strip is drawn in layers (`Glass`),
//! everywhere else (the overview, pictures) as the one picture of it all.
//!
//! A tab taken with the left button and moved carries its window like a drag by the title bar
//! (`input::grabs::tile_move`): its tab and picture are left out of the strip while it goes. Let
//! go over its own strip it moves to the place the bar marks there (the tabs are reordered),
//! over the shown tab of its own container it is tiled with it, at an edge or off the container it
//! leaves it.

use std::cell::OnceCell;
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
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::input::pointer::GrabStartData;
use smithay::utils::{Logical, Physical, Point, Rectangle, Serial, Transform};

use crate::config::{Blur, Config, TabsConfig};
use crate::desk::{ContainerId, Desk, Entry, WindowMode};
use crate::feature::app_icons::{icon_for, scale as scale_icon, Icon, ICON_PX};
use crate::feature::osd::{
    draw_text, elide, half_line, over, sd_round_box, smoothstep, text_width, toplevel_names, Fonts,
    Pixel,
};
use crate::feature::overview_mode::{thumb_elements, thumb_elements_masked, thumb_rounding};
use crate::input::grabs::tile_move::TileMoveEnd;
use crate::input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::ipc::window_is_urgent;
use crate::primitives::overview_grid::Thumb;
use crate::primitives::tab_strip::{self, TabStyle, Tabs};
use crate::primitives::tile_tree::Rect;
use crate::protocol::layer_shell::{Under, ABOVE_WINDOWS, BELOW_WINDOWS};
use crate::protocol::toplevel_icon;
use crate::render::effects::blur::BlurOptions;
use crate::render::effects::framebuffer_effect::{FramebufferEffectElement, WallpaperSnapshot};
use crate::render::effects::rounded::Rounding;
use crate::render::elements::JffElement;
use crate::render::private;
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
    /// What is painted on, kept: getting that much memory from the system takes longer than the
    /// painting.
    canvas: Vec<Pixel>,
}

struct Painted {
    /// What all of it was painted from: painted again whole when this changes.
    key: u64,
    /// What each tab shows. Only the tabs that change are painted again: a title can change
    /// many times a second.
    tabs: Vec<u64>,
    /// The tabs of a flat strip. Of a glass one its icons and titles, in front of `glass`.
    front: MemoryRenderBuffer,
    /// The whole glass strip in one picture, made when asked for.
    whole: OnceCell<MemoryRenderBuffer>,
    /// The strip in the shared space.
    at: Rect,
    /// The size of the picture, in its own pixels (the strip's size at the monitor's scale).
    pixels: (i32, i32),
    glass: Option<Glass>,
}

impl Painted {
    fn picture(&self) -> &MemoryRenderBuffer {
        let Some(glass) = &self.glass else {
            return &self.front;
        };
        self.whole.get_or_init(|| {
            let (width, height) = self.pixels;
            let mut all = bytes_of(&glass.cards);
            if let Some(active) = glass.active {
                let scale = f64::from(width) / f64::from(self.at.2.max(1));
                let at = |v: i32| (f64::from(v) * scale).round() as i32;
                let corner = (at(active.0 - self.at.0), at(active.1 - self.at.1));
                put_over(
                    &mut all,
                    (width, height),
                    &glass.highlight,
                    corner,
                    glass.highlight_pixels,
                );
            }
            put_over(
                &mut all,
                (width, height),
                &self.front,
                (0, 0),
                (width, height),
            );
            buffer_from(&all, width, height)
        })
    }
}

/// What a glass strip has behind its labels, front to back: the highlight, the cards and their
/// blur.
struct Glass {
    /// What the cards were painted from. The titles change far more often than they do.
    key: u64,
    highlight: MemoryRenderBuffer,
    /// The size of `highlight` on the desk: another one is painted when the cards resize.
    highlight_size: (i32, i32),
    highlight_pixels: (i32, i32),
    cards: MemoryRenderBuffer,
    /// The blur behind each card that is drawn.
    blurs: Vec<(Id, Rect)>,
    /// The card with the highlight.
    active: Option<Rect>,
    /// Where the highlight comes from and when it left.
    slide: Option<(Rect, Instant)>,
}

impl Glass {
    /// Where the highlight is at `now`.
    fn highlight_at(&self, now: Instant) -> Option<[f64; 4]> {
        let to = self.active?;
        let (from, elapsed) = match self.slide {
            Some((from, since)) => (from, now.saturating_duration_since(since)),
            None => (to, tab_strip::SLIDE),
        };
        Some(tab_strip::slide(from, to, elapsed))
    }

    /// Move the highlight to the card at `active`: it slides there when `slides` and it keeps
    /// its size.
    fn highlight_to(&mut self, active: Option<Rect>, look: &Look<'_>, slides: bool) {
        if self.active == active {
            return;
        }
        let size = active.map_or((1, 1), |rect| (rect.2, rect.3));
        let now = Instant::now();
        let from = if slides && self.highlight_size == size && active.is_some() {
            self.highlight_at(now)
        } else {
            None
        };
        self.slide = from
            .map(|at| at.map(|v| v.round() as i32))
            .map(|at| ((at[0], at[1], at[2], at[3]), now));
        self.active = active;
        if self.highlight_size != size {
            (self.highlight, self.highlight_pixels) = paint_highlight(look, active);
            self.highlight_size = size;
        }
    }

    fn sliding(&self, now: Instant) -> bool {
        self.slide
            .is_some_and(|(_, since)| now.saturating_duration_since(since) < tab_strip::SLIDE)
    }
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

impl Label {
    fn key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.app_id, &self.title).hash(&mut hasher);
        (self.active, self.hidden, self.urgent).hash(&mut hasher);
        hasher.finish()
    }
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
            (strip, area, tabs, scale.to_bits(), style.radius).hash(&mut hasher);
            (fonts.is_some(), config.blur().off, labels.len()).hash(&mut hasher);
            for color in [
                style.urgent,
                style.background,
                style.active,
                style.inactive,
                style.text,
                style.inactive_text,
                style.glass.active,
                style.glass.inactive,
                style.glass.active_rim,
                style.glass.rim,
                style.glass.text,
                style.glass.inactive_text,
            ] {
                color.map(f32::to_bits).hash(&mut hasher);
            }
            let key = hasher.finish();
            for label in &labels {
                (label.hidden, label.urgent).hash(&mut hasher);
            }
            let cards_key = hasher.finish();
            let tab_keys: Vec<u64> = labels.iter().map(Label::key).collect();
            let before = self.painted.get(&container.id()).filter(|p| p.key == key);
            let changed: Vec<bool> = tab_keys
                .iter()
                .enumerate()
                .map(|(i, key)| before.is_none_or(|p| p.tabs.get(i) != Some(key)))
                .collect();
            if before.is_some() && !changed.contains(&true) {
                continue;
            }
            crate::zone!("tabs: paint");
            let icons: Vec<Option<Arc<Icon>>> = members
                .iter()
                .zip(&labels)
                .map(|(entry, label)| icon_of(entry, &label.app_id))
                .collect();
            let look = Look {
                strip,
                rects: tab_strip::tab_rects(area, tabs, labels.len()),
                tabs,
                style: &style,
                scale: scale as f32,
                solid: config.blur().off,
            };
            let before = self.painted.remove(&container.id());
            let same = before.as_ref().is_some_and(|p| p.key == key);
            // The room of the picture is most of a card, and a title or the focus is not in it.
            let titles_only = same
                && tabs.position.vertical()
                && tabs.height >= ICON_SIDE as i32 + 4
                && before
                    .as_ref()
                    .and_then(|p| p.glass.as_ref())
                    .is_some_and(|glass| glass.key == cards_key);
            let canvas = &mut self.canvas;
            let (width, height) =
                paint(canvas, fonts, &labels, &icons, &look, &changed, titles_only);
            let (front, glass) = match before {
                Some(before) => (Some(before.front).filter(|_| same), before.glass),
                None => (None, None),
            };
            let front = match front {
                Some(mut front) => {
                    let areas = look
                        .rects
                        .iter()
                        .zip(&changed)
                        .filter(|(_, changed)| **changed)
                        .filter_map(|(rect, _)| {
                            look.pixels_of(look.painted(*rect, titles_only), (width, height))
                        });
                    copy_areas(&mut front, canvas, width, areas.collect());
                    front
                }
                None => buffer_of(canvas, width, height),
            };
            let glass = (tabs.style == TabStyle::Glass).then(|| {
                let slides = config.window_animations();
                let active = labels
                    .iter()
                    .zip(&look.rects)
                    .find(|(label, _)| label.active && !label.hidden)
                    .map(|(_, rect)| *rect);
                let mut glass = match glass {
                    Some(glass) if glass.key == cards_key => glass,
                    before => paint_glass(canvas, &look, &labels, cards_key, before),
                };
                glass.highlight_to(active, &look, slides);
                glass
            });
            self.painted.insert(
                container.id(),
                Painted {
                    key,
                    tabs: tab_keys,
                    front,
                    whole: OnceCell::new(),
                    at: strip,
                    pixels: (width, height),
                    glass,
                },
            );
        }
    }

    /// Whether a highlight is on its way to another tab.
    pub fn animating(&self, now: Instant) -> bool {
        self.painted
            .values()
            .filter_map(|painted| painted.glass.as_ref())
            .any(|glass| glass.sliding(now))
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
            .map(|painted| (painted.picture(), painted.at, painted.pixels))
    }

    /// The strip of `container` as a frame element, if it has one painted. Call it right after
    /// the elements of the container's shown window: the strip goes behind them. `blur` is
    /// what the glass has behind it, of the wallpaper copy in `snapshot` when there is one.
    pub fn elements(
        &self,
        renderer: &mut GlesRenderer,
        container: ContainerId,
        origin: Point<i32, Logical>,
        scale: f64,
        radius: i32,
        blur: Option<Blur>,
        snapshot: Option<&WallpaperSnapshot>,
        out: &mut Vec<JffElement>,
    ) {
        let Some(painted) = self.painted.get(&container) else {
            return;
        };
        if private::hides_tabs_of(container) {
            return;
        }
        let mut push =
            |renderer: &mut GlesRenderer, buffer: &MemoryRenderBuffer, x: f64, y: f64| {
                let loc: Point<f64, Physical> = (
                    (x - f64::from(origin.x)) * scale,
                    (y - f64::from(origin.y)) * scale,
                )
                    .into();
                match MemoryRenderBufferRenderElement::from_buffer(
                    &mut *renderer,
                    loc,
                    buffer,
                    None,
                    None,
                    None,
                    Kind::Unspecified,
                ) {
                    Ok(element) => out.push(JffElement::Memory(element)),
                    Err(err) => tracing::warn!("error drawing a tab strip: {err:?}"),
                }
            };
        let (x, y) = (f64::from(painted.at.0), f64::from(painted.at.1));
        let Some(glass) = &painted.glass else {
            push(renderer, &painted.front, x, y);
            return;
        };
        push(renderer, &painted.front, x, y);
        if let Some(at) = glass.highlight_at(Instant::now()) {
            push(renderer, &glass.highlight, at[0], at[1]);
        }
        push(renderer, &glass.cards, x, y);
        let Some(blur) = blur else {
            return;
        };
        for (id, card) in &glass.blurs {
            let local = Rectangle::<i32, Logical>::new(
                (card.0 - origin.x, card.1 - origin.y).into(),
                (card.2, card.3).into(),
            );
            let mask = Rounding::new(renderer, local, radius.min(card.2 / 2).min(card.3 / 2));
            let element = FramebufferEffectElement::for_rect(
                id.clone(),
                local,
                BlurOptions::from(blur),
                mask,
                1.0,
            );
            out.push(JffElement::from(element.with_wallpaper_source(snapshot)));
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
        if private::hides_tabs_of(container) {
            return;
        }
        let corner: Point<i32, Physical> =
            Point::<i32, Logical>::from((painted.at.0 - origin.x, painted.at.1 - origin.y))
                .to_physical_precise_round(scale);
        // The buffer is in pixels of the monitor, the picture in logical ones.
        let zoom = f64::from(painted.at.2) / f64::from(painted.pixels.0.max(1));
        match MemoryRenderBufferRenderElement::from_buffer(
            &mut *renderer,
            corner.to_f64(),
            painted.picture(),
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
/// the overview. `radius` rounds the corners of the windows, and of the tabs.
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
    let rects = tab_strip::tab_rects(area, tabs, tab_windows.len());
    // What the windows of a tab fill when it is shown: the picture is that, shrunk.
    let content = tab_strip::content_rect(area, tabs);
    if content.2 <= 0 || content.3 <= 0 {
        return;
    }
    let mut draw = |renderer: &mut GlesRenderer, window: &Window, thumb: &Thumb, clip: Rect| {
        if tabs.style == TabStyle::Flat {
            thumb_elements(renderer, window, thumb, origin, None, radius, out, None);
            return;
        }
        // In glass the corners follow those of the card, however small the picture is.
        let rounding = thumb_rounding(renderer, clip, origin, card_inner_radius(radius));
        thumb_elements_masked(
            renderer, window, thumb, origin, None, rounding, 1.0, out, None,
        );
    };
    for (windows, rect) in tab_windows.iter().zip(rects) {
        let Some(room) = tab_strip::thumb_area(rect, tabs) else {
            continue;
        };
        for (window, thumb, clip) in tab_pictures(windows, room, content, tabs.style) {
            if carried != Some(&window) {
                draw(renderer, &window, &thumb, clip);
            }
        }
    }
}

/// The pictures of the `windows` of a tab in the `room` its card has for them, each with what of
/// it is seen on a glass card. `content` is what the windows of a tab fill when it is shown.
pub(crate) fn tab_pictures(
    windows: &[&Entry<Window>],
    room: Rect,
    content: Rect,
    style: TabStyle,
) -> Vec<(Window, Thumb, Rect)> {
    let sized = windows.iter().filter_map(|member| {
        let size = member.window.geometry().size;
        (size.w > 0 && size.h > 0).then_some((member, size))
    });
    if windows.len() == 1 {
        // A tab that is one window: the picture is the window itself.
        return sized
            .map(|(member, size)| {
                let (at, scale) = tab_strip::picture(room, (size.w, size.h), style);
                let thumb = Thumb {
                    pos: (at.0, at.1),
                    size: (at.2, at.3),
                    scale,
                };
                (member.window.clone(), thumb, room)
            })
            .collect();
    }
    if content.2 <= 0 || content.3 <= 0 {
        return Vec::new();
    }
    // A group of tiled windows: the picture is the whole tab, every window where it sits in
    // the content area, all shrunk by the same factor so the tiling keeps its shape.
    let fit =
        (f64::from(room.2) / f64::from(content.2)).min(f64::from(room.3) / f64::from(content.3));
    let small = |length: i32| (f64::from(length) * fit).round() as i32;
    let corner = (
        room.0 + (room.2 - small(content.2)) / 2,
        room.1 + (room.3 - small(content.3)) / 2,
    );
    sized
        .map(|(member, size)| {
            let thumb = Thumb {
                pos: (
                    corner.0 + small(member.pos.0 - content.0),
                    corner.1 + small(member.pos.1 - content.1),
                ),
                size: (small(size.w).max(1), small(size.h).max(1)),
                scale: fit,
            };
            (member.window.clone(), thumb, thumb.rect())
        })
        .collect()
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

/// What a strip is painted with.
struct Look<'a> {
    strip: Rect,
    /// The tabs in `strip`.
    rects: Vec<Rect>,
    tabs: Tabs,
    style: &'a TabsConfig,
    /// Pixels per logical pixel.
    scale: f32,
    /// Nothing is blurred behind the glass: it has to be denser for the titles to be read.
    solid: bool,
}

impl Look<'_> {
    /// What is painted of the tab at `rect`: all of it, or the row of its title alone, which
    /// ends before the edge of the picture.
    fn painted(&self, rect: Rect, title_only: bool) -> Rect {
        if title_only {
            (rect.0, rect.1, rect.2, self.tabs.height.min(rect.3) - 1)
        } else {
            rect
        }
    }

    /// `rect` in the pixels of the picture, which has `size`. `None` when it is outside.
    fn pixels_of(&self, rect: Rect, size: (i32, i32)) -> Option<Rect> {
        let at = |v: i32| v as f32 * self.scale;
        let (x, y) = (rect.0 - self.strip.0, rect.1 - self.strip.1);
        let left = (at(x).floor() as i32).max(0);
        let top = (at(y).floor() as i32).max(0);
        let right = (at(x + rect.2).ceil() as i32).min(size.0);
        let bottom = (at(y + rect.3).ceil() as i32).min(size.1);
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    }
}

/// The corner of a picture on a card with corners of `radius`.
pub fn card_inner_radius(radius: i32) -> i32 {
    (radius - tab_strip::CARD_PAD).max(4)
}

fn to_bytes(pixel: &Pixel) -> [u8; 4] {
    // most of a strip is empty
    if *pixel == [0.0; 4] {
        return [0; 4];
    }
    pixel.map(|channel| (channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

fn buffer_of(canvas: &[Pixel], width: i32, height: i32) -> MemoryRenderBuffer {
    let mut rgba = vec![0u8; canvas.len() * 4];
    // Neighbours are mostly the same.
    let (mut last, mut bytes) = ([0.0; 4], [0u8; 4]);
    for (pixel, out) in canvas.iter().zip(rgba.chunks_exact_mut(4)) {
        if *pixel != last {
            last = *pixel;
            bytes = to_bytes(pixel);
        }
        out.copy_from_slice(&bytes);
    }
    buffer_from(&rgba, width, height)
}

fn buffer_from(rgba: &[u8], width: i32, height: i32) -> MemoryRenderBuffer {
    MemoryRenderBuffer::from_slice(
        rgba,
        Fourcc::Abgr8888,
        (width, height),
        1,
        Transform::Normal,
        None,
    )
}

/// Copy `areas` of `canvas` into `buffer`, both `width` wide. Only they go to the GPU again.
fn copy_areas(buffer: &mut MemoryRenderBuffer, canvas: &[Pixel], width: i32, areas: Vec<Rect>) {
    let drawn = buffer.render().draw(|bytes| {
        for &(x, y, w, h) in &areas {
            for row in y..y + h {
                let from = (row * width + x) as usize;
                let pixels = &canvas[from..from + w as usize];
                let bytes = &mut bytes[from * 4..(from + w as usize) * 4];
                for (pixel, bytes) in pixels.iter().zip(bytes.chunks_exact_mut(4)) {
                    bytes.copy_from_slice(&to_bytes(pixel));
                }
            }
        }
        let damage = areas
            .iter()
            .map(|&(x, y, w, h)| Rectangle::new((x, y).into(), (w, h).into()));
        Ok::<_, std::convert::Infallible>(damage.collect())
    });
    let Ok(()) = drawn;
}

fn bytes_of(buffer: &MemoryRenderBuffer) -> Vec<u8> {
    let mut copy = Vec::new();
    let read = buffer.clone().render().draw(|bytes| {
        copy.extend_from_slice(bytes);
        Ok::<_, std::convert::Infallible>(Vec::new())
    });
    let Ok(()) = read;
    copy
}

/// Put `above`, of `above_size`, over the premultiplied `under` with its corner at `at`.
fn put_over(
    under: &mut [u8],
    size: (i32, i32),
    above: &MemoryRenderBuffer,
    at: (i32, i32),
    above_size: (i32, i32),
) {
    let above = bytes_of(above);
    for y in at.1.max(0)..(at.1 + above_size.1).min(size.1) {
        for x in at.0.max(0)..(at.0 + above_size.0).min(size.0) {
            let from = (((y - at.1) * above_size.0 + x - at.0) * 4) as usize;
            let to = ((y * size.0 + x) * 4) as usize;
            let keep = 255 - u32::from(above[from + 3]);
            if keep == 255 {
                continue;
            }
            for c in 0..4 {
                let sum =
                    u32::from(above[from + c]) + (u32::from(under[to + c]) * keep + 127) / 255;
                under[to + c] = sum.min(255) as u8;
            }
        }
    }
}

/// A glass card in the pixels of `canvas` (`width` wide): `fill`, lit from above, a thin `rim`
/// and, with `shadow`, a soft one around it.
struct Card {
    /// x, y, width and height.
    at: [f32; 4],
    radius: f32,
    scale: f32,
    fill: [f32; 4],
    rim: [f32; 4],
    shadow: bool,
}

impl Card {
    /// The pixels of row `py` that are so far from the edge that only the fill shows, with a
    /// rim of `line` pixels.
    fn inside(&self, py: i32, line: f32) -> std::ops::Range<i32> {
        let [x, y, w, h] = self.at;
        let row = py as f32 + 0.5;
        let from_edge = (row - y).min(y + h - row);
        let rim = line + 1.0;
        if from_edge < rim {
            return 0..0;
        }
        let side = if from_edge >= self.radius {
            rim
        } else {
            rim.max(self.radius)
        };
        (x + side).ceil() as i32..(x + w - side).floor() as i32
    }

    fn paint(&self, canvas: &mut [Pixel], width: i32) {
        let height = canvas.len() as i32 / width.max(1);
        let [x, y, w, h] = self.at;
        let (hw, hh) = (w / 2.0, h / 2.0);
        let reach = if self.shadow { 5.0 * self.scale } else { 1.0 };
        let radius = self.radius.min(hw).min(hh);
        let rows = ((y - reach).floor() as i32).max(0)..((y + h + reach).ceil() as i32).min(height);
        let cols = ((x - reach).floor() as i32).max(0)..((x + w + reach).ceil() as i32).min(width);
        let line = self.scale.max(1.0);
        for py in rows {
            // lighter towards the top, as glass is under a light
            let light = 1.0 - ((py as f32 + 0.5 - y) / h).clamp(0.0, 1.0);
            let inside = self.inside(py, line);
            let inside = inside.start.max(cols.start)..inside.end.min(cols.end);
            let (left, right) = if inside.is_empty() {
                (cols.clone(), 0..0)
            } else {
                let row = (py * width) as usize;
                let span = &mut canvas[row + inside.start as usize..row + inside.end as usize];
                let [r, g, b, a] = self.fill;
                // Most of a card is one colour per row.
                let (mut before, mut after) = ([f32::NAN; 4], [0.0; 4]);
                for pixel in span {
                    if *pixel != before {
                        before = *pixel;
                        over(pixel, [r, g, b], a);
                        over(pixel, [1.0; 3], 0.07 * light * light);
                        after = *pixel;
                    } else {
                        *pixel = after;
                    }
                }
                (cols.start..inside.start, inside.end..cols.end)
            };
            for px in left.chain(right) {
                let d = sd_round_box(
                    px as f32 + 0.5,
                    py as f32 + 0.5,
                    x + hw,
                    y + hh,
                    hw,
                    hh,
                    radius,
                );
                let pixel = &mut canvas[(py * width + px) as usize];
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if self.shadow && cover < 1.0 {
                    let fade = (1.0 - d.max(0.0) / reach).clamp(0.0, 1.0);
                    over(pixel, [0.0; 3], 0.22 * fade * fade * (1.0 - cover));
                }
                if cover <= 0.0 {
                    continue;
                }
                let [r, g, b, a] = self.fill;
                over(pixel, [r, g, b], a * cover);
                over(pixel, [1.0; 3], 0.07 * light * light * cover);
                let ring = (cover - (0.5 - (d + line)).clamp(0.0, 1.0)).max(0.0);
                let [r, g, b, a] = self.rim;
                over(pixel, [r, g, b], a * (0.55 + 0.45 * light) * ring);
            }
        }
    }
}

fn dense(look: &Look<'_>, mut color: [f32; 4]) -> [f32; 4] {
    if look.solid {
        color[3] = 1.0 - (1.0 - color[3]) * 0.25;
    }
    color
}

/// The highlight of the card at `active` and its size in pixels.
fn paint_highlight(look: &Look<'_>, active: Option<Rect>) -> (MemoryRenderBuffer, (i32, i32)) {
    let Some(rect) = active else {
        return (buffer_of(&[[0.0; 4]], 1, 1), (1, 1));
    };
    let glass = &look.style.glass;
    let (w, h) = (rect.2 as f32 * look.scale, rect.3 as f32 * look.scale);
    let (width, height) = ((w.ceil() as i32).max(1), (h.ceil() as i32).max(1));
    let mut lit: Vec<Pixel> = vec![[0.0; 4]; (width * height) as usize];
    Card {
        at: [0.0, 0.0, w, h],
        radius: look.style.radius as f32 * look.scale,
        scale: look.scale,
        fill: dense(look, glass.active),
        rim: glass.active_rim,
        shadow: false,
    }
    .paint(&mut lit, width);
    (buffer_of(&lit, width, height), (width, height))
}

/// The cards of a glass strip. `before` is the strip as it was: its blurs keep their ids and
/// its highlight stays where it is, see [`Glass::highlight_to`].
fn paint_glass(
    cards: &mut Vec<Pixel>,
    look: &Look<'_>,
    labels: &[Label],
    key: u64,
    before: Option<Glass>,
) -> Glass {
    crate::zone!("tabs: paint cards");
    let (strip, scale, style) = (look.strip, look.scale, look.style);
    let width = ((strip.2 as f32 * scale).round() as i32).max(1);
    let height = ((strip.3 as f32 * scale).round() as i32).max(1);
    let glass = &style.glass;
    let radius = style.radius as f32 * scale;
    let place = |rect: Rect| {
        [
            (rect.0 - strip.0) as f32 * scale,
            (rect.1 - strip.1) as f32 * scale,
            rect.2 as f32 * scale,
            rect.3 as f32 * scale,
        ]
    };
    cards.clear();
    cards.resize((width * height) as usize, [0.0; 4]);
    let mut shown = Vec::new();
    for (rect, label) in look.rects.iter().zip(labels) {
        if label.hidden {
            continue;
        }
        Card {
            at: place(*rect),
            radius,
            scale,
            fill: dense(look, glass.inactive),
            rim: glass.rim,
            shadow: true,
        }
        .paint(cards, width);
        if label.urgent {
            let [r, g, b, a] = style.urgent;
            Card {
                at: place(*rect),
                radius,
                scale,
                fill: [r, g, b, a * URGENT_TINT],
                rim: [r, g, b, a * 0.7],
                shadow: false,
            }
            .paint(cards, width);
        }
        shown.push(*rect);
    }
    let (active, slide, old_blurs) = match before {
        Some(before) => (before.active, before.slide, before.blurs),
        None => (None, None, Vec::new()),
    };
    // Painted here too: the colours may be others.
    let (highlight, highlight_pixels) = paint_highlight(look, active);
    let mut ids = old_blurs.into_iter().map(|(id, _)| id);
    let blurs = shown
        .into_iter()
        .map(|rect| (ids.next().unwrap_or_else(Id::new), rect))
        .collect();
    Glass {
        key,
        highlight,
        highlight_size: active.map_or((1, 1), |rect| (rect.2, rect.3)),
        highlight_pixels,
        cards: buffer_of(cards, width, height),
        blurs,
        active,
        slide,
    }
}

/// The strip as premultiplied RGBA at the scale of `look`. Of a glass strip only what is in
/// front of the cards: the icons, the titles and the room of the pictures. The tabs that are not
/// `wanted` are left out, and of the others all but the titles with `titles_only`.
fn paint(
    canvas: &mut Vec<Pixel>,
    fonts: Option<&Fonts>,
    labels: &[Label],
    icons: &[Option<Arc<Icon>>],
    look: &Look<'_>,
    wanted: &[bool],
    titles_only: bool,
) -> (i32, i32) {
    let (strip, tabs, style, scale) = (look.strip, look.tabs, look.style, look.scale);
    let is_glass = tabs.style == TabStyle::Glass;
    let cw = ((strip.2 as f32 * scale).round() as i32).max(1);
    let ch = ((strip.3 as f32 * scale).round() as i32).max(1);
    let mut empty = [0.0; 4];
    if !is_glass {
        let [r, g, b, a] = style.background;
        over(&mut empty, [r, g, b], a);
    }
    canvas.resize((cw * ch) as usize, empty);
    if titles_only || wanted.contains(&false) {
        // Only what is painted is read again.
        for (rect, _) in look.rects.iter().zip(wanted).filter(|(_, wanted)| **wanted) {
            let Some((x, y, w, h)) = look.pixels_of(look.painted(*rect, titles_only), (cw, ch))
            else {
                continue;
            };
            for row in y..y + h {
                let from = (row * cw + x) as usize;
                canvas[from..from + w as usize].fill(empty);
            }
        }
    } else {
        canvas.fill(empty);
    }
    for (((rect, label), icon), wanted) in look.rects.iter().zip(labels).zip(icons).zip(wanted) {
        if label.hidden || !wanted {
            continue;
        }
        if is_glass && !titles_only {
            // Seen around a picture of another shape, and through a translucent window.
            if let Some(room) = tab_strip::thumb_area(*rect, tabs) {
                Card {
                    at: [
                        (room.0 - strip.0) as f32 * scale,
                        (room.1 - strip.1) as f32 * scale,
                        room.2 as f32 * scale,
                        room.3 as f32 * scale,
                    ],
                    radius: card_inner_radius(style.radius) as f32 * scale,
                    scale,
                    fill: [0.0, 0.0, 0.0, 0.24],
                    rim: [0.0; 4],
                    shadow: false,
                }
                .paint(canvas, cw);
            }
        }
        let fill = if is_glass {
            [0.0; 4]
        } else if label.active {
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
            // glass has its fill in the cards
            if fill[3] <= 0.0 {
                break;
            }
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
        if label.urgent && !is_glass {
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
                let color = match (is_glass, label.active) {
                    (true, true) => style.glass.text,
                    (true, false) => style.glass.inactive_text,
                    (false, true) => style.text,
                    (false, false) => style.inactive_text,
                };
                draw_text(
                    canvas,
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

    (cw, ch)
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
                        let rects = tab_strip::tab_rects(area, tabs, members.len());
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
    let rects = tab_strip::tab_rects(area, tabs, views.len());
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

    /// The strips that are there take the `tabs` block of a new config.
    pub(crate) fn apply_tabs_config(&mut self) {
        let tabbed: Vec<ContainerId> = self
            .desk
            .containers()
            .filter(|container| container.tabs().is_some())
            .map(|container| container.id())
            .collect();
        for id in tabbed {
            self.set_container_tabs(id, true);
        }
    }

    /// Show container `id` as tabs (`on`) or tile it by its tree, and lay it out again.
    pub(crate) fn set_container_tabs(&mut self, id: ContainerId, on: bool) {
        let tabs = on.then(|| self.config.tabs().layout);
        if self.desk.set_container_tabs(id, tabs) {
            self.retile_container(id);
        }
    }

    /// A button went down at `at`. When that is on a tab, its window gets the focus and the tab
    /// is shown (the middle button closes the window instead, the right one takes it out of the
    /// container), and when it is on the rest of a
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
        if button == BTN_RIGHT {
            self.eject(window);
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
