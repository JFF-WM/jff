//! Finding windows that are not on the shown workspace by typing.

use super::*;

/// From the bottom left corner of a thumbnail to what is written there.
const PLACE_INSET: i32 = 8;

impl JffState {
    /// While something is typed, the windows besides `here`: those of the overview's monitor by
    /// workspace, then those of the others.
    pub(super) fn windows_elsewhere(&self, here: &[Window]) -> Vec<Window> {
        let Some(ov) = self.overview.as_ref().filter(|ov| ov.search.active()) else {
            return Vec::new();
        };
        let monitor = ov.output.name();
        let mut found: Vec<_> = self
            .desk
            .all_top_down()
            .filter(|entry| {
                let size = entry.window.geometry().size;
                size.w > 0 && size.h > 0 && !here.contains(&entry.window)
            })
            .collect();
        found.sort_by_key(|entry| (entry.output != monitor, entry.workspace));
        found
            .into_iter()
            .map(|entry| entry.window.clone())
            .collect()
    }

    /// Go to `window`, found by typing, wherever it is.
    pub(super) fn pick_elsewhere(&mut self, window: &Window) {
        let mut before = self.overview_placed();
        before.retain(|at| at.window == *window);
        let output = self.overview.as_ref().map(|ov| ov.output.clone());
        let at = self.seat.get_pointer().map(|p| p.current_location());
        // This drops the overview when the workspace changes.
        self.show_workspace_of(window);
        let home = self.desk.home_of(|w| w == window).map(|(output, _)| output);
        let same_monitor = output
            .as_ref()
            .is_some_and(|output| Some(output.name()) == home);
        if same_monitor && !self.overview_active() {
            // It opens there again only to close: the window grows out of its thumbnail.
            if let Some(at) = at {
                self.move_cursor((at.x, at.y));
            }
            self.open_overview_with(true, output);
            if let Some(ov) = self.overview.as_mut() {
                ov.opened = Instant::now()
                    .checked_sub(ov.animation)
                    .unwrap_or_else(Instant::now);
            }
        }
        if let Some(ov) = self.overview.as_mut() {
            ov.moved_from = Some((Instant::now(), before));
        }
        if self.overview_active() {
            self.end_overview(Some(window.clone()));
        } else {
            self.focus_window(window);
        }
    }

    /// Where the found windows are that are not simply on the shown workspace, on `thumbs`.
    pub(super) fn search_places(&mut self, thumbs: &[(Window, Thumb)]) -> Vec<stacks::CaptionPlan> {
        let Some(ov) = self
            .overview
            .as_ref()
            .filter(|ov| ov.search.active() && ov.closing.is_none())
        else {
            return Vec::new();
        };
        let Some(fonts) = self.osd.fonts() else {
            return Vec::new();
        };
        let monitor = ov.output.name();
        let mut places = Vec::new();
        for (window, thumb) in thumbs {
            let Some(entry) = self.desk.find_by(|w| w == window) else {
                continue;
            };
            let shown = self.desk.current_on(&entry.output) == entry.workspace;
            let text = if entry.hidden.is_some() && entry.scratch {
                "Scratchpad".to_owned()
            } else if entry.hidden.is_some() {
                "Minimized".to_owned()
            } else if entry.output != monitor {
                format!("On {}", entry.output)
            } else if !shown {
                format!("Workspace {}", entry.workspace + 1)
            } else if self.desk.inactive_tab(entry) {
                let id = entry.container;
                let name = id.and_then(|id| self.desk.container(id)?.name());
                match container_view::label(name) {
                    name if name.is_empty() => "In a tab".to_owned(),
                    name => format!("In a tab of {name}"),
                }
            } else {
                continue;
            };
            let room = thumb.size.0 - 2 * (PLACE_INSET + TITLE_PAD_X);
            let text = fit_text(fonts, &text, 13.0, room as f32);
            if text.is_empty() {
                continue;
            }
            let key = hash_of(("place", &text));
            let (picture, _) = self
                .overview_pictures
                .caption(key, || paint_title(fonts, &text, 13.0));
            let height = (13.0f32 * 1.4).ceil() as i32 + 2 * TITLE_PAD_Y;
            let at = (
                thumb.pos.0 + PLACE_INSET,
                thumb.pos.1 + thumb.size.1 - PLACE_INSET - height,
            );
            places.push(stacks::CaptionPlan { picture, at });
        }
        places
    }
}
