//! Letting go of a thumbnail over a container of the overview: where it goes and how that shows.

use super::*;
use crate::desk::Side;
use crate::feature::containers::{half_of, Place};
use crate::primitives::container_drop::{leaf_drop, LeafDrop};
use crate::primitives::i18n::tr;
use crate::primitives::tab_strip;
use crate::trf;

/// Where what is carried would go in a container if it was let go now.
pub(super) struct DropTarget {
    pub(super) container: ContainerId,
    pub(super) place: Place,
    /// The room it would take, without the slide between workspaces.
    mark: Rect,
    /// The container, or as much of it as is drawn.
    frame: Rect,
}

impl DropTarget {
    /// The place among the tab cards of container `id` that is kept free.
    pub(super) fn free_slot(&self, id: ContainerId) -> Option<usize> {
        match self.place {
            Place::Tab(index) if self.container == id => Some(index),
            _ => None,
        }
    }
}

/// [`DropTarget`] as it is drawn.
pub(super) struct DropPlan {
    pub(super) mark: Rect,
    pub(super) frame: Rect,
    pub(super) color: [f32; 3],
    pub(super) pixel: MemoryRenderBuffer,
    /// What is written in the mark and next to the pointer, and where.
    pub(super) inside: Option<(MemoryRenderBuffer, (i32, i32))>,
    pub(super) label: Option<(MemoryRenderBuffer, (i32, i32))>,
}

impl JffState {
    /// What letting go of the carried thumbnail at `p` puts into a container. `None` over
    /// anything else, the workspace wall included.
    pub(super) fn overview_drop_target(&self, p: Point<f64, Logical>) -> Option<DropTarget> {
        let ov = self.overview.as_ref()?;
        let drag = ov.drag.as_ref()?;
        let p = (p.x, p.y);
        if !self.config.tiling_containers()
            || !layout::contains(output_rect(&ov.output), p)
            || overview::wall_hit(&self.wall_cells(), p).is_some()
        {
            return None;
        }
        let glass = ov.glass();
        let groups = self.overview_groups();
        let (g, cell) = self.overview_cells(&groups).into_iter().find(|(g, cell)| {
            let whole = layout::grow(groups[*g].shown_in(*cell, glass), GLASS_PAD);
            drag.container != Some(groups[*g].id) && layout::contains(whole, p)
        })?;
        let group = &groups[g];
        let container = self.desk.container(group.id)?;
        let target = |place, mark| DropTarget {
            container: group.id,
            place,
            mark,
            frame: group.shown_in(cell, glass),
        };
        let views = container.tab_views();
        let after_shown = views
            .iter()
            .position(|tab| tab.active)
            .map_or(views.len(), |i| i + 1);

        // Over the window of the container that is on show: beside it at its edges.
        let bar = if glass { GLASS_BAR } else { 0 };
        let slots = self.overview_slots();
        let leaves = group.leaves.iter().zip(&group.on_show);
        let hit = leaves.filter(|(_, shown)| **shown).find_map(|((w, _), _)| {
            let (window, thumb) = slots.iter().find(|(slot, _)| slot == w)?;
            let rect = overview::with_bar(*thumb, bar).rect();
            layout::contains(rect, p).then(|| (window.clone(), rect))
        });
        let tiled = |window: &Window, rect: Rect, side: Side| {
            let id = self.desk.find_by(|w| w == window)?.id;
            Some(target(Place::Beside(id, side), half_of(rect, side)))
        };
        if let Some((window, rect)) = &hit {
            if let LeafDrop::Beside(side) = leaf_drop(*rect, p) {
                return tiled(window, *rect, side);
            }
        }
        // Then a tab: at the pointer over the tabs, after the shown one over the rest.
        if glass && container.tabs().is_some() {
            let (_, cards) = group.tab_column_for(cell, views.len() + 1)?;
            let first = cards.first()?;
            let over_tabs = p.0 >= f64::from(first.0) && p.0 < f64::from(first.0 + first.2);
            let index = if over_tabs {
                let above = cards.iter().filter(|c| p.1 >= f64::from(c.1 + c.3)).count();
                above.min(views.len())
            } else {
                after_shown
            };
            return Some(target(Place::Tab(index), *cards.get(index)?));
        }
        if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
            // The strip is the one of the desk, shrunk: find the place there.
            let labelled = !group.label.is_empty();
            let there = |rect: Rect| {
                let placed = container_view::leaf_thumbs(cell, group.area, &[rect], labelled);
                placed.first().map(Thumb::rect)
            };
            let shown = there(area)?;
            let ratio = f64::from(area.2) / f64::from(shown.2.max(1));
            let at = (
                f64::from(area.0) + (p.0 - f64::from(shown.0)) * ratio,
                f64::from(area.1) + (p.1 - f64::from(shown.1)) * ratio,
            );
            if let Some((index, mark)) = crate::feature::tabs::strip_slot(&self.desk, group.id, at)
            {
                return Some(target(Place::Tab(index), there(mark)?));
            }
            let content = there(tab_strip::content_rect(area, tabs))?;
            return Some(target(Place::Tab(after_shown), content));
        }
        // In the middle of a tiled window it takes half of the longer side.
        let (window, rect) = match hit {
            Some(hit) => hit,
            None => {
                let (window, thumb) = slots.iter().find(|(w, _)| *w == group.focused)?;
                (window.clone(), overview::with_bar(*thumb, bar).rect())
            }
        };
        let side = match rect.2 >= rect.3 {
            true => Side::Right,
            false => Side::Bottom,
        };
        tiled(&window, rect, side)
    }

    /// Take `window` out of its container. The others move over to make room for it.
    pub(super) fn overview_eject(&mut self, window: &Window) {
        let mut before = self.overview_placed();
        before.retain(|at| self.desk.container_of(|w| *w == at.window).is_none());
        self.eject(window);
        if let Some(ov) = self.overview.as_mut() {
            ov.moved_from = Some((Instant::now(), before));
            ov.selected = Some(window.clone());
        }
    }

    /// Put what `drag` carried into the container `target` says.
    pub(super) fn overview_drop_into(&mut self, drag: &Drag, target: &DropTarget) {
        let mut before = self.overview_placed();
        let windows: Vec<Window> = match drag.container {
            Some(id) => {
                let members = self.desk.members(id).into_iter();
                members.map(|entry| entry.window.clone()).collect()
            }
            None => std::iter::once(&drag.window)
                .chain(&drag.stack)
                .cloned()
                .collect(),
        };
        self.put_in_container(&windows, target.container, target.place);
        // The windows outside move over to their new places.
        before.retain(|at| self.desk.container_of(|w| *w == at.window).is_none());
        if let Some(ov) = self.overview.as_mut() {
            ov.moved_from = Some((Instant::now(), before));
        }
    }

    /// How `target` is drawn, with the carried thumbnail at `carried`.
    pub(super) fn drop_plan(&mut self, target: &DropTarget, carried: Rect, pan: i32) -> DropPlan {
        let groups = self.overview_groups();
        let name = groups
            .iter()
            .find(|group| group.id == target.container)
            .map_or_else(String::new, |group| self.container_title(group));
        let (says, inside) = match target.place {
            Place::Tab(_) => (trf!("Add to {name} as a tab", name = name), tr("New tab")),
            Place::Beside(..) => (trf!("Tile in {name}", name = name), tr("Tile here")),
        };
        let theme = theme::colors();
        let shifted = |(x, y, w, h): Rect| (x + pan, y, w, h);
        let (mark, frame) = (shifted(target.mark), shifted(target.frame));
        let fonts = self.osd.fonts();
        let pictures = &mut self.overview_pictures;
        let pixel = pictures.accent_pixel();
        let mut paint = |text: &str, px: f32, fill: Option<[f32; 3]>, room: i32| {
            let fonts = fonts?;
            let text = fit_text(fonts, text, px, (room - 2 * DROP_LABEL_PAD) as f32);
            if text.is_empty() {
                return None;
            }
            let key = hash_of(("drop", &text, px.to_bits(), fill.is_some()));
            let ink = if fill.is_some() {
                theme.on_accent
            } else {
                theme.text
            };
            Some(pictures.caption(key, || {
                let pad = (DROP_LABEL_PAD, 6);
                paint_pill(fonts, &text, px, fill.map(|fill| (fill, 1.0)), ink, pad)
            }))
        };
        // A plus where the words don't fit.
        let fits = fonts.is_none_or(|fonts| {
            text_width(&fonts.medium, inside, 14.0) <= (mark.2 - 2 * DROP_LABEL_PAD) as f32
        });
        let inside = if fits { inside } else { "+" };
        // Centered in the mark, and under the thumbnail.
        let inside = paint(inside, 14.0, None, mark.2)
            .filter(|_| mark.3 >= 28)
            .map(|(picture, width)| {
                let at = (mark.0 + (mark.2 - width) / 2, mark.1 + mark.3 / 2 - 16);
                (picture, at)
            });
        let label = paint(&says, 15.0, Some(theme.accent), 460).map(|(picture, width)| {
            let at = (
                carried.0 + (carried.2 - width) / 2,
                carried.1 + carried.3 + 12,
            );
            (picture, at)
        });
        DropPlan {
            mark,
            frame,
            color: theme.accent,
            pixel,
            inside,
            label,
        }
    }
}
