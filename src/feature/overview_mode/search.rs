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

    /// The entry of the installed apps `window` belongs to. Looking it up goes through all of
    /// them, so it is kept by app id.
    fn entry_of(&mut self, window: &Window) -> Option<usize> {
        let app_id = app_id_of(window);
        let search = &mut self.overview.as_mut()?.search;
        if search.entry_of.0 != search.version {
            search.entry_of = (search.version, HashMap::new());
        }
        let entries = &search.entries;
        let found = search.entry_of.1.entry(app_id);
        *found.or_insert_with_key(|app_id| apps::entry_for_app_id(entries, app_id))
    }

    /// The apps of the list that have a window open, with something typed.
    pub(super) fn open_apps(&mut self) -> Vec<usize> {
        let windows = self.found_in();
        let entries = windows.iter().filter_map(|window| self.entry_of(window));
        entries.collect()
    }

    /// Every window there is to find, the ones on this workspace first. None before something is
    /// typed.
    fn found_in(&self) -> Vec<Window> {
        self.overview
            .as_ref()
            .filter(|ov| ov.search.active())
            .map(|ov| ov.windows.iter().chain(&ov.elsewhere).cloned().collect())
            .unwrap_or_default()
    }

    /// The window to go to for the app selected in the list, when it has one open.
    pub(super) fn window_of_selected_app(&mut self) -> Option<Window> {
        let search = &self.overview.as_ref()?.search;
        let selected = *search.apps.get(search.app_selected?)?;
        let windows = self.found_in();
        windows
            .into_iter()
            .find(|window| self.entry_of(window) == Some(selected))
    }

    /// Start the selected app, with a window open or not. With a window selected, the app of it.
    pub(super) fn select_new(&mut self) {
        let Some(ov) = self.overview.as_ref() else {
            return;
        };
        // There Ctrl may be the key that holds it open.
        if ov.switcher.is_some() {
            self.select_result();
            return;
        }
        let nothing_found = ov.search.active() && ov.visible.is_empty();
        let app = ov.search.selected_entry();
        let window = ov.selected.clone().filter(|_| !nothing_found);
        let entry = app.or_else(|| {
            let i = self.entry_of(&window?)?;
            self.overview.as_ref()?.search.entries.get(i).cloned()
        });
        if let Some(entry) = entry {
            self.launch_app(&entry);
            self.end_overview(None);
        }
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
