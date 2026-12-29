//! The windows of one app stacked into one item of the overview, and the captions below the items.

use super::plan::window_title;
use super::*;
use crate::primitives::i18n::tr;
use crate::{trf, trn};

/// How far each window of a stack sticks out behind the one in front of it.
pub(super) const STEP: i32 = 12;
/// Room below an item for its caption.
pub(super) const CAPTION_ROOM: i32 = CAPTION_GAP + search_ui::CAPTION_HEIGHT;
const CAPTION_GAP: i32 = 18;
/// How long a stack takes to open and close.
const MOVE_DURATION: Duration = Duration::from_millis(200);

/// The windows of one app that are in no container.
pub(super) struct Stack {
    pub(super) app: String,
    /// Indexes into the visible windows, front to back.
    pub(super) windows: Vec<usize>,
    /// Where the front one goes.
    pub(super) front: Rect,
}

impl Stack {
    pub(super) fn new(app: String, window: usize) -> Self {
        Self {
            app,
            windows: vec![window],
            front: (0, 0, 1, 1),
        }
    }

    /// Where window `depth` of it goes.
    pub(super) fn rect(&self, depth: usize) -> Rect {
        overview::stack_rect(self.front, depth, STEP)
    }

    /// Whether `p` is on one of its windows or on the caption.
    fn contains(&self, p: (f64, f64)) -> bool {
        layout::contains(captioned(self.front), p)
            || (1..self.windows.len()).any(|depth| layout::contains(self.rect(depth), p))
    }
}

/// `rect` with the caption below it.
pub(super) fn captioned(rect: Rect) -> Rect {
    (rect.0, rect.1, rect.2, rect.3 + CAPTION_ROOM)
}

/// Where a thumbnail goes.
#[derive(Clone)]
pub(super) struct Placed {
    pub(super) window: Window,
    pub(super) thumb: Thumb,
    /// The part of it that shows, and how deep in its stack it is.
    pub(super) clip: Rect,
    pub(super) depth: f32,
}

/// What is written under an item.
pub(super) struct CaptionPlan {
    pub(super) picture: MemoryRenderBuffer,
    pub(super) at: (i32, i32),
}

impl Overview {
    /// Whether there is a caption below every item: with the apps stacked, and below what a
    /// search found.
    pub(super) fn captioned(&self) -> bool {
        let stacked = self.opened_stack.is_empty() && !self.one_app;
        self.switcher.is_none() && (stacked || self.search.active())
    }

    /// How far the thumbnails are on their way since a stack opened or closed, 0.0 to 1.0.
    fn moved(&self) -> f64 {
        match &self.moved_from {
            // The easing can end a hair short of 1.0.
            Some((since, _)) if since.elapsed() < MOVE_DURATION => {
                overview::ease_overview(overview::progress(since.elapsed(), MOVE_DURATION))
            }
            _ => 1.0,
        }
    }
}

impl JffState {
    /// Whether `windows` are all of one app and in no container: a single stack would only hide
    /// them.
    pub(super) fn is_one_app(&self, windows: &[Window]) -> bool {
        let app = windows.first().map(app_id_of);
        windows.iter().all(|window| {
            Some(app_id_of(window)) == app && self.desk.container_of(|w| w == window).is_none()
        })
    }

    fn overview_stacks(&self) -> Vec<Stack> {
        let Some(ov) = self.overview.as_ref().filter(|ov| ov.captioned()) else {
            return Vec::new();
        };
        let height = self.config.switcher().thumbnail_height;
        overview_arrangement(ov, height, &self.overview_groups()).stacks
    }

    /// Every thumbnail at its place in the grid, on its way there while a stack opens or closes.
    pub(super) fn overview_placed(&self) -> Vec<Placed> {
        let slots = self.overview_slots();
        let mut placed: Vec<Placed> = slots
            .into_iter()
            .map(|(window, thumb)| Placed {
                window,
                clip: thumb.rect(),
                thumb,
                depth: 0.0,
            })
            .collect();
        for stack in self.overview_stacks() {
            for (depth, i) in stack.windows.iter().enumerate().skip(1) {
                if let Some(placed) = placed.get_mut(*i) {
                    placed.clip = stack.rect(depth);
                    placed.depth = depth as f32;
                }
            }
        }
        let Some(ov) = self.overview.as_ref() else {
            return placed;
        };
        let t = ov.moved();
        if let Some((_, before)) = ov.moved_from.as_ref().filter(|_| t < 1.0) {
            for now in &mut placed {
                let Some(from) = before.iter().find(|from| from.window == now.window) else {
                    continue;
                };
                now.thumb = overview::lerp_thumb(from.thumb, now.thumb, t);
                now.clip = overview::lerp_rect(from.clip, now.clip, t);
                now.depth = overview::lerp(from.depth.into(), now.depth.into(), t) as f32;
            }
        }
        placed
    }

    /// The front window of the stack under `p`, a single window counts too.
    pub(super) fn overview_stack_at(&self, p: Point<f64, Logical>) -> Option<Window> {
        let ov = self.overview.as_ref()?;
        self.overview_stacks()
            .iter()
            .find(|stack| stack.contains((p.x, p.y)))
            .and_then(|stack| ov.visible.get(stack.windows[0]).cloned())
    }

    /// The windows of the stack `window` is in, front to back. Empty when it is in none.
    pub(super) fn overview_stack_of(&self, window: &Window) -> Vec<Window> {
        let Some(ov) = self.overview.as_ref() else {
            return Vec::new();
        };
        let all = |stack: &Stack| -> Vec<Window> {
            let windows = stack.windows.iter();
            windows
                .filter_map(|i| ov.visible.get(*i).cloned())
                .collect()
        };
        self.overview_stacks()
            .iter()
            .filter(|stack| stack.windows.len() > 1)
            .map(all)
            .find(|windows| windows.contains(window))
            .unwrap_or_default()
    }

    /// The windows behind the front one of their stack.
    pub(super) fn overview_behind(&self) -> Vec<Window> {
        self.stacked_from(1)
    }

    /// The windows that have a caption and no title bar.
    pub(super) fn overview_bare(&self) -> Vec<Window> {
        self.stacked_from(0)
    }

    fn stacked_from(&self, depth: usize) -> Vec<Window> {
        let Some(ov) = self.overview.as_ref() else {
            return Vec::new();
        };
        self.overview_stacks()
            .iter()
            .flat_map(|stack| stack.windows.iter().skip(depth))
            .filter_map(|i| ov.visible.get(*i).cloned())
            .collect()
    }

    /// Leave with `window` picked, or first show the windows of its stack side by side.
    pub(super) fn pick_window(&mut self, window: Window) {
        let elsewhere = self
            .overview
            .as_ref()
            .is_some_and(|ov| ov.elsewhere.contains(&window));
        if elsewhere {
            self.pick_elsewhere(&window);
            return;
        }
        let windows = self.overview_stack_of(&window);
        if windows.is_empty() {
            self.end_overview(Some(window));
        } else {
            self.show_stack(windows);
        }
    }

    /// Close the stack that is open. False when none is.
    pub(super) fn close_stack(&mut self) -> bool {
        let open = self
            .overview
            .as_ref()
            .is_some_and(|ov| !ov.opened_stack.is_empty() && !ov.search.active());
        if open {
            self.show_stack(Vec::new());
        }
        open
    }

    fn show_stack(&mut self, windows: Vec<Window>) {
        let from = self.overview_placed();
        let Some(ov) = self.overview.as_mut().filter(|ov| ov.closing.is_none()) else {
            return;
        };
        ov.moved_from = Some((Instant::now(), from));
        if let Some(front) = windows.first() {
            ov.selected = Some(front.clone());
        }
        ov.opened_stack = windows;
        ov.update_visible();
    }

    /// A stack is selected by its front window.
    pub(super) fn select_stack_front(&mut self) {
        let Some(selected) = self.overview.as_ref().and_then(|ov| ov.selected.clone()) else {
            return;
        };
        let front = self.overview_stack_of(&selected).into_iter().next();
        if let (Some(front), Some(ov)) = (front, self.overview.as_mut()) {
            ov.selected = Some(front);
        }
    }

    /// The captions, painted again only when what they say changes. None for what is dragged.
    pub(super) fn captions(&mut self, pan: i32) -> Vec<CaptionPlan> {
        let groups = self.overview_groups();
        let height = self.config.switcher().thumbnail_height;
        let Some(ov) = self.overview.as_ref().filter(|ov| ov.captioned()) else {
            return Vec::new();
        };
        let places = overview_arrangement(ov, height, &groups);
        let pictures = &self.overview_pictures;
        let drag = ov.drag.as_ref();
        // (where it is, its icon, its name, what it is)
        let mut items = Vec::new();
        for stack in &places.stacks {
            let window = &ov.visible[stack.windows[0]];
            if drag.is_some_and(|drag| drag.window == *window) {
                continue;
            }
            let (icon, app) = name_of(pictures, window);
            let (name, detail) = if ov.search.active() {
                found_caption(app, &window_title(window), self.window_place(window))
            } else {
                (
                    app,
                    trn!("{count} window", "{count} windows", stack.windows.len()),
                )
            };
            items.push((stack.front, icon, name, detail));
        }
        for (g, cell) in &places.cells {
            let group = &groups[*g];
            if drag.is_some_and(|drag| drag.container == Some(group.id)) {
                continue;
            }
            let (icon, _) = name_of(pictures, &group.focused);
            let name = group_title(&self.desk, pictures, group);
            let detail = match group.tabs {
                Some((tabs, ..)) => trn!("Container, {count} tab", "Container, {count} tabs", tabs),
                None => trf!("Container, {count} tiled", count = group.leaves.len()),
            };
            items.push((group.shown_in(*cell, ov.glass()), icon, name, detail));
        }
        let fonts = self.osd.fonts();
        let pictures = &mut self.overview_pictures;
        items
            .into_iter()
            .map(|((x, y, w, h), icon, name, detail)| {
                let source = icon.as_ref().map(|icon| &icon.source);
                let key = hash_of(("caption", &name, &detail, source, w, fonts.is_some()));
                let (picture, width) = pictures.caption(key, || {
                    search_ui::paint_caption(fonts, icon.as_deref(), &name, &detail, w)
                });
                // In the middle, like the stack above it.
                let left = (w - width) / 2;
                CaptionPlan {
                    picture,
                    at: (x + left + pan, y + h + CAPTION_GAP),
                }
            })
            .collect()
    }

    pub(super) fn container_title(&self, group: &Group) -> String {
        group_title(&self.desk, &self.overview_pictures, group)
    }

    /// How far the captions show while a stack opens or closes.
    pub(super) fn caption_alpha(&self) -> f32 {
        self.overview.as_ref().map_or(0.0, |ov| ov.moved() as f32)
    }
}

/// The icon and the name of the app of `window`.
fn name_of(pictures: &pictures::Pictures, window: &Window) -> (Option<Arc<Icon>>, String) {
    match pictures.badge(&badge_key(window)) {
        Some(badge) => (badge.icon.clone(), badge.name.clone()),
        None => (None, app_id_of(window)),
    }
}

/// What a container is called: the name it was given, or its apps.
fn group_title(
    desk: &crate::desk::Desk<Window>,
    pictures: &pictures::Pictures,
    group: &Group,
) -> String {
    let given = desk.container(group.id).and_then(|c| c.name());
    let name = container_view::label(given);
    if !name.is_empty() {
        return name;
    }
    let leaves = group.leaves.iter();
    let apps: Vec<String> = leaves
        .map(|(window, _)| name_of(pictures, window).1)
        .collect();
    overview::app_list(&apps)
}

/// What is written under a window a search found: its title, and its app and where it is.
fn found_caption(app: String, title: &str, place: Option<String>) -> (String, String) {
    let title = search_ui::bar_title(&app, title);
    if title.is_empty() {
        return (
            app,
            place.unwrap_or_else(|| tr("This workspace").to_owned()),
        );
    }
    let detail = match place {
        Some(place) => format!("{app} \u{b7} {place}"),
        None => app,
    };
    (title.to_owned(), detail)
}
