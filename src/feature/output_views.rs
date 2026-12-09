//! Output views: a rectangle on a monitor that shows an output of its own.
//!
//! `jff msg output-container create [WxH]` makes a virtual output (like `output create`, but
//! it belongs to the view) and a view on the monitor under the pointer. The output is not in
//! `JffState::outputs`: it is not laid out beside the monitors, the pointer and new windows
//! never go there on their own, and it is not advertised to clients yet. It sits in a slot far
//! from the monitors (`primitives::output_view`).
//!
//! The view owns its output: removing the view (`output-container remove`) ends the output,
//! and the windows on it go to the monitor the view was on.
//!
//! Panels: a layer surface that names no monitor goes to the view under the pointer, if there
//! is one, and a view's panels reserve room for its maximized and snapped windows, as on a
//! monitor. Blur is never drawn in a view (it would be paid twice). The rules for sizes and places are
//! in `primitives/output_view.rs`. How a view is drawn is in `output_views/render.rs`.

use smithay::backend::renderer::element::Id;
use smithay::desktop::space::SpaceElement;
use smithay::desktop::{layer_map_for_output, Window};
use smithay::output::{Mode, Output};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point};

use crate::desk::{Desk, WindowMode};
use crate::feature::outputs::output_rect;
use crate::primitives::geom;
use crate::primitives::json::json_str;
use crate::primitives::layout::{self, Rect};
use crate::primitives::output_view as rules;
use crate::state::JffState;

pub(crate) mod render;
mod window;

/// One view.
pub struct OutputView {
    pub id: u32,
    /// The place of its output in the far part of the shared space.
    pub slot: usize,
    pub output: Output,
    /// The view on its monitor.
    pub rect: Rect,
    /// The name of the monitor it is on.
    pub host: String,
    /// The window it is right above in the stack of the desk. With none (or once it is gone)
    /// the view is below every window, as a window that was never raised.
    pub above: Option<Window>,
    /// The workspace of `host` it lives on. Like a window, it is shown only while that
    /// workspace is the one the monitor shows.
    pub workspace: usize,
    /// The output keeps its size when the view is resized.
    pub fixed: bool,
    /// The id of the solid backdrop drawn under the view's windows, the same every frame.
    pub backdrop: Id,
    /// The size a followed output is about to take (`resize_output_view`).
    pending: rules::Pending,
    /// The window the view is attached to (`output-container attach`). The view is drawn in the
    /// middle of that window's rectangle, right in front of it, and goes where the window goes:
    /// a tile of a container, a tab, another workspace. `None`: the view is placed by itself.
    pub anchor: Option<Window>,
    /// The anchor is not on screen now (another tab, workspace, minimized): the view is neither
    /// drawn nor hit, as the window it sits on.
    parked: bool,
    /// The view was made with its own window (`output-container window`): the app id of the
    /// window it waits for, and since when (ms). It is parked until that window opens, and
    /// given up on if none does.
    wants_window: Option<(String, u64)>,
    /// The window of the view is the view's own: closing one ends the other.
    owns_window: bool,
}

/// How long a view made with its own window waits for the window to open.
const VIEW_WINDOW_WAIT_MS: u64 = 5000;

/// Where the window a view is attached to is.
enum Placement {
    /// The window is gone.
    Gone,
    /// The window is there but not on screen.
    Parked,
    /// The window is on screen, in `room` of the monitor `host`, on `workspace`.
    At {
        host: String,
        workspace: usize,
        room: Rect,
    },
}

/// The views that exist.
#[derive(Default)]
pub struct OutputViews {
    views: Vec<OutputView>,
    next_id: u32,
    /// The timer that applies pending sizes is running.
    timer_armed: bool,
    /// The windows jff opened itself for views made with `output-container window`, by view.
    windows: std::collections::HashMap<u32, window::ViewWindow>,
}

impl OutputViews {
    pub fn len(&self) -> usize {
        self.views.len()
    }

    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &OutputView> {
        self.views.iter()
    }

    /// The frontmost of the `hosted` views (the ones drawn on a monitor, in front-to-back
    /// order), if it shows its output 1:1 over the whole monitor at `host`, drawn at
    /// `host_scale`. A window that fills such a view's output is what the monitor shows, so
    /// it may go to the primary plane (`rules::fills_host`). A view in front of it that is
    /// smaller, or any view that scales, makes this `None`: the frame is composited.
    pub fn filling(&self, hosted: &[Output], host: Rect, host_scale: f64) -> Option<&OutputView> {
        let view = self
            .views
            .iter()
            .find(|view| hosted.contains(&view.output))?;
        let area = output_rect(&view.output);
        rules::fills_host(
            view.rect,
            host,
            (area.2, area.3),
            host_scale,
            view.output.current_scale().fractional_scale(),
        )
        .then_some(view)
    }

    /// The view with this id.
    pub fn get(&self, id: u32) -> Option<&OutputView> {
        self.views.iter().find(|view| view.id == id)
    }

    /// The lowest slot no view uses.
    fn free_slot(&self) -> usize {
        (0..)
            .find(|slot| self.views.iter().all(|view| view.slot != *slot))
            .unwrap_or(0)
    }
}

/// Where `window` is in the stack of the desk: twice its place from the top, 0 for the topmost,
/// so that a view can sit between two windows.
pub(crate) fn window_rank(desk: &Desk<Window>, window: &Window) -> i64 {
    desk.all_top_down()
        .position(|entry| entry.window == *window)
        .map_or(i64::MAX, |i| 2 * i as i64)
}

/// Where a view is in the stack of the desk, on the scale of `window_rank`: the higher of its
/// topmost window and the window it was put right above, so raising a window of the view raises
/// the view, and a window raised over it goes in front of it.
pub(crate) fn view_rank(desk: &Desk<Window>, view: &OutputView) -> i64 {
    let area = output_rect(&view.output);
    let inside = desk
        .all_top_down()
        .position(|entry| {
            let size = entry.window.geometry().size;
            layout::contains(area, layout::center(entry.pos, (size.w, size.h)))
        })
        .map_or(i64::MAX, |i| 2 * i as i64);
    let above = view.above.as_ref().map_or(i64::MAX, |window| {
        window_rank(desk, window).saturating_sub(1)
    });
    inside.min(above)
}

/// The views of `views`, the one in front first, each with its place in the stack.
pub(crate) fn stacked<'a>(
    desk: &Desk<Window>,
    views: impl Iterator<Item = &'a OutputView>,
) -> Vec<(i64, &'a OutputView)> {
    let mut stacked: Vec<_> = views.map(|view| (view_rank(desk, view), view)).collect();
    stacked.sort_by_key(|(rank, _)| *rank);
    stacked
}

/// A shown view and how its output's space is laid on its monitor, for a point on it.
pub struct ViewHit {
    pub output: Output,
    pub map: rules::ViewMap,
    /// Its place in the stack of the desk (`view_rank`).
    pub rank: i64,
}

/// Where a point of the shared space is on a monitor.
pub enum OnMonitor {
    /// It is a point of a monitor itself.
    Here,
    /// It is in the output of a view that shows it at this point of the monitor.
    At((f64, f64)),
    /// It is in the output of a view that is not shown, or outside what the view draws.
    Nowhere,
}

/// What `create_output_view` made.
pub struct ViewMade {
    pub id: u32,
    pub output: String,
    pub size: (i32, i32),
}

impl JffState {
    /// The output of a view that has the point `at` of the shared space, if any.
    pub fn embedded_output_at(&self, at: (f64, f64)) -> Option<&Output> {
        self.output_views
            .iter()
            .map(|view| &view.output)
            .find(|output| layout::contains(output_rect(output), at))
    }

    /// The view is drawn in the frame of its monitor now.
    fn is_view_shown(&self, view: &OutputView) -> bool {
        if view.parked {
            return false;
        }
        let Some(monitor) = self.outputs.iter().find(|o| o.name() == view.host) else {
            return false;
        };
        if view.workspace != self.desk.current_on(&view.host) {
            return false;
        }
        let covered = self.covered(monitor);
        let overview = self.overview_on(monitor);
        rules::is_shown(view.rect, output_rect(monitor), covered, overview)
    }

    /// The frontmost shown view that draws the point `host` of the shared space.
    pub fn view_hit(&self, host: Point<f64, Logical>) -> Option<ViewHit> {
        let at = (host.x, host.y);
        self.output_views.iter().find_map(|view| {
            let map = rules::ViewMap::new(view.rect, output_rect(&view.output));
            (map.shows(at) && self.is_view_shown(view)).then(|| ViewHit {
                output: view.output.clone(),
                map,
                rank: view_rank(&self.desk, view),
            })
        })
    }

    /// The map of the view whose output `window` is on (by its center), shown or not. A grab
    /// keeps it, so a drag goes on in the output's space when the pointer leaves the view.
    pub fn view_map_of(&self, window: &Window) -> Option<rules::ViewMap> {
        let entry = self.desk.find_by(|w| w == window)?;
        let size = window.geometry().size;
        let center = layout::center(entry.pos, (size.w, size.h));
        self.output_views.iter().find_map(|view| {
            let area = output_rect(&view.output);
            layout::contains(area, center).then(|| rules::ViewMap::new(view.rect, area))
        })
    }

    /// The monitor the view whose output `window` is on is drawn on: what converts its colors.
    pub fn view_host_of(&self, window: &Window) -> Option<&Output> {
        let entry = self.desk.find_by(|w| w == window)?;
        let size = window.geometry().size;
        let center = layout::center(entry.pos, (size.w, size.h));
        let view = self
            .output_views
            .iter()
            .find(|view| layout::contains(output_rect(&view.output), center))?;
        self.outputs.iter().find(|o| o.name() == view.host)
    }

    /// The area of the view whose output `window` is on.
    pub fn view_area_of(&self, window: &Window) -> Option<Rect> {
        let entry = self.desk.find_by(|w| w == window)?;
        let size = window.geometry().size;
        let center = layout::center(entry.pos, (size.w, size.h));
        self.output_views
            .iter()
            .map(|view| output_rect(&view.output))
            .find(|area| layout::contains(*area, center))
    }

    /// Where the point `at` of the shared space is on a monitor. Windows of a view sit far from
    /// the monitors, so a position that comes from one (the center of a window, say) is taken to
    /// where the view shows it before the pointer goes there.
    pub fn on_monitor(&self, at: (f64, f64)) -> OnMonitor {
        let Some(view) = self
            .output_views
            .iter()
            .find(|view| layout::contains(output_rect(&view.output), at))
        else {
            return OnMonitor::Here;
        };
        let map = rules::ViewMap::new(view.rect, output_rect(&view.output));
        let host = map.to_host(at);
        if map.shows(host) && self.is_view_shown(view) {
            OnMonitor::At(host)
        } else {
            OnMonitor::Nowhere
        }
    }

    /// The output the workspace commands act on: the output of the view the pointer is on, else
    /// the monitor in use.
    pub fn workspace_output_name(&self) -> String {
        let at = self
            .seat
            .get_pointer()
            .map(|pointer| pointer.current_location())
            .unwrap_or_default();
        match self.view_hit(at) {
            Some(view) => view.output.name(),
            None => self.active_output_name(),
        }
    }

    /// `name` is the output of a view.
    pub fn is_view_output(&self, name: &str) -> bool {
        self.output_views
            .iter()
            .any(|view| view.output.name() == name)
    }

    /// The outputs of the views drawn in the frame of `host`: those on it that can be seen.
    /// `covered`: a fullscreen window covers the monitor. Nothing is collected without views.
    /// With the overview open on `host` the views are drawn as thumbnails of their outputs
    /// (see `overview_view_items`), wherever they are on the monitor and whatever covers it, so
    /// all of the shown workspace's views count: their windows keep getting frame callbacks.
    pub fn shown_views(&self, host: &Output, covered: bool, overview: bool) -> Vec<Output> {
        if self.output_views.is_empty() {
            return Vec::new();
        }
        let name = host.name();
        let rect = output_rect(host);
        let workspace = self.desk.current_on(&name);
        self.output_views
            .iter()
            .filter(|view| {
                view.host == name
                    && !view.parked
                    && view.workspace == workspace
                    && (overview || rules::is_shown(view.rect, rect, covered, false))
            })
            .map(|view| view.output.clone())
            .collect()
    }

    /// The views the overview on `monitor` shows as thumbnails: those on that monitor's shown
    /// workspace, in the order of the views. None without views. A view attached to a window the
    /// overview shows has no thumbnail of its own: it is drawn on the window's (`anchored_views`),
    /// or the one thing would show twice.
    pub(crate) fn overview_view_items(
        &self,
        monitor: &Output,
    ) -> Vec<crate::feature::overview_mode::ViewItem> {
        let name = monitor.name();
        let rect = output_rect(monitor);
        let workspace = self.desk.current_on(&name);
        self.output_views
            .iter()
            .filter(|view| view.host == name && view.workspace == workspace)
            .filter(|view| {
                !view.anchor.as_ref().is_some_and(|anchor| {
                    self.desk
                        .find_by(|w| w == anchor)
                        .is_some_and(|entry| self.window_is_on(entry, rect))
                })
            })
            .map(|view| {
                let area = output_rect(&view.output);
                crate::feature::overview_mode::ViewItem {
                    id: view.id,
                    size: (area.2.max(1), area.3.max(1)),
                }
            })
            .collect()
    }

    /// The views attached to a window that are on screen: the view, its window and where the
    /// view is on the desk. The overview draws each on its window's thumbnail.
    pub(crate) fn anchored_views(&self) -> Vec<(u32, Window, Rect)> {
        self.output_views
            .iter()
            .filter(|view| !view.parked)
            .filter_map(|view| Some((view.id, view.anchor.clone()?, view.rect)))
            .collect()
    }

    /// The topmost window of the output of view `id`, the one the view is in front by.
    pub(crate) fn topmost_in_view(&self, id: u32) -> Option<Window> {
        let area = output_rect(&self.output_views.get(id)?.output);
        self.desk
            .top_down()
            .find(|entry| {
                let size = entry.window.geometry().size;
                layout::contains(area, layout::center(entry.pos, (size.w, size.h)))
            })
            .map(|entry| entry.window.clone())
    }

    /// Bring view `id` in front of every window, as a window that was just raised: a window
    /// raised after it goes in front of it again. For a view with no window of its own to raise.
    pub(crate) fn raise_output_view(&mut self, id: u32) {
        let top = self
            .desk
            .top_down()
            .next()
            .map(|entry| entry.window.clone());
        if let Some(view) = self
            .output_views
            .views
            .iter_mut()
            .find(|view| view.id == id)
        {
            view.above = top;
        }
        self.queue_redraw_all();
    }

    /// The monitors that a view covers 1:1 with a fullscreen window in its output: what the
    /// monitor shows is that window, so, as under a fullscreen window of the monitor, only the
    /// overlay layer is in front of it (and takes the pointer). Same rule as the frame's
    /// (`render/scene.rs`).
    pub fn nested_cover_rects(&self) -> Vec<Rect> {
        if self.output_views.is_empty() {
            return Vec::new();
        }
        self.outputs
            .iter()
            .filter_map(|monitor| {
                let rect = output_rect(monitor);
                if self.overview_on(monitor)
                    || crate::protocol::layer_shell::fullscreen_covers(&self.desk, rect)
                {
                    return None;
                }
                let hosted = self.shown_views(monitor, false, false);
                let scale = monitor.current_scale().fractional_scale();
                let view = self.output_views.filling(&hosted, rect, scale)?;
                let inner = output_rect(&view.output);
                crate::protocol::layer_shell::fullscreen_covers(&self.desk, inner).then_some(rect)
            })
            .collect()
    }

    /// A fullscreen window covers the monitor `output`.
    pub(crate) fn covered(&self, output: &Output) -> bool {
        !self.output_views.is_empty()
            && crate::protocol::layer_shell::fullscreen_covers(&self.desk, output_rect(output))
    }

    /// The overview is open on the monitor `output`.
    pub(crate) fn overview_on(&self, output: &Output) -> bool {
        self.overview
            .as_ref()
            .is_some_and(|overview| overview.output == *output)
    }

    /// `output-container create [WxH]`: a view on the monitor under the pointer, with a new
    /// output. Without a size the output follows the view, with one it keeps that size.
    pub fn create_output_view(&mut self, size: Option<(i32, i32)>) -> Result<ViewMade, String> {
        if self.output_views.len() >= rules::MAX_VIEWS {
            return Err(format!(
                "there are {} output views already",
                rules::MAX_VIEWS
            ));
        }
        let pointer = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        let at = (pointer.x, pointer.y);
        if self.embedded_output_at(at).is_some() {
            return Err("an output view can't be made inside another one".to_string());
        }
        let rects = self.output_rects();
        let Some(host_index) = layout::nearest(at, &rects) else {
            return Err("there is no monitor to put the view on".to_string());
        };
        let host = self.outputs[host_index].name();
        let usable = self.usable_rect(rects[host_index]);
        let plan = rules::plan(usable, size)?;

        let slot = self.output_views.free_slot();
        // The view runs at its monitor's refresh rate.
        let refresh = self.outputs[host_index]
            .current_mode()
            .map_or(60_000, |mode| mode.refresh);
        let output =
            self.create_embedded_output(plan.output_size, rules::slot_origin(slot), refresh)?;
        let id = self.output_views.next_id;
        self.output_views.next_id += 1;
        let made = ViewMade {
            id,
            output: output.name(),
            size: plan.output_size,
        };
        tracing::info!(
            "output view {id} made: output {} {}x{} on {host}",
            made.output,
            made.size.0,
            made.size.1,
        );
        self.output_views.views.push(OutputView {
            id,
            slot,
            output,
            rect: plan.rect,
            workspace: self.desk.current_on(&host),
            above: self
                .desk
                .all_top_down()
                .next()
                .map(|entry| entry.window.clone()),
            host,
            fixed: plan.fixed,
            backdrop: Id::new(),
            pending: rules::Pending::default(),
            anchor: None,
            parked: false,
            wants_window: None,
            owns_window: false,
        });
        Ok(made)
    }

    /// `output-container resize ID WxH`: give a view a new size, keeping its top left and
    /// keeping it on its monitor. A followed output takes the size once it stood still for
    /// `DEBOUNCE_MS`, a fixed one is scaled into the view. Returns the id and the new rect.
    pub fn resize_output_view(
        &mut self,
        key: &str,
        size: (i32, i32),
    ) -> Result<(u32, Rect), String> {
        let id = key.parse::<u32>().ok();
        let Some(index) = self
            .output_views
            .views
            .iter()
            .position(|view| Some(view.id) == id || view.output.name() == key)
        else {
            return Err(format!("{key:?} is not an output view"));
        };
        let size = rules::check_size(size)?;
        let host = self.output_views.views[index].host.clone();
        let Some(host) = self.outputs.iter().find(|output| output.name() == host) else {
            return Err("the monitor of the view is gone".to_string());
        };
        let usable = self.usable_rect(output_rect(host));
        let size = (size.0.min(usable.2), size.1.min(usable.3));
        let now = self.start_time.elapsed().as_millis() as u64;
        let view = &mut self.output_views.views[index];
        let pos = layout::fit_into((view.rect.0, view.rect.1), size, usable);
        view.rect = (pos.0, pos.1, size.0, size.1);
        let wanted = rules::follow_size(view.rect);
        let area = output_rect(&view.output);
        let (id, rect, fixed) = (view.id, view.rect, view.fixed);
        if !fixed {
            view.pending.note(wanted, (area.2, area.3), now);
            self.arm_view_timer();
        }
        self.queue_redraw_all();
        Ok((id, rect))
    }

    /// Run the timer that gives followed outputs their new sizes, as long as one is waiting.
    fn arm_view_timer(&mut self) {
        if self.output_views.timer_armed {
            return;
        }
        self.output_views.timer_armed = true;
        let wait = std::time::Duration::from_millis(rules::DEBOUNCE_MS);
        let armed = self
            .loop_handle
            .insert_source(Timer::from_duration(wait), |_, _, state| {
                match state.apply_due_view_sizes() {
                    Some(wait) => TimeoutAction::ToDuration(std::time::Duration::from_millis(wait)),
                    None => {
                        state.output_views.timer_armed = false;
                        TimeoutAction::Drop
                    }
                }
            });
        if armed.is_err() {
            self.output_views.timer_armed = false;
        }
    }

    /// Give the outputs whose size stood still their new mode. Returns the ms until the next
    /// pending size is due, `None` when nothing waits.
    fn apply_due_view_sizes(&mut self) -> Option<u64> {
        let now = self.start_time.elapsed().as_millis() as u64;
        let due: Vec<(u32, (i32, i32))> = self
            .output_views
            .views
            .iter_mut()
            .filter_map(|view| view.pending.due(now).map(|size| (view.id, size)))
            .collect();
        for (id, size) in due {
            self.set_view_mode(id, size);
        }
        self.output_views
            .iter()
            .filter_map(|view| view.pending.wait(now))
            .min()
    }

    /// Change the mode of the output of view `id` to `size`, then lay out what is on it, so
    /// the windows inside get their configures.
    fn set_view_mode(&mut self, id: u32, size: (i32, i32)) {
        let Some(view) = self.output_views.iter().find(|view| view.id == id) else {
            return;
        };
        let output = view.output.clone();
        let old = output_rect(&output);
        let refresh = output.current_mode().map_or(60_000, |mode| mode.refresh);
        let mode = Mode {
            size: size.into(),
            refresh,
        };
        output.change_current_state(Some(mode), None, None, None);
        output.set_preferred(mode);
        layer_map_for_output(&output).arrange();
        self.relayout_view(&output, old);
        self.queue_redraw_all();
    }

    /// Lay out the windows of every view again, after panels came, went or changed their zone.
    pub(crate) fn relayout_views(&mut self) {
        let outputs: Vec<Output> = self
            .output_views
            .iter()
            .map(|view| view.output.clone())
            .collect();
        for output in outputs {
            let area = output_rect(&output);
            self.relayout_view(&output, area);
        }
    }

    /// Lay out the windows that were on `output` (inside `old`, the area it had before) for the
    /// area it has now, as `relayout_outputs` does for a monitor.
    fn relayout_view(&mut self, output: &Output, old: Rect) {
        let area = output_rect(output);
        // Panels mapped on the output keep their room, as on a monitor.
        let usable = self.usable_rect(area);
        let free = self.panel_free_rect(area);
        let (inset, snap_gap) = (self.config.maximize_inset(), self.config.snap_gap());
        let frozen: Vec<_> = self
            .desk
            .all_top_down()
            .filter(|entry| self.is_window_frozen(&entry.window))
            .map(|entry| entry.window.clone())
            .collect();
        for entry in self.desk.iter_mut() {
            let size = entry.window.geometry().size;
            let size = (size.w, size.h);
            if !layout::contains(old, layout::center(entry.pos, size)) {
                continue;
            }
            if entry.mode == WindowMode::Floating {
                entry.pos = layout::fit_into(entry.pos, size, area);
                continue;
            }
            let rect = match entry.mode {
                WindowMode::Fullscreen => area,
                WindowMode::Snapped(side) => geom::snapped_rect(free, inset, snap_gap, side),
                _ => usable,
            };
            entry.pos = (rect.0, rect.1);
            if let Some(toplevel) = entry.window.toplevel() {
                toplevel.with_pending_state(|s| s.size = Some((rect.2, rect.3).into()));
                if !frozen.contains(&entry.window) {
                    toplevel.send_pending_configure();
                }
            }
        }
    }

    /// A window dragged by the pointer, now at `host` of the shared space: when that is over
    /// another output than the window's (the frontmost shown view, or else the monitor), the
    /// window goes there, held by the same point (`held`, from its top left) as before, and
    /// the keyboard stays where it is. `from` is the map of the view the window is on now
    /// (`None`: a monitor). Returns the map of the new place and the window's position in
    /// its space, for the grab to go on from. Only a floating window of no container
    /// crosses.
    pub(crate) fn carry_drag_across(
        &mut self,
        window: &Window,
        from: Option<rules::ViewMap>,
        host: Point<f64, Logical>,
        held: Point<f64, Logical>,
    ) -> Option<(Option<rules::ViewMap>, (i32, i32))> {
        let target = self.view_hit(host);
        let to = target.as_ref().map(|hit| hit.map);
        if to == from {
            return None;
        }
        let entry = self.desk.find_by(|w| w == window)?;
        if entry.container.is_some() || !self.desk.is_floating(|w| w == window) {
            return None;
        }
        let (name, at) = match &target {
            Some(hit) => (hit.output.name(), hit.map.to_view((host.x, host.y))),
            None => {
                let rects = self.output_rects();
                let index = layout::nearest((host.x, host.y), &rects)?;
                (self.outputs.get(index)?.name(), (host.x, host.y))
            }
        };
        let pos = (
            (at.0 - held.x).round() as i32,
            (at.1 - held.y).round() as i32,
        );
        self.desk.set_pos_where(|w| w == window, pos);
        self.desk.set_output_where(|w| w == window, &name);
        self.desk.raise_where(|w| w == window);
        self.refresh_window_outputs();
        self.queue_redraw_all();
        tracing::info!("drag: window went to {name}");
        Some((to, pos))
    }

    /// `focus-monitor` for the output of a view: the keyboard goes to the topmost window on it
    /// and the pointer to the middle of that window, where the view shows it, else to the middle
    /// of the view. Not while the view is hidden (a fullscreen window covers its monitor, the
    /// overview is open).
    pub(crate) fn focus_view_output(&mut self, name: &str) -> Result<(), String> {
        let Some(view) = self.output_views.iter().find(|v| v.output.name() == name) else {
            return Err(format!("{name:?} is not an output view"));
        };
        if !self.is_view_shown(view) {
            return Err("The view is not shown now.".to_string());
        }
        let area = output_rect(&view.output);
        let map = rules::ViewMap::new(view.rect, area);
        let middle = (
            f64::from(view.rect.0) + f64::from(view.rect.2) / 2.0,
            f64::from(view.rect.1) + f64::from(view.rect.3) / 2.0,
        );
        let window = self
            .desk
            .top_down()
            .find(|entry| {
                let size = entry.window.geometry().size;
                layout::contains(area, layout::center(entry.pos, (size.w, size.h)))
            })
            .map(|entry| {
                let size = entry.window.geometry().size;
                (
                    entry.window.clone(),
                    layout::center(entry.pos, (size.w, size.h)),
                )
            });
        let target = window
            .as_ref()
            .map(|(_, center)| map.to_host(*center))
            .filter(|host| map.shows(*host))
            .unwrap_or(middle);
        self.let_go_of_windows();
        if let Some((window, _)) = &window {
            self.focus_window(window);
        }
        self.move_cursor(target);
        Ok(())
    }

    /// `move-to-monitor` for the output of a view: `window` goes into it keeping its offset
    /// (a maximized, snapped or fullscreen one is fitted to the view and goes back to the
    /// middle of it), takes the keyboard and the pointer follows. A window of a tiling
    /// container stays where it is. Returns the name of the output.
    pub(crate) fn move_window_to_view(
        &mut self,
        window: &Window,
        name: &str,
    ) -> Result<String, String> {
        let Some(output) = self
            .output_views
            .iter()
            .find(|view| view.output.name() == name)
            .map(|view| view.output.clone())
        else {
            return Err(format!("{name:?} is not an output view"));
        };
        let area = output_rect(&output);
        let Some(entry) = self.desk.find_by(|w| w == window) else {
            return Err("That window is on no monitor.".to_string());
        };
        if entry.container.is_some() {
            return Err("A window of a tiling container can't go to a view.".to_string());
        }
        let size = entry.window.geometry().size;
        let size = (size.w, size.h);
        let (pos, restore) = (entry.pos, entry.restore);
        if layout::contains(area, layout::center(pos, size)) {
            return Ok(name.to_owned());
        }
        let from = self.rect_for_window(pos, size);
        let moved = if restore.is_some() {
            layout::center_in(size, area)
        } else {
            layout::carry_pos(pos, size, from, area)
        };
        self.let_go_of_windows();
        self.desk.set_pos_where(|w| w == window, moved);
        self.desk.set_output_where(|w| w == window, name);
        self.desk.raise_where(|w| w == window);
        if let Some((restore_pos, restore_size)) = restore {
            self.desk.set_restore_pos_where(
                |w| w == window,
                layout::carry_pos(restore_pos, restore_size, from, area),
            );
        }
        self.relayout_view(&output, area);
        self.focus_window(window);
        let size = window.geometry().size;
        let at = self.desk.pos_of(|w| w == window).unwrap_or(moved);
        self.move_cursor(layout::center(at, (size.w, size.h)));
        self.queue_redraw_all();
        Ok(name.to_owned())
    }

    /// `output-container remove ID|NAME`: end the view and its output. The windows that were
    /// on the output go to the middle of the monitor the view was on and are laid out again.
    /// Returns the id and the output's name.
    pub fn remove_output_view(&mut self, key: &str) -> Result<(u32, String), String> {
        let id = key.parse::<u32>().ok();
        let Some(index) = self
            .output_views
            .views
            .iter()
            .position(|view| Some(view.id) == id || view.output.name() == key)
        else {
            return Err(format!("{key:?} is not an output view"));
        };
        // A move or resize of a window on the output ends: its space is going away.
        self.let_go_of_windows();
        let view = self.output_views.views.remove(index);
        // Its own window's client goes with it (jff drops the connection).
        self.output_views.windows.remove(&view.id);
        if view.owns_window {
            if let Some(window) = view.anchor.as_ref() {
                if smithay::utils::IsAlive::alive(window) {
                    if let Some(toplevel) = window.toplevel() {
                        toplevel.send_close();
                    }
                }
            }
        }
        let area = output_rect(&view.output);

        // Where the windows go: the monitor the view was on, else the first one.
        let rects = self.output_rects();
        let host = self
            .outputs
            .iter()
            .position(|output| output.name() == view.host)
            .or_else(|| (!rects.is_empty()).then_some(0))
            .map(|i| self.usable_rect(rects[i]));
        for entry in self.desk.iter_mut() {
            let size = entry.window.geometry().size;
            let size = (size.w, size.h);
            entry.window.output_leave(&view.output);
            if let Some(host) = host {
                if layout::intersects((entry.pos.0, entry.pos.1, size.0, size.1), area) {
                    entry.pos = layout::center_in(size, host);
                }
            }
        }
        // Windows that are maximized or snapped are fitted to their monitor again.
        self.relayout_outputs();
        tracing::info!(
            "output view {} removed (output {})",
            view.id,
            view.output.name()
        );
        Ok((view.id, view.output.name()))
    }

    /// Where the window `window` is, for a view attached to it.
    fn anchor_placement(&self, window: &Window) -> Placement {
        let Some(entry) = self.desk.find_by(|w| w == window) else {
            return Placement::Gone;
        };
        if !self.desk.is_visible(entry) {
            return Placement::Parked;
        }
        // A tabbed container shows its focused member only, and a zoomed member covers the rest.
        if let Some(container) = entry.container.and_then(|id| self.desk.container(id)) {
            if container.zoomed().is_some_and(|zoomed| zoomed != entry.id) {
                return Placement::Parked;
            }
        }
        let size = entry.window.geometry().size;
        let pos = crate::feature::containers::drawn_pos(&self.desk, entry);
        let room = (pos.0, pos.1, size.w, size.h);
        let rects = self.output_rects();
        let center = layout::center((room.0, room.1), (room.2, room.3));
        let Some(host) = layout::nearest(center, &rects).and_then(|i| self.outputs.get(i)) else {
            return Placement::Parked;
        };
        Placement::At {
            host: host.name(),
            workspace: entry.workspace,
            room,
        }
    }

    /// Put the views attached to a window where their windows are (`output-container attach`):
    /// in the middle of the window, on its monitor and workspace, parked while it is not on
    /// screen, and let go of when it is gone. Cheap (at most `MAX_VIEWS` views, and none
    /// attached ends at once), so every frame calls it first, before anything reads a view's
    /// place. Asks for a frame when something changed.
    pub(crate) fn sync_anchored_views(&mut self) {
        if self
            .output_views
            .views
            .iter()
            .all(|view| view.anchor.is_none() && view.wants_window.is_none())
        {
            return;
        }
        let now = self.start_time.elapsed().as_millis() as u64;
        let (mut changed, mut resized) = (false, false);
        let mut remove: Vec<u32> = Vec::new();
        // A view made with its own window is attached to it as soon as it has opened.
        for i in 0..self.output_views.views.len() {
            let Some((app_id, since)) = self.output_views.views[i].wants_window.clone() else {
                continue;
            };
            let found = self
                .desk
                .all_top_down()
                .map(|entry| entry.window.clone())
                .find(|window| crate::feature::overview_mode::app_id_of(window) == app_id);
            let view = &mut self.output_views.views[i];
            match found {
                Some(window) => {
                    view.anchor = Some(window);
                    view.wants_window = None;
                    changed = true;
                }
                None if now.saturating_sub(since) > VIEW_WINDOW_WAIT_MS => remove.push(view.id),
                None => {}
            }
        }
        for i in 0..self.output_views.views.len() {
            let Some(anchor) = self.output_views.views[i].anchor.clone() else {
                continue;
            };
            let placement = self.anchor_placement(&anchor);
            let view = &mut self.output_views.views[i];
            match placement {
                Placement::Gone if view.owns_window => remove.push(view.id),
                Placement::Gone => {
                    view.anchor = None;
                    view.parked = false;
                    changed = true;
                }
                Placement::Parked => {
                    changed |= !view.parked;
                    view.parked = true;
                }
                Placement::At {
                    host,
                    workspace,
                    room,
                } => {
                    let area = output_rect(&view.output);
                    let rect = rules::attach_rect(room, (area.2, area.3), view.fixed);
                    changed |= view.parked
                        || view.rect != rect
                        || view.host != host
                        || view.workspace != workspace;
                    view.parked = false;
                    view.rect = rect;
                    view.host = host;
                    view.workspace = workspace;
                    view.above = Some(anchor);
                    if !view.fixed {
                        let wanted = rules::follow_size(rect);
                        let before = view.pending;
                        view.pending.note(wanted, (area.2, area.3), now);
                        resized |= view.pending != before;
                    }
                }
            }
        }
        if resized {
            self.arm_view_timer();
        }
        // The window of a view is gone (or never came): so is the view.
        for id in remove {
            let _ = self.remove_output_view(&id.to_string());
            changed = true;
        }
        if changed {
            self.queue_redraw_all();
        }
    }

    /// `output-container window [WxH]`: a view that is a window. It makes the view and opens
    /// a toplevel for it, with the app id `jff-view-ID`, from inside jff (`window.rs`): it
    /// opens as any window does, joins the tiling container or tab strip that has the
    /// keyboard, and the view is attached to it (`sync_anchored_views`) the moment it has
    /// opened. Closing the window ends the view, and removing the view closes the window.
    /// Returns what was made and the app id.
    pub fn create_output_view_window(
        &mut self,
        size: Option<(i32, i32)>,
    ) -> Result<(ViewMade, String), String> {
        let made = self.create_output_view(size)?;
        let app_id = format!("jff-view-{}", made.id);
        let title = format!("Output {}", made.output);
        if let Err(err) = self.start_view_window(made.id, app_id.clone(), title) {
            let _ = self.remove_output_view(&made.id.to_string());
            return Err(format!("cannot open the window of the view: {err:#}"));
        }
        let now = self.start_time.elapsed().as_millis() as u64;
        if let Some(view) = self
            .output_views
            .views
            .iter_mut()
            .find(|view| view.id == made.id)
        {
            view.wants_window = Some((app_id.clone(), now));
            view.owns_window = true;
            // Nowhere to be seen until the window has a place to put it in.
            view.parked = true;
        }
        Ok((made, app_id))
    }

    /// `output-container attach ID|NAME WINDOW`: draw the view in the middle of `window`, in
    /// front of it, from now on. The window is an ordinary one (a tile, a tab, floating), so
    /// it is placed, tabbed, dragged and closed as any, and the view follows it.
    pub fn attach_output_view(
        &mut self,
        key: &str,
        window: &Window,
    ) -> Result<(u32, Option<u64>), String> {
        let id = key.parse::<u32>().ok();
        let Some(index) = self
            .output_views
            .views
            .iter()
            .position(|view| Some(view.id) == id || view.output.name() == key)
        else {
            return Err(format!("{key:?} is not an output view"));
        };
        if self.desk.find_by(|w| w == window).is_none() {
            return Err("that window is gone".to_string());
        }
        // No views inside views, and a view can't sit on a window of its own output.
        if self.view_map_of(window).is_some() {
            return Err("an output view can't be attached to a window inside a view".to_string());
        }
        let own = self.output_views.views[index].id;
        if self
            .output_views
            .views
            .iter()
            .any(|view| view.anchor.as_ref() == Some(window) && view.id != own)
        {
            return Err("another view is attached to that window".to_string());
        }
        let view = &mut self.output_views.views[index];
        view.anchor = Some(window.clone());
        view.parked = false;
        let id = view.id;
        self.sync_anchored_views();
        self.queue_redraw_all();
        let window_id = window
            .user_data()
            .get::<crate::ipc::WindowId>()
            .map(|id| id.0);
        Ok((id, window_id))
    }

    /// `output-container detach ID|NAME`: the view stays where it is, placed by itself again.
    pub fn detach_output_view(&mut self, key: &str) -> Result<u32, String> {
        let id = key.parse::<u32>().ok();
        let Some(view) = self
            .output_views
            .views
            .iter_mut()
            .find(|view| Some(view.id) == id || view.output.name() == key)
        else {
            return Err(format!("{key:?} is not an output view"));
        };
        view.anchor = None;
        view.parked = false;
        let id = view.id;
        self.queue_redraw_all();
        Ok(id)
    }

    /// `output-container list`: the views as JSON.
    pub fn output_views_json(&self) -> String {
        let views: Vec<String> = self
            .output_views
            .iter()
            .map(|view| {
                let output = output_rect(&view.output);
                format!(
                    "{{\"id\":{},\"output\":{},\"host\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"output_width\":{},\"output_height\":{},\"fixed\":{},\"shown\":{},\"anchor\":{}}}",
                    view.id,
                    json_str(&view.output.name()),
                    json_str(&view.host),
                    view.rect.0,
                    view.rect.1,
                    view.rect.2,
                    view.rect.3,
                    output.2,
                    output.3,
                    view.fixed,
                    self.is_view_shown(view),
                    view.anchor
                        .as_ref()
                        .and_then(|w| w.user_data().get::<crate::ipc::WindowId>().map(|id| id.0))
                        .map_or_else(|| "null".to_string(), |id| id.to_string()),
                )
            })
            .collect();
        format!("{{\"ok\":true,\"views\":[{}]}}\n", views.join(","))
    }
}
