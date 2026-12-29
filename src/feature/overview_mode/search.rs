//! Finding windows that are not on the shown workspace by typing.

use super::*;
use crate::primitives::i18n::tr;
use crate::trf;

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

    /// Where `window` is when it is not simply on the shown workspace.
    pub(super) fn window_place(&self, window: &Window) -> Option<String> {
        let entry = self.desk.find_by(|w| w == window)?;
        let monitor = self.overview.as_ref()?.output.name();
        if entry.hidden.is_some() {
            let place = if entry.scratch {
                tr("Scratchpad")
            } else {
                tr("Minimized")
            };
            return Some(place.to_owned());
        }
        if entry.output != monitor {
            return Some(trf!("On {monitor}", monitor = entry.output));
        }
        if self.desk.current_on(&entry.output) != entry.workspace {
            return Some(trf!("Workspace {number}", number = entry.workspace + 1));
        }
        if !self.desk.inactive_tab(entry) {
            return None;
        }
        let container = entry.container.and_then(|id| self.desk.container(id));
        let name = container_view::label(container.and_then(|c| c.name()));
        Some(match name.is_empty() {
            true => tr("In a tab").to_owned(),
            false => trf!("In a tab of {name}", name = name),
        })
    }
}
