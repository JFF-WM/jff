//! Starting a tiling container by dropping a window beside a snapped one, and putting windows
//! into a container that exists.
//!
//! This is the Smithay side. The geometry (which half is empty, which axis the split takes) is
//! in `primitives::container_drop`, and the bookkeeping (the tree, the members, where the
//! container sits) in `desk::container`, both pure and unit-tested.
//!
//! With `tiling-containers` on, a window let go inside the empty half of a monitor that has a
//! window snapped to one side starts a container with the two of them. A window let go over a
//! container joins it, and so does a new window that opens while a container has the keyboard.
//! Everything else about a drop stays as it is, and with the setting off nothing in here runs.

use std::time::Instant;

use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::Window;
use smithay::input::pointer::{Focus, GrabStartData};
use smithay::utils::{IsAlive, Logical, Physical, Point, Rectangle, Serial, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use crate::config::{Border, Config, ContainerMode, WindowFacts, WindowRule};
use crate::desk::{ContainerError, ContainerId, Desk, Entry, Pos, Side, WindowId, WindowMode};
use crate::feature::osd::toplevel_names;
use crate::feature::outputs::output_rect;
use crate::feature::overview_mode::thumb_elements;
use crate::feature::tabs::{strip_slot, tab_slot};
use crate::input::grabs::r#move::shrunk_geometry;
use crate::input::grabs::tile_move::{TileMoveEnd, TileMoveGrab};
use crate::input::grabs::tile_resize::TileResizeGrab;
use crate::input::BTN_LEFT;
use crate::primitives::container_drop::{in_empty_half, leaf_drop, opposite, LeafDrop};
use crate::primitives::container_view;
use crate::primitives::geom;
use crate::primitives::layout::{self, Rect};
use crate::primitives::overview_grid::Thumb;
use crate::primitives::tile_tree::Edge;
use crate::protocol::layer_shell::{ABOVE_WINDOWS, BELOW_WINDOWS};
use crate::protocol::toplevel_tag;
use crate::render::effects::border::phase as border_phase_ms;
use crate::render::effects::rounded::{make_ring, ring_area, RingMotion, RingStyle};
use crate::render::elements::JffElement;
use crate::state::{configure_member, configure_mode, JffState};

/// Width of a container's border when the config has no `border` block of its own to take it
/// from: a container is always drawn with one.
const DEFAULT_BORDER_WIDTH: i32 = 2;

/// Least room (px) either side of a divider keeps when it is dragged.
const MIN_TILE: i32 = 80;

/// Longest sides of the picture that follows the pointer while a window of a container is
/// carried. A smaller window is shown at its real size.
const CARRY_MAX: (i32, i32) = (360, 240);

/// The border of the carried picture: a dark hairline against the picture, so it stands out
/// from an app of any colour, and a neon ring of `CARRY_RING` px outside it whose bloom
/// spreads `CARRY_BLOOM` px. Its two colours flow round it, a turn of the comets takes
/// `CARRY_PERIOD_MS`.
const CARRY_HAIRLINE: i32 = 1;
const CARRY_HAIRLINE_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.7];
const CARRY_RING: i32 = 3;
const CARRY_BLOOM: i32 = 18;
const CARRY_PERIOD_MS: u64 = 2600;
const CARRY_COLOR: [f32; 4] = [0.22, 0.86, 1.0, 1.0];
const CARRY_COLOR_2: [f32; 4] = [0.66, 0.42, 1.0, 1.0];

/// The focused container as a backdrop for one frame: the windows below it that lie inside its
/// area are not drawn, so the gaps between its tiles show the wallpaper and not them. Walk the
/// windows top down and ask [`Backdrop::hides`] of each.
pub struct Backdrop {
    container: ContainerId,
    area: Rect,
    /// Set once the container's own windows have been passed, everything after is below it.
    below: bool,
}

impl Backdrop {
    /// Whether `entry`, drawn at `drawn` with `size`, is left out. A member of the container
    /// never is, nor a window above it, nor one that sticks out of its area (it would pop in
    /// and out as the container is focused).
    pub fn hides(&mut self, entry: &Entry<Window>, drawn: Pos, size: (i32, i32)) -> bool {
        if entry.container == Some(self.container) {
            self.below = true;
            return false;
        }
        if !self.below {
            return false;
        }
        let (x, y, w, h) = self.area;
        drawn.0 >= x && drawn.1 >= y && drawn.0 + size.0 <= x + w && drawn.1 + size.1 <= y + h
    }
}

impl Backdrop {
    /// The backdrop of the container that has the keyboard, `None` when `hide-behind-containers`
    /// is off, when no container is focused, or when it is not laid out. Takes the parts of the
    /// state it reads, not the state, so a frame can ask for it while the backend is borrowed.
    pub fn of_focused(
        config: &Config,
        desk: &Desk<Window>,
        focused: Option<&Window>,
    ) -> Option<Self> {
        if !config.hide_behind_containers() {
            return None;
        }
        let focused = focused?;
        let container = desk.container_of(|w| w == focused)?;
        let area = desk.container(container)?.area()?;
        // A little room around, for the border and the rounding of the area.
        let area = layout::grow(area, config.snap_gap().max(DEFAULT_BORDER_WIDTH));
        Some(Self {
            container,
            area,
            below: false,
        })
    }
}

/// A window of a tiling container on its way to another place: what the frame needs to draw it
/// at the pointer. The window itself stays in the tree, and in its tile, until it is put down.
#[derive(Clone)]
pub struct TileCarry {
    pub window: Window,
    /// Where the pointer held it: its share of the window's width and height (0..=1), so the
    /// picture hangs from the pointer at the spot the window was grabbed by.
    pub anchor: (f64, f64),
    /// Drawn once the pointer has moved: a click that never moves a window shows nothing.
    pub shown: bool,
    /// Where it would be put down if let go now, `None` where letting go changes nothing.
    pub drop: Option<TileDrop>,
    /// Taken by its tab in a tabbed container's strip.
    pub tab: bool,
    /// Carried with everything that is tiled with it: its whole container (`container-grab`),
    /// or its whole group when `tab` is set too (the tab of a group). The window is the one
    /// that has the focus in it, and its picture is what is drawn.
    pub whole: bool,
    /// Id of the highlight's fill, kept so the damage tracking sees one element move.
    pub fill: Id,
    /// When the carry began: the animation of the borders is measured from it.
    pub since: Instant,
}

/// The place a carried window goes to when put down: what the user sees highlighted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileDrop {
    /// In the shared space.
    pub rect: Rect,
    /// The window leaves its container (an edge of the monitor, or off every container) and is
    /// maximized, it does not take a place in a tree: drawn in another colour.
    pub leaves: bool,
}

/// Highlight of the place a carried window goes to: ring width, and the colours of a place in
/// a container and of leaving it (straight alpha), the fill is the colour at `FILL_ALPHA`.
const DROP_RING: i32 = 3;
const DROP_FILL_ALPHA: f32 = 0.22;
const DROP_IN: [f32; 4] = [0.25, 0.55, 1.0, 1.0];
const DROP_OUT: [f32; 4] = [1.0, 0.65, 0.2, 1.0];
/// The second colour of the moving ring of each (`DROP_IN`, `DROP_OUT`), and its turn.
const DROP_IN_2: [f32; 4] = [0.62, 0.9, 1.0, 1.0];
const DROP_OUT_2: [f32; 4] = [1.0, 0.9, 0.45, 1.0];
const DROP_PERIOD_MS: u64 = 3200;

/// The smallest `(width, height)` the client of `window` accepts (`xdg_toplevel.set_min_size`),
/// `0` along a side it sets no limit for.
fn window_min_size(window: &Window) -> (i32, i32) {
    let Some(toplevel) = window.toplevel() else {
        return (0, 0);
    };
    with_states(toplevel.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let size = cached.current().min_size;
        (size.w.max(0), size.h.max(0))
    })
}

/// The half of `rect` on `side`: where a window dropped beside a leaf on that side lands.
pub(crate) fn half_of(rect: Rect, side: Side) -> Rect {
    let (x, y, w, h) = rect;
    match side {
        Side::Left => (x, y, w / 2, h),
        Side::Right => (x + w - w / 2, y, w / 2, h),
        Side::Top => (x, y, w, h / 2),
        Side::Bottom => (x, y + h - h / 2, w, h / 2),
    }
}

/// Where windows go in a container, see [`JffState::put_in_container`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// A tab of their own each, from this place of the strip on.
    Tab(usize),
    /// Tiled on this side of a window of the container.
    Beside(WindowId, Side),
}

impl JffState {
    /// `windows` go into container `id` at `place`, in order, out of the one they are in. A
    /// tiled container that comes whole as a tab stays tiled in it. The first gets the keyboard.
    pub(crate) fn put_in_container(&mut self, windows: &[Window], id: ContainerId, place: Place) {
        let Some(first) = windows.first() else {
            return;
        };
        let from = self.desk.container_of(|w| w == first);
        let whole = from.filter(|from| {
            windows.len() > 1
                && self.desk.members(*from).len() == windows.len()
                && !self.container_is_tabbed(*from)
        });
        let result = match (whole, place) {
            (Some(from), Place::Tab(index)) => self.desk.absorb_container_as_tab(from, id, index),
            _ => self.put_each_in_container(windows, id, place),
        };
        if let Err(err) = result {
            tracing::warn!("could not put a window into the container: {err:?}");
        }
        self.retile_container(id);
        self.autosave_container_layout(id);
        if let Some(from) = from.filter(|from| *from != id) {
            self.retile_container(from);
        }
        self.focus_window(first);
    }

    fn put_each_in_container(
        &mut self,
        windows: &[Window],
        id: ContainerId,
        place: Place,
    ) -> Result<(), ContainerError> {
        let gap = self.config.snap_gap();
        let mut place = place;
        for window in windows {
            let joins = self.desk.container_of(|w| w == window).is_none();
            if joins {
                self.desk.join_container(id, None, |w| w == window, gap)?;
            }
            let Some(own) = self.desk.find_by(|w| w == window).map(|entry| entry.id) else {
                continue;
            };
            match place {
                Place::Tab(index) => {
                    // A window that just joined is a tab already, which moves the ones after it.
                    let views = self.desk.container(id).map(|c| c.tab_views());
                    let joined_at = views
                        .filter(|_| joins)
                        .and_then(|views| views.iter().position(|tab| tab.window == own));
                    let at = index + usize::from(joined_at.is_some_and(|own| own < index));
                    self.desk.move_member_as_tab(|w| w == window, id, at)?;
                    place = Place::Tab(index + 1);
                }
                Place::Beside(target, side) => {
                    let drop = LeafDrop::Beside(side);
                    // In a tabbed container the two become one tab, unless they are already.
                    let tabbed = self.container_is_tabbed(id);
                    if !tabbed
                        || self.desk.tile_tab_into(|w| w == window, target, drop)
                            == Err(ContainerError::SameWindow)
                    {
                        self.desk
                            .move_member(|w| w == window, id, target, drop, gap)?;
                    }
                    // The next one shares the room of this one, across it.
                    let next = match side {
                        Side::Left | Side::Right => Side::Bottom,
                        Side::Top | Side::Bottom => Side::Right,
                    };
                    place = Place::Beside(own, next);
                }
            }
        }
        Ok(())
    }

    /// A drag of `window` ended with the pointer at `at`. When that starts a container, starts
    /// it and returns true: the window and the snapped one are laid out by its tree and
    /// configured, and the drop is done. Returns false, having changed nothing, when it does
    /// not, and the caller finishes the drop as usual.
    ///
    /// It starts one when `tiling-containers` is on, the window is floating or maximized and in
    /// no container, `at` is in the empty half of the monitor under it (see
    /// [`in_empty_half`]), a window is snapped to the other half, and no `window-rule` with
    /// `floating` applies to the snapped window. The dragged window may be a dialog or float by
    /// rule: the user chose to put it there. The container is named by the `container-rule`
    /// that fits the snapped window, if there is one.
    ///
    /// Before that, a window let go over a container that is shown joins it instead, see
    /// [`JffState::drop_into_existing_container`].
    pub fn drop_into_container(&mut self, window: &Window, at: Point<f64, Logical>) -> bool {
        if !self.config.tiling_containers() {
            return false;
        }
        // A window the user drags onto a container wants to be in it: not even a dialog, or a
        // window a `window-rule` keeps `floating`, is left out.
        let Some(dragged) = self.desk.find_by(|w| w == window) else {
            return false;
        };
        let joins = dragged.container.is_none()
            && matches!(dragged.mode, WindowMode::Floating | WindowMode::Maximized);
        if !joins {
            return false;
        }
        // A container under the pointer takes the window in, before a new one is started beside
        // a snapped window.
        if self.drop_into_existing_container(window, at) {
            return true;
        }
        let rects = self.output_rects();
        let Some(monitor) = layout::nearest((at.x, at.y), &rects) else {
            return false;
        };
        let free = self.panel_free_rect(rects[monitor]);
        let Some((snapped, side)) = self.snapped_beside(window, &rects, monitor, free, at) else {
            return false;
        };
        // The window beside which the dragged one lands is not tiled when a rule keeps it
        // floating.
        if self.floats_by_rule(&snapped) {
            return false;
        }
        let name = self
            .with_facts(&snapped, |facts| {
                self.config.container_name_for(facts).map(str::to_owned)
            })
            .flatten();

        let id =
            match self
                .desk
                .create_container_beside(|w| *w == snapped, |w| w == window, side, name)
            {
                Ok(id) => id,
                Err(err) => {
                    tracing::warn!("could not start a container: {err:?}");
                    return false;
                }
            };
        // A member does not float, snap or maximize: its place comes from the tree.
        self.desk.float_in_place_where(|w| *w == snapped);
        self.desk.float_in_place_where(|w| w == window);

        let area = geom::inset_rect(free, self.config.maximize_inset());
        // A rule's layout first, else the way these windows were arranged before.
        if !self.auto_apply_layout_any(id, &[snapped.clone(), window.clone()]) {
            self.restore_container_layout(id);
        }
        self.tile_and_configure(id, area);
        tracing::info!(
            "container {} started beside a window snapped {side:?}",
            id.get()
        );
        true
    }

    /// A drag of `window` ended with the pointer at `at`: when that is over a container that is
    /// shown, the window joins it, split off the member under the pointer (see
    /// [`crate::desk::Desk::join_container`]), and the container is laid out again. Returns true then, and
    /// false, having changed nothing, when it does not: no container there. Any window joins
    /// (a window the user drops on a container wants to be in it, whatever a rule says or
    /// whether it is a dialog). The caller has checked that the window is floating or maximized
    /// and in no container.
    fn drop_into_existing_container(&mut self, window: &Window, at: Point<f64, Logical>) -> bool {
        let point = (at.x, at.y);
        let gap = self.config.snap_gap();
        let Some(id) = self.desk.container_at(point) else {
            return false;
        };
        let leaf = self.desk.leaf_at(id, point, gap);
        if let Err(err) = self.desk.join_container(id, leaf, |w| w == window, gap) {
            tracing::warn!("could not join the container: {err:?}");
            return false;
        }
        self.finish_join(id, window);
        tracing::info!("window dropped into container {}", id.get());
        true
    }

    /// A window that first shows (`fit_to_output_once`) joins the container that has the
    /// keyboard, when there is one. Returns true when it did: the window is in the container's
    /// layout, every member is configured, and the window has the keyboard. Returns false,
    /// having changed nothing, when it did not, and the caller places the window as usual.
    ///
    /// The container is the one of the window the keyboard was on when the toplevel was created
    /// (see `focus_before_open`), because the new window takes the keyboard itself at once: that
    /// is what it was opened from. When the user moved the keyboard to another window since, that
    /// one decides. Needs `tiling-containers`, and not the overview or a locked session. Any
    /// kind of window joins but a dialog and one a rule keeps `floating`. The container
    /// has to be on the window's workspace and monitor, shown, and without a fullscreen focused
    /// member (see [`crate::desk::Desk::container_to_join`]).
    pub(crate) fn join_container_on_map(&mut self, window: &Window) -> bool {
        if !self.config.tiling_containers() || self.overview_active() || self.session_locked() {
            tracing::debug!(
                "new window not joined: tiling-containers={} overview={} locked={}",
                self.config.tiling_containers(),
                self.overview_active(),
                self.session_locked()
            );
            return false;
        }
        let Some(root) = window
            .toplevel()
            .map(|toplevel| toplevel.wl_surface().clone())
        else {
            return false;
        };
        let opened_from = self.focus_before_open.remove(&root);
        // A dialog is not tiled: it is centred over its parent like anywhere else. Nor is a
        // window a `window-rule` keeps `floating` (the docks of OBS, say), it opens where it is.
        let dialog = self.is_dialog(window);
        let floats = self.floats_by_rule(window);
        if dialog || floats {
            let (app_id, title) = toplevel_names(&root);
            let has_parent = window.toplevel().is_some_and(|t| t.parent().is_some());
            tracing::debug!(
                "new window not joined: app-id={app_id:?} title={title:?} dialog={dialog} \
                 (has a parent: {has_parent}) floating-by-rule={floats}"
            );
            return false;
        }
        // A `layout-rule` makes this workspace `stacked`: new windows stay plain windows.
        if self.layout_mode_of(window) == ContainerMode::Stacked {
            tracing::debug!("new window not joined: its workspace is stacked");
            return false;
        }
        // With a panel or launcher menu holding the keyboard no window has it, the window the
        // user was working in is still the one the new window comes from.
        let current = self
            .focused_window()
            .or_else(|| self.focused_window.clone());
        let focus = if current.as_ref() == Some(window) {
            opened_from
        } else {
            current
        };
        let joinable = focus
            .as_ref()
            .and_then(|focus| self.desk.container_to_join(|w| w == focus, |w| w == window));
        let Some(id) = joinable else {
            tracing::debug!(
                "new window not joined: the keyboard was on a window that is in a container \
                 that takes it: no (keyboard on a window: {})",
                focus.is_some()
            );
            return self.start_layout_container(window);
        };
        let gap = self.config.snap_gap();
        if let Err(err) = self.desk.join_container(id, None, |w| w == window, gap) {
            tracing::warn!("could not join the container: {err:?}");
            return false;
        }
        self.finish_join(id, window);
        tracing::info!("new window joined container {}", id.get());
        true
    }

    /// The container a `container-rule` with a `mode` sends the new `window` to, by name.
    pub(crate) fn container_rule_join(&self, window: &Window) -> Option<String> {
        self.with_facts(window, |facts| {
            self.config.container_auto_for(facts).map(str::to_owned)
        })
        .flatten()
    }

    /// What a `layout-rule` says new windows are on the output and workspace `window` is on now.
    fn layout_mode_of(&self, window: &Window) -> ContainerMode {
        self.desk
            .find_by(|w| w == window)
            .map_or(ContainerMode::Auto, |entry| {
                self.config.container_mode(&entry.output, entry.workspace)
            })
    }

    /// A window that first shows, on an output and workspace whose `layout-rule` is `tiling` or
    /// `tabs`: it joins the container there, or starts one filling the usable area (tabs for
    /// `tabs`). `rule` is the window's `window-rule`, whose monitor and workspace are applied
    /// first so the window is judged where it will be. Returns true when the window is in a
    /// container, false, having changed nothing, for `auto`, `stacked`, a dialog, a window a
    /// rule keeps `floating`, or `tiling-containers` off. Not for restored windows or ones in a
    /// zone: the caller leaves those out.
    pub(crate) fn open_in_layout_container(
        &mut self,
        window: &Window,
        rule: Option<&WindowRule>,
    ) -> bool {
        if self.config.layout_rules().is_empty()
            || !self.config.tiling_containers()
            || self.overview_active()
            || self.session_locked()
            || self.is_dialog(window)
            || self.floats_by_rule(window)
        {
            return false;
        }
        let Some(root) = window
            .toplevel()
            .map(|toplevel| toplevel.wl_surface().clone())
        else {
            return false;
        };
        if let Some(rule) = rule {
            self.apply_rule_monitor_and_workspace(&root, rule);
        }
        let Some((pos, size, workspace, output)) = self
            .desk
            .find_by(|w| w == window)
            .filter(|e| e.container.is_none() && e.mode != WindowMode::Fullscreen)
            .map(|e| {
                (
                    e.pos,
                    e.window.geometry().size,
                    e.workspace,
                    e.output.clone(),
                )
            })
        else {
            return false;
        };
        let mode = self.config.container_mode(&output, workspace);
        if !matches!(mode, ContainerMode::Tiling | ContainerMode::Tabs) {
            return false;
        }
        self.focus_before_open.remove(&root);
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        if let Some(id) = self.desk.container_for_new(workspace, &output) {
            let gap = self.config.snap_gap();
            if let Err(err) = self.desk.join_container(id, None, |w| w == window, gap) {
                tracing::warn!(
                    "layout-rule: could not join container {}: {err:?}",
                    id.get()
                );
                return false;
            }
            self.finish_join(id, window);
            tracing::info!("layout-rule {mode:?}: window joined container {}", id.get());
            return true;
        }
        let Ok(id) = self.desk.create_container(|w| w == window, None) else {
            return false;
        };
        self.desk.float_in_place_where(|w| w == window);
        if mode == ContainerMode::Tabs {
            self.desk
                .set_container_tabs(id, Some(self.config.tabs().layout));
        }
        let area = self.snapped_area(monitor);
        self.tile_and_configure(id, area);
        self.focus_mapped_window(window);
        tracing::info!("layout-rule {mode:?}: container {} started", id.get());
        true
    }

    /// A window that first shows (`fit_to_output_once`) and whose `window-rule` says
    /// `open-in-container "NAME"`: it joins the container with that name on its workspace and
    /// monitor, and starts one that fills the monitor's usable area when there is none. The
    /// window has been moved to the rule's monitor and workspace first. Returns true when it is
    /// in a container now, laid out and configured, and has the keyboard. Returns false, having
    /// changed nothing, when `tiling-containers` is off, the overview is open or the session is
    /// locked, and the caller places the window as usual.
    pub(crate) fn open_in_named_container(
        &mut self,
        window: &Window,
        rule: &WindowRule,
        name: &str,
    ) -> bool {
        self.open_in_container_by(
            window,
            rule,
            name,
            |this, workspace, output| this.desk.container_named_on(workspace, output, name),
            Some(name),
        )
        .is_some()
    }

    /// The body of [`Self::open_in_named_container`], with the container looked up by `find`
    /// (given the workspace and monitor the window is on) and a new one started with `name`,
    /// which may be `None` for a container that carries no name. `label` is what the logs call
    /// the container. Returns the container the window is in now, `None` when nothing changed.
    pub(crate) fn open_in_container_by(
        &mut self,
        window: &Window,
        rule: &WindowRule,
        label: &str,
        find: impl FnOnce(&Self, usize, &str) -> Option<ContainerId>,
        name: Option<&str>,
    ) -> Option<ContainerId> {
        if !self.config.tiling_containers() || self.overview_active() || self.session_locked() {
            tracing::info!(
                "open-in-container {label:?} skipped: tiling-containers={} overview={} locked={}",
                self.config.tiling_containers(),
                self.overview_active(),
                self.session_locked()
            );
            return None;
        }
        let root = window
            .toplevel()
            .map(|toplevel| toplevel.wl_surface().clone())?;
        self.apply_rule_monitor_and_workspace(&root, rule);
        let Some((pos, size, workspace, output)) = self
            .desk
            .find_by(|w| w == window)
            .filter(|e| e.container.is_none() && e.mode != WindowMode::Fullscreen)
            .map(|e| {
                (
                    e.pos,
                    e.window.geometry().size,
                    e.workspace,
                    e.output.clone(),
                )
            })
        else {
            tracing::info!(
                "open-in-container {label:?} skipped: window is in a container or fullscreen"
            );
            return None;
        };
        let gap = self.config.snap_gap();
        if let Some(id) = find(self, workspace, &output) {
            if let Err(err) = self.desk.join_container(id, None, |w| w == window, gap) {
                tracing::warn!("could not join container {label:?}: {err:?}");
                return None;
            }
            // A container that was never laid out (it has no area yet) gets the usable area.
            if self
                .desk
                .container(id)
                .is_some_and(|container| container.area().is_none())
            {
                let monitor = self.rect_for_window(pos, (size.w, size.h));
                let area = self.snapped_area(monitor);
                self.tile_and_configure(id, area);
            }
            self.finish_join(id, window);
            if let Some(name) = name {
                self.template_layout_sync(id, name);
            }
            tracing::info!(
                "window rule: window joined container {label:?} ({})",
                id.get()
            );
            return Some(id);
        }
        tracing::info!(
            "open-in-container {label:?}: no container on workspace {workspace} of {output:?}, starting one"
        );
        let id = self
            .desk
            .create_container(|w| w == window, name.map(str::to_owned))
            .ok()?;
        self.desk.float_in_place_where(|w| w == window);
        if name.and_then(|name| self.config.container_mode_named(name)) == Some(ContainerMode::Tabs)
        {
            self.desk
                .set_container_tabs(id, Some(self.config.tabs().layout));
        }
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let area = self.snapped_area(monitor);
        self.tile_and_configure(id, area);
        if let Some(name) = name {
            self.template_layout_sync(id, name);
        }
        tracing::info!("window rule: container {label:?} ({}) started", id.get());
        Some(id)
    }

    /// `window` has just joined container `id`: lay the container out again, configuring every
    /// member, and give the keyboard to the window (unless `focus-new-windows` is off and the
    /// keyboard is somewhere else, see `focus_mapped_window`).
    fn finish_join(&mut self, id: ContainerId, window: &Window) {
        self.auto_apply_layout(id, window);
        self.retile_container(id);
        self.autosave_container_layout(id);
        self.focus_mapped_window(window);
    }

    /// Applies the `container-rule` `layout` that fits `window`, which just joined container `id`, if there is one.
    fn auto_apply_layout(&mut self, id: ContainerId, window: &Window) -> bool {
        let layout = self
            .with_facts(window, |facts| {
                self.config.container_layout_for(facts).map(str::to_owned)
            })
            .flatten()
            // No `container-rule` layout: the container of a `container-template` has the layout
            // saved under the template's name, when there is one.
            .or_else(|| self.template_layout_name(id));
        let Some(layout) = layout else {
            return false;
        };
        match self.apply_layout_to(id, &layout) {
            Ok(_) => {
                self.layout_autosave.insert(id, layout);
                true
            }
            Err(why) => {
                tracing::warn!("container-rule layout {layout:?} not applied: {why}");
                false
            }
        }
    }

    /// Applies the first `container-rule` `layout` that fits one of `windows`, the members of the new container `id`.
    /// Returns true when one applied.
    fn auto_apply_layout_any(&mut self, id: ContainerId, windows: &[Window]) -> bool {
        for window in windows {
            if self.auto_apply_layout(id, window) {
                return true;
            }
        }
        false
    }

    /// A window whose `container-rule` has a `layout` opened with no container to join: it starts one that fills the usable area, and the windows that open from it join.
    fn start_layout_container(&mut self, window: &Window) -> bool {
        let layout = self
            .with_facts(window, |facts| {
                self.config.container_layout_for(facts).map(str::to_owned)
            })
            .flatten();
        let Some(layout) = layout else {
            return false;
        };
        let Some((pos, size)) = self
            .desk
            .find_by(|w| w == window)
            .filter(|e| e.container.is_none() && e.mode != WindowMode::Fullscreen)
            .map(|e| (e.pos, e.window.geometry().size))
        else {
            return false;
        };
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let area = self.snapped_area(monitor);
        let name = self
            .with_facts(window, |facts| {
                self.config.container_name_for(facts).map(str::to_owned)
            })
            .flatten();
        let Ok(id) = self.desk.create_container(|w| w == window, name) else {
            return false;
        };
        self.desk.float_in_place_where(|w| w == window);
        self.tile_and_configure(id, area);
        self.layout_autosave.insert(id, layout);
        tracing::info!(
            "container {} started by a window with a container-rule layout",
            id.get()
        );
        true
    }

    /// The window snapped to one side of monitor `monitor` that leaves the half `at` is in
    /// empty, and the side. Of several, the one on top. Not `dragged`, not a member of a
    /// container, and not one that has a window snapped to the opposite side: then the half is
    /// not empty.
    fn snapped_beside(
        &self,
        dragged: &Window,
        rects: &[Rect],
        monitor: usize,
        free: Rect,
        at: Point<f64, Logical>,
    ) -> Option<(Window, Side)> {
        let mut snapped = Vec::new();
        // The current workspace only, topmost first.
        for entry in self.desk.top_down() {
            let WindowMode::Snapped(side) = entry.mode else {
                continue;
            };
            if entry.window == *dragged || entry.container.is_some() {
                continue;
            }
            let size = entry.window.geometry().size;
            let center = layout::center(entry.pos, (size.w, size.h));
            if layout::nearest(center, rects) == Some(monitor) {
                snapped.push((entry.window.clone(), side));
            }
        }
        snapped
            .iter()
            .find(|(_, side)| {
                in_empty_half(free, *side, (at.x, at.y))
                    && !snapped.iter().any(|(_, other)| *other == opposite(*side))
            })
            .cloned()
    }

    /// Whether `window` is a dialog: it belongs to another window (it has a parent), or said it
    /// is one (xdg-dialog). Dialogs are never tiled into a container.
    fn is_dialog(&self, window: &Window) -> bool {
        window.toplevel().is_some_and(|toplevel| {
            toplevel.parent().is_some() || self.dialog_toplevels.contains(toplevel.wl_surface())
        })
    }

    /// Whether the first `window-rule` that fits `window` says `floating`.
    fn floats_by_rule(&self, window: &Window) -> bool {
        self.with_facts(window, |facts| {
            self.config
                .window_rule_for(facts)
                .is_some_and(|rule| rule.floating)
        })
        .unwrap_or(false)
    }

    /// Ask `f` about what a rule can see of `window` now. `restored` is not known after the
    /// first commit and counts as false, the same as for a window that never was.
    pub(crate) fn with_facts<R>(
        &self,
        window: &Window,
        f: impl FnOnce(&WindowFacts<'_>) -> R,
    ) -> Option<R> {
        let toplevel = window.toplevel()?;
        let root = toplevel.wl_surface();
        let (app_id, title) = toplevel_names(root);
        let tag = toplevel_tag::tag_of(root);
        let process = crate::state::process_of(root);
        let dialog = self.is_dialog(window);
        Some(f(&WindowFacts {
            app_id: &app_id,
            title: &title,
            tag: tag.as_deref(),
            process: process.as_deref(),
            dialog,
            restored: false,
        }))
    }

    /// The look of a container's border, see [`container_border_style`].
    pub fn container_border_style(&self) -> Border {
        container_border_style(&self.config)
    }

    /// The container whose border is under `at`, if any. Only containers that are shown count.
    pub fn container_border_at(&self, at: Point<f64, Logical>) -> Option<ContainerId> {
        let reach = self.container_border_style().width;
        let mut shown: Vec<ContainerId> = Vec::new();
        for entry in self.desk.top_down() {
            if let Some(id) = entry.container {
                if !shown.contains(&id) {
                    shown.push(id);
                }
            }
        }
        shown.into_iter().find(|id| {
            self.desk
                .container(*id)
                .and_then(|container| container.area())
                .is_some_and(|area| container_view::on_border(area, reach, (at.x, at.y)))
        })
    }

    /// Select a container: raise it, with all its windows, and give the keyboard to the window
    /// it had focused. Returns false when there is no such container.
    pub fn select_container(&mut self, id: ContainerId) -> bool {
        let Some(focused) = self.desk.container(id).map(|container| container.focused()) else {
            return false;
        };
        let Some(window) = self
            .desk
            .find_by_id(focused)
            .map(|entry| entry.window.clone())
        else {
            return false;
        };
        if self.desk.is_hidden(|w| *w == window) {
            self.show_workspace_of(&window);
        }
        self.focus_window(&window);
        true
    }

    /// A button went down at `at` with no window under it. When that is the border of a
    /// container, selects the container and returns true. Not under a panel, which gets the
    /// click itself, and not with `tiling-containers` off.
    pub fn border_click(&mut self, at: Point<f64, Logical>) -> bool {
        if !self.config.tiling_containers() {
            return false;
        }
        if self.layer_under(at, &ABOVE_WINDOWS).is_some()
            || self.layer_popup_under(at, &BELOW_WINDOWS).is_some()
        {
            return false;
        }
        match self.container_border_at(at) {
            Some(id) => self.select_container(id),
            None => false,
        }
    }

    /// A container's cell was dropped on `target`, a monitor, from the overview. The container
    /// goes there whole, the same tree, on that monitor's shown workspace, on top, and fills
    /// the monitor's usable area whatever size the monitors are. Returns false when there is
    /// no such container.
    pub fn drop_container(&mut self, id: ContainerId, target: Rect) -> bool {
        let Some(first) = self
            .desk
            .members(id)
            .first()
            .map(|entry| entry.window.clone())
        else {
            return false;
        };
        if let Some(output) = self.output_for_rect(target) {
            self.desk.set_output_where(|w| *w == first, &output.name());
        }
        self.desk.raise_where(|w| *w == first);
        let area = self.container_area(target);
        self.tile_and_configure(id, area);
        true
    }

    /// Container `id` was dropped from the overview with the pointer at `at`, over another
    /// container that is shown: every window of `id` joins that one, the way a single window
    /// does ([`JffState::drop_into_existing_container`]). The first is split off the member
    /// under the pointer, each of the others off the one that went in before it, so they stay
    /// together. `id` is gone with its last window, and the container they joined is laid out
    /// again. Returns false, having changed nothing, when `tiling-containers` is off or there
    /// is no other container under the pointer.
    pub fn drop_container_into(&mut self, id: ContainerId, at: Point<f64, Logical>) -> bool {
        if !self.config.tiling_containers() {
            return false;
        }
        let point = (at.x, at.y);
        let gap = self.config.snap_gap();
        let Some(target) = self.desk.container_at(point).filter(|target| *target != id) else {
            return false;
        };
        // A tiling container dropped on a tabbed one becomes a tab of it, its windows staying
        // tiled among themselves.
        if self.container_is_tabbed(target) && !self.container_is_tabbed(id) {
            let Some((index, _)) = tab_slot(&self.desk, target, point) else {
                return false;
            };
            if let Err(err) = self.desk.absorb_container_as_tab(id, target, index) {
                tracing::warn!("could not make the container a tab: {err:?}");
                return false;
            }
            self.retile_container(target);
            let focus = self
                .desk
                .container(target)
                .and_then(|container| self.desk.find_by_id(container.focused()))
                .map(|entry| entry.window.clone());
            if let Some(window) = focus {
                self.focus_window(&window);
            }
            tracing::info!(
                "container {} became a tab of container {}",
                id.get(),
                target.get()
            );
            return true;
        }
        let Some(mut leaf) = self.desk.leaf_at(target, point, gap) else {
            return false;
        };
        let focused = self.desk.container(id).map(|c| c.focused());
        let members: Vec<(Window, bool)> = self
            .desk
            .members(id)
            .iter()
            .map(|entry| (entry.window.clone(), Some(entry.id) == focused))
            .collect();
        let mut focus = None;
        let mut joined = false;
        for (window, was_focused) in &members {
            let moved = self
                .desk
                .move_member(|w| w == window, target, leaf, LeafDrop::Swap, gap);
            if let Err(err) = moved {
                tracing::warn!("could not move a window into the container: {err:?}");
                continue;
            }
            joined = true;
            if let Some(entry) = self.desk.find_by(|w| w == window) {
                leaf = entry.id;
            }
            if *was_focused || focus.is_none() {
                focus = Some(window.clone());
            }
        }
        if !joined {
            return false;
        }
        self.retile_container(target);
        self.autosave_container_layout(target);
        // Windows that could not move are still in `id`, if it is still there.
        if self.desk.container(id).is_some() {
            self.retile_container(id);
        }
        if let Some(window) = focus {
            self.focus_window(&window);
        }
        tracing::info!(
            "container {} dropped into container {}",
            id.get(),
            target.get()
        );
        true
    }

    /// Make every container fill the usable area of its monitor again, after the monitors
    /// changed size, moved, or one went away (its container then takes the closest one). A
    /// container that already fills it is left alone.
    pub fn refit_containers(&mut self) {
        let rects = self.output_rects();
        if rects.is_empty() {
            return;
        }
        let containers: Vec<(ContainerId, String, Option<Rect>)> = self
            .desk
            .containers()
            .map(|c| (c.id(), c.output().to_owned(), c.area()))
            .collect();
        for (id, output, old) in containers {
            let Some(old) = old else {
                continue;
            };
            let named = self
                .outputs
                .iter()
                .find(|o| o.name() == output)
                .map(output_rect);
            let Some(rect) = named.or_else(|| {
                layout::nearest(layout::center((old.0, old.1), (old.2, old.3)), &rects)
                    .map(|i| rects[i])
            }) else {
                continue;
            };
            let area = self.container_area(rect);
            if area != old {
                self.tile_and_configure(id, area);
            }
        }
    }

    /// Start a drag of the shared edges `edges` of `window` when it is a member of a container,
    /// and return true: the divider of the container's tree moves, the windows on both sides of
    /// it follow, and the window is not sized by itself. Returns false for a window in no
    /// container, which resizes as always. A maximized or fullscreen member has no divider to
    /// drag, it is answered with true and nothing happens.
    pub fn start_member_resize(
        &mut self,
        window: &Window,
        start_data: GrabStartData<JffState>,
        edges: geom::Edges,
        serial: Serial,
    ) -> bool {
        let Some(id) = self.desk.container_of(|w| w == window) else {
            return false;
        };
        let filled = self.desk.is_maximized(|w| w == window)
            || self.desk.mode_of(|w| w == window) == WindowMode::Fullscreen;
        let (Some(pointer), Some(pos), false) = (
            self.seat.get_pointer(),
            self.desk.pos_of(|w| w == window),
            filled,
        ) else {
            return true;
        };
        let size = window.geometry().size;
        let grab = TileResizeGrab::new(
            start_data,
            window.clone(),
            id,
            edges,
            (pos.0, pos.1, size.w, size.h),
        );
        pointer.set_grab(self, grab, serial, Focus::Clear);
        // After it: an older grab ends its own drag.
        self.start_tile_drag(id);
        true
    }

    /// The pointer of a drag that began with `window` at `rect` has moved by `delta`: move the
    /// edges being dragged there, in the container's tree. Returns whether the tree changed.
    /// The windows are not laid out, the caller does (see [`JffState::retile_container`]).
    pub fn resize_member(
        &mut self,
        window: &Window,
        edges: geom::Edges,
        rect: Rect,
        delta: (i32, i32),
    ) -> bool {
        let gap = self.config.snap_gap();
        let dragged = [
            (edges.left, Edge::Left, rect.0 + delta.0),
            (edges.right, Edge::Right, rect.0 + rect.2 + delta.0),
            (edges.top, Edge::Top, rect.1 + delta.1),
            (edges.bottom, Edge::Bottom, rect.1 + rect.3 + delta.1),
        ];
        let mut moved = false;
        for (on, edge, to) in dragged {
            if !on {
                continue;
            }
            let ratio = self.desk.resize_container_with_mins(
                |w| w == window,
                edge,
                to,
                gap,
                MIN_TILE,
                &window_min_size,
            );
            if tracing::enabled!(tracing::Level::DEBUG) {
                let members: Vec<String> = self
                    .desk
                    .container_of(|w| w == window)
                    .map(|id| self.desk.members(id))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|entry| {
                        let size = entry.window.geometry().size;
                        format!(
                            "{}x{} (min {:?})",
                            size.w,
                            size.h,
                            window_min_size(&entry.window)
                        )
                    })
                    .collect();
                tracing::debug!(
                    "container resize {edge:?} to {to}: ratio {ratio:?}, members {members:?}"
                );
            }
            moved |= matches!(ratio, Ok(Some(_)));
        }
        moved
    }

    /// Pick up the window of container `window` with the pointer and carry it until `end`
    /// (see [`TileMoveGrab`]). Returns true when the grab started. Returns false for a window
    /// in no container, one that is fullscreen, and with `tiling-containers` off: the caller
    /// moves it as any window.
    pub fn start_tile_move(
        &mut self,
        window: &Window,
        start_data: GrabStartData<JffState>,
        serial: Serial,
        end: TileMoveEnd,
        tab: bool,
    ) -> bool {
        if !self.config.tiling_containers() || self.desk.container_of(|w| w == window).is_none() {
            return false;
        }
        if self.desk.mode_of(|w| w == window) == WindowMode::Fullscreen {
            return false;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        // Where the window was taken by: the picture is drawn hanging from the pointer there.
        // A window picked up by key may be far from the pointer: its middle then.
        let start = start_data.location;
        let anchor = match self.desk.pos_of(|w| w == window) {
            Some(pos) => {
                let size = window.geometry().size;
                let (w, h) = (f64::from(size.w.max(1)), f64::from(size.h.max(1)));
                let fx = (start.x - f64::from(pos.0)) / w;
                let fy = (start.y - f64::from(pos.1)) / h;
                if (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy) {
                    (fx, fy)
                } else {
                    (0.5, 0.5)
                }
            }
            None => (0.5, 0.5),
        };
        // An open menu closes now: the end of this grab moves the keyboard, and closing the menu
        // there would wait forever for the pointer's lock.
        self.end_popup_grab();
        let grab = TileMoveGrab::new(start_data, window.clone(), end, tab);
        pointer.set_grab(self, grab, serial, Focus::Clear);
        // After the grab is set: replacing a grab runs the old one's `unset`, which clears this.
        self.tile_carry = Some(TileCarry {
            window: window.clone(),
            anchor,
            shown: false,
            drop: None,
            tab,
            whole: false,
            fill: Id::new(),
            since: Instant::now(),
        });
        // Picked up by key, it follows the pointer at once, there is no first motion to wait for.
        if end == TileMoveEnd::Click {
            let at = pointer.current_location();
            self.update_tile_drop(at);
        }
        true
    }

    /// The carried window is at `at` now: show its picture and work out where it would go.
    pub fn update_tile_drop(&mut self, at: Point<f64, Logical>) {
        let Some(window) = self.tile_carry.as_ref().map(|c| c.window.clone()) else {
            return;
        };
        let drop = self.tile_drop_at(&window, at);
        if let Some(carry) = self.tile_carry.as_mut() {
            carry.shown = true;
            carry.drop = drop;
        }
    }

    /// Where `finish_tile_move` would put `window` with the pointer at `at`, the same decisions
    /// in the same order. `None` where it changes nothing: over a gap, or over its own tile.
    fn tile_drop_at(&self, window: &Window, at: Point<f64, Logical>) -> Option<TileDrop> {
        if self.tile_carry.as_ref().is_some_and(|carry| carry.whole) {
            return self.whole_drop_at(window, at);
        }
        let point = (at.x, at.y);
        // Leaving the container: the window ends up maximized on the monitor under the pointer.
        let leaves = || {
            let rects = self.output_rects();
            let i = layout::nearest(point, &rects)?;
            Some(TileDrop {
                rect: self.snapped_area(rects[i]),
                leaves: true,
            })
        };
        // A tab taken out of its strip leaves alone, whatever edge it is let go at, and lets
        // the container be when it is let go over it.
        let tab = self.tile_carry.as_ref().is_some_and(|carry| carry.tab);
        match self.edge_drop_mode(at) {
            // The container turns into tabs, nothing moves, when it already is tabs it is
            // dissolved, and the window ends up maximized.
            Some(WindowMode::Snapped(Side::Bottom)) if !tab => {
                let tabbed = self
                    .desk
                    .container_of(|w| w == window)
                    .is_some_and(|id| self.container_is_tabbed(id));
                return if tabbed { leaves() } else { None };
            }
            Some(_) => return leaves(),
            None => {}
        }
        let Some(id) = self.desk.container_at(point) else {
            return leaves();
        };
        // Over the strip of a tabbed container it would become a tab of its own there.
        if !tab {
            if let Some((_, mark)) = strip_slot(&self.desk, id, point) {
                return Some(TileDrop {
                    rect: mark,
                    leaves: false,
                });
            }
        }
        if tab && self.desk.container_of(|w| w == window) == Some(id) {
            // A tab let go over the strip of its own container goes to that place of the strip.
            if let Some(reorder) = self.tab_reorder_at(window, id, point) {
                return reorder.map(|(_, mark)| TileDrop {
                    rect: mark,
                    leaves: false,
                });
            }
            // A tab let go over the shown tab of its own container is tiled with it.
            let (_, rect, drop) = self.tab_tile_at(window, id, point)?;
            return Some(TileDrop {
                rect: match drop {
                    LeafDrop::Swap => rect,
                    LeafDrop::Beside(side) => half_of(rect, side),
                },
                leaves: false,
            });
        }
        let (target, rect) = self.desk.drop_target(id, point, self.config.snap_gap())?;
        if self
            .desk
            .find_by(|w| w == window)
            .is_some_and(|entry| entry.id == target)
        {
            return None;
        }
        let rect = match leaf_drop(rect, point) {
            LeafDrop::Swap => rect,
            LeafDrop::Beside(side) => half_of(rect, side),
        };
        Some(TileDrop {
            rect,
            leaves: false,
        })
    }

    /// Where `finish_whole_move` would put what `window` is carried with at `at`: the mark of
    /// the place in the strip of a tabbed container, the whole tab area over the rest of it, or
    /// the tile under the pointer of a tiling container (a container only, a group goes into
    /// strips). `None` where letting go changes nothing.
    fn whole_drop_at(&self, window: &Window, at: Point<f64, Logical>) -> Option<TileDrop> {
        let point = (at.x, at.y);
        let from = self.desk.container_of(|w| w == window)?;
        // A group let go over the shown tab of its own container is tiled with it.
        if self.tile_carry.as_ref().is_some_and(|carry| carry.tab)
            && self.desk.container_at(point) == Some(from)
        {
            // Over the strip of its own container it goes to that place of the strip.
            if let Some(reorder) = self.tab_reorder_at(window, from, point) {
                return reorder.map(|(_, mark)| TileDrop {
                    rect: mark,
                    leaves: false,
                });
            }
            let (_, rect, drop) = self.tab_tile_at(window, from, point)?;
            return Some(TileDrop {
                rect: match drop {
                    LeafDrop::Swap => rect,
                    LeafDrop::Beside(side) => half_of(rect, side),
                },
                leaves: false,
            });
        }
        let target = self
            .desk
            .container_at(point)
            .filter(|target| *target != from)?;
        let rect = if self.container_is_tabbed(target) {
            tab_slot(&self.desk, target, point)?.1
        } else if self.tile_carry.as_ref().is_some_and(|carry| carry.tab) {
            return None;
        } else {
            self.desk
                .drop_target(target, point, self.config.snap_gap())?
                .1
        };
        Some(TileDrop {
            rect,
            leaves: false,
        })
    }

    /// `container-grab`: pick up the whole container of the focused window, to be put down by
    /// the next click. Over a tabbed container it becomes a tab there (see
    /// [`crate::desk::Desk::absorb_container_as_tab`]), over a tiling one its windows join it.
    /// Does nothing for a window that is in no container, and for a tabbed container: only
    /// tiling goes into tabs.
    pub fn start_container_grab(&mut self) {
        let Some(window) = self.focused_window() else {
            return;
        };
        let Some(id) = self.desk.container_of(|w| *w == window) else {
            return;
        };
        if self.container_is_tabbed(id) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = pointer.current_location();
        let start_data = GrabStartData {
            focus: None,
            button: BTN_LEFT,
            location,
        };
        let started = self.start_tile_move(
            &window,
            start_data,
            SERIAL_COUNTER.next_serial(),
            TileMoveEnd::Click,
            false,
        );
        if !started {
            return;
        }
        if let Some(carry) = self.tile_carry.as_mut() {
            carry.whole = true;
        }
        self.update_tile_drop(location);
    }

    /// A whole container, or with `tab` a whole group, was put down with the pointer at `at`
    /// (see [`TileMoveGrab`]). Over another container the container goes in, see
    /// [`JffState::drop_container_into`]. A group goes over the strip of a tabbed container and
    /// becomes a tab there, in the place the pointer marks. Anywhere else nothing changes.
    pub fn finish_whole_move(&mut self, window: &Window, at: Point<f64, Logical>, tab: bool) {
        let Some(from) = self.desk.container_of(|w| w == window) else {
            return;
        };
        let point = (at.x, at.y);
        let over = self.desk.container_at(point);
        if tab && over == Some(from) {
            if self.reorder_tab_at_drop(window, from, at) {
                return;
            }
            self.tile_tab_at_drop(window, from, at);
            return;
        }
        // A group let go over no container at all (another monitor with nothing on its
        // workspace, say) leaves its tabs and is a tiling container of its own on the monitor
        // under the pointer.
        if tab && over.is_none() {
            self.group_to_monitor(window, at);
            return;
        }
        let Some(target) = over.filter(|target| *target != from) else {
            return;
        };
        if !tab {
            self.drop_container_into(from, at);
            return;
        }
        if !self.container_is_tabbed(target) {
            return;
        }
        let Some((index, _)) = tab_slot(&self.desk, target, point) else {
            return;
        };
        if let Err(err) = self.desk.move_group_as_tab(|w| w == window, target, index) {
            tracing::warn!("could not move the group to the container: {err:?}");
            return;
        }
        self.retile_container(target);
        if self.desk.container(from).is_some() {
            self.retile_container(from);
        }
        self.focus_window(window);
    }

    /// The group tab of `window` was put down at `at`, over no container: it leaves the tabbed
    /// container it was in and becomes a container of its own, its windows tiled the same
    /// way, filling the usable area of the monitor under `at` (on the workspace that monitor
    /// shows). The tabbed container is laid out again, if it still has windows. Does nothing
    /// when the tab is not a group or there is no monitor.
    fn group_to_monitor(&mut self, window: &Window, at: Point<f64, Logical>) {
        let Some(from) = self.desk.container_of(|w| w == window) else {
            return;
        };
        let rects = self.output_rects();
        let Some(monitor) = layout::nearest((at.x, at.y), &rects).map(|i| rects[i]) else {
            return;
        };
        let id = match self.desk.detach_group_as_container(|w| w == window) {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!("could not take the group out of its container: {err:?}");
                return;
            }
        };
        self.drop_container(id, monitor);
        if self.desk.container(from).is_some() {
            self.retile_container(from);
        }
        self.autosave_container_layout(id);
        self.focus_window(window);
        tracing::info!(
            "group of container {} became container {}",
            from.get(),
            id.get()
        );
    }

    /// `container-drag`: pick up the focused window if it is in a container, to be put down by
    /// the next click.
    pub fn start_focused_tile_move(&mut self) {
        let Some(window) = self.focused_window() else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let start_data = GrabStartData {
            focus: None,
            button: BTN_LEFT,
            location: pointer.current_location(),
        };
        self.start_tile_move(
            &window,
            start_data,
            SERIAL_COUNTER.next_serial(),
            TileMoveEnd::Click,
            false,
        );
    }

    /// A window of a container was put down with the pointer at `at` (see [`TileMoveGrab`]).
    ///
    /// At the edge of a monitor it leaves its container and snaps or maximizes, the same as a
    /// floating window let go there. Over a window of a container, its own or another, it goes
    /// there: the middle of that window swaps the two, an edge puts it beside on that side (see
    /// [`leaf_drop`]), and both containers are laid out again. Anywhere else (off every
    /// container, on another workspace's) it leaves its container and is maximized. Over the gap
    /// between two windows nothing happens.
    pub fn finish_tile_move(&mut self, window: &Window, at: Point<f64, Logical>, tab: bool) {
        let Some(from) = self.desk.container_of(|w| w == window) else {
            return;
        };
        if let Some(mode) = self.edge_drop_mode(at) {
            // Dragged to the bottom edge: the container becomes tabs, the window stays in it.
            // Already tabs, it is over, like a tiled container snapped to a side: every
            // window goes back to the stack, maximized.
            if !tab && mode == WindowMode::Snapped(Side::Bottom) {
                if self.container_is_tabbed(from) {
                    self.dissolve_container(from, window);
                } else {
                    self.set_container_tabs(from, true);
                }
                return;
            }
            // Dragged to another snapping edge, a tabbed container is tiled again.
            if !tab
                && matches!(mode, WindowMode::Snapped(_))
                && self
                    .desk
                    .container(from)
                    .is_some_and(|container| container.tabs().is_some())
            {
                self.set_container_tabs(from, false);
                return;
            }
            // Dragged to the edge that snaps: the container is over, every window of it goes
            // back to the stack, maximized.
            if !tab && matches!(mode, WindowMode::Snapped(_)) {
                self.dissolve_container(from, window);
                return;
            }
            if let Some(floating) = self.eject_from_container(window, at) {
                if let Some(toplevel) = window.toplevel() {
                    self.set_mode(toplevel, mode);
                }
                // It goes back to the size it was given on leaving, not the size of its tile.
                self.desk.set_restore_where(|w| w == window, floating);
            }
            return;
        }
        let point = (at.x, at.y);
        let gap = self.config.snap_gap();
        let Some(id) = self.desk.container_at(point) else {
            // Carried out of every container: it leaves its own and is maximized, on the
            // monitor it was put down on.
            if let Some(floating) = self.eject_from_container(window, at) {
                if let Some(toplevel) = window.toplevel() {
                    self.set_mode(toplevel, WindowMode::Maximized);
                }
                // It goes back to the size it was given on leaving, not the size of its tile.
                self.desk.set_restore_where(|w| w == window, floating);
            }
            return;
        };
        // Let go over the strip of a tabbed container (its own, or another), the window becomes
        // a tab of its own there, in the place the pointer marks: out of a group, too.
        if !tab {
            if let Some((index, _)) = strip_slot(&self.desk, id, point) {
                if let Err(err) = self.desk.move_member_as_tab(|w| w == window, id, index) {
                    tracing::warn!("could not make the window a tab: {err:?}");
                    return;
                }
                self.retile_container(id);
                self.autosave_container_layout(id);
                if from != id && self.desk.container(from).is_some() {
                    self.retile_container(from);
                }
                self.focus_window(window);
                return;
            }
        }
        // Let go over the shown tab of its own tabbed container, the tab is tiled with it. Over
        // the strip, or over its own window, it stays where it is.
        if tab && id == from {
            if self.reorder_tab_at_drop(window, id, at) {
                return;
            }
            self.tile_tab_at_drop(window, id, at);
            return;
        }
        let Some((target, rect)) = self.desk.drop_target(id, point, gap) else {
            return;
        };
        let drop = leaf_drop(rect, point);
        if let Err(err) = self
            .desk
            .move_member(|w| w == window, id, target, drop, gap)
        {
            tracing::warn!("could not move the window in its container: {err:?}");
            return;
        }
        self.retile_container(id);
        self.autosave_container_layout(id);
        if from != id {
            self.retile_container(from);
        }
        self.focus_window(window);
    }

    /// Where the tab of `window` would be tiled if it were let go at `point` over the shown tab
    /// of its own container `id`: the window it is tiled with, the room of that window and how
    /// it is put beside it (see [`leaf_drop`]). `None` where it stays as it is.
    fn tab_tile_at(
        &self,
        window: &Window,
        id: ContainerId,
        point: (f64, f64),
    ) -> Option<(crate::desk::WindowId, Rect, LeafDrop)> {
        let (target, rect) =
            self.desk
                .tile_target(|w| w == window, id, point, self.config.snap_gap())?;
        Some((target, rect, leaf_drop(rect, point)))
    }

    /// Where the tab of `window`, carried over the strip of its own tabbed container `id`, would
    /// go if it was let go at `point`: the place in the strip and the bar that marks it.
    /// Outer `None` when `point` is not over the strip (the tab is not being reordered), inner
    /// `None` when that place is where the tab already is (nothing would change).
    #[allow(clippy::type_complexity)]
    fn tab_reorder_at(
        &self,
        window: &Window,
        id: ContainerId,
        point: (f64, f64),
    ) -> Option<Option<(usize, Rect)>> {
        let (index, mark) = strip_slot(&self.desk, id, point)?;
        let own = self.desk.find_by(|w| w == window).and_then(|entry| {
            self.desk
                .container(id)?
                .tab_views()
                .iter()
                .position(|tab| tab.window == entry.id)
        });
        // The place right before the tab and the one right after it are both where it is.
        if own.is_some_and(|own| index == own || index == own + 1) {
            return Some(None);
        }
        Some(Some((index, mark)))
    }

    /// The tab of `window` was let go at `at` over its own container `id`: when that is over its
    /// strip, the tab (a window, or a whole group) moves to the place the pointer marks and the
    /// container is laid out again. Returns true when `at` was over the strip, whether the tab
    /// moved or was already there, so the caller does not tile it with the shown tab.
    fn reorder_tab_at_drop(
        &mut self,
        window: &Window,
        id: ContainerId,
        at: Point<f64, Logical>,
    ) -> bool {
        let Some(slot) = self.tab_reorder_at(window, id, (at.x, at.y)) else {
            return false;
        };
        if let Some((index, _)) = slot {
            match self.desk.move_tab(|w| w == window, index) {
                Ok(()) => {
                    self.retile_container(id);
                    self.autosave_container_layout(id);
                }
                Err(err) => tracing::warn!("could not move the tab in its strip: {err:?}"),
            }
        }
        self.focus_window(window);
        true
    }

    /// The tab of `window` was let go at `at` over its own container `id`: it is tiled with the
    /// shown tab under the pointer, where there is one. A group takes all its windows along.
    fn tile_tab_at_drop(&mut self, window: &Window, id: ContainerId, at: Point<f64, Logical>) {
        if let Some((target, _, drop)) = self.tab_tile_at(window, id, (at.x, at.y)) {
            match self.desk.tile_tab_into(|w| w == window, target, drop) {
                Ok(()) => {
                    self.retile_container(id);
                    self.autosave_container_layout(id);
                }
                Err(err) => tracing::warn!("could not tile the tab with the shown one: {err:?}"),
            }
        }
        self.focus_window(window);
    }

    /// Whether container `id` shows its windows as tabs.
    fn container_is_tabbed(&self, id: ContainerId) -> bool {
        self.desk
            .container(id)
            .is_some_and(|container| container.tabs().is_some())
    }

    /// Take container `id` apart: every member leaves it and is maximized, stacked on top of
    /// the others, and the container is gone. `keep` (the window the user carried) goes on top
    /// and has the keyboard. A fullscreen member stays fullscreen.
    fn dissolve_container(&mut self, id: ContainerId, keep: &Window) {
        // The windows come back as a container later: remember how this one is arranged.
        self.remember_container_layout(id);
        self.desk.forget_parked(id);
        let members: Vec<Window> = self
            .desk
            .members(id)
            .iter()
            .map(|entry| entry.window.clone())
            .collect();
        let others = members.iter().filter(|w| *w != keep);
        let carried = members.iter().filter(|w| *w == keep);
        for window in others.chain(carried) {
            if !self.desk.leave_container(|w| w == window) {
                continue;
            }
            if self.desk.mode_of(|w| w == window) == WindowMode::Fullscreen {
                continue;
            }
            if let Some(toplevel) = window.toplevel() {
                self.set_mode(toplevel, WindowMode::Maximized);
            }
        }
        self.focus_window(keep);
        tracing::info!("container {} dissolved", id.get());
    }

    /// `move-to-container`: `window` joins container `target`, wherever that is, and leaves
    /// the one it is in.
    pub(crate) fn move_to_container(
        &mut self,
        window: &Window,
        target: ContainerId,
    ) -> Result<(), String> {
        self.may_change_container(window)?;
        if self.desk.container(target).is_none() {
            return Err(format!("there is no container {}", target.get()));
        }
        if self.desk.container_of(|w| w == window) == Some(target) {
            return Ok(());
        }
        self.leave_for_another(window);
        let gap = self.config.snap_gap();
        self.desk
            .join_container(target, None, |w| w == window, gap)
            .map_err(|err| format!("the window cannot join the container: {err:?}"))?;
        self.settle_in_container(target, window);
        tracing::info!("window moved to container {}", target.get());
        Ok(())
    }

    /// `container-with`: `window` joins the container of `other`, or starts one with it when
    /// `other` is in none.
    pub(crate) fn container_with(&mut self, window: &Window, other: &Window) -> Result<(), String> {
        if window == other {
            return Err("a container needs two different windows".to_string());
        }
        if let Some(id) = self.desk.container_of(|w| w == other) {
            return self.move_to_container(window, id);
        }
        self.may_change_container(window)?;
        self.may_change_container(other)?;
        let (pos, size) = self
            .desk
            .find_by(|w| w == other)
            .map(|e| (e.pos, e.window.geometry().size))
            .ok_or("the other window is gone")?;
        let area = self.snapped_area(self.rect_for_window(pos, (size.w, size.h)));
        self.leave_for_another(window);
        let id = self
            .desk
            .create_container_beside(|w| w == other, |w| w == window, Side::Left, None)
            .map_err(|err| format!("the windows cannot start a container: {err:?}"))?;
        self.desk.float_in_place_where(|w| w == window);
        self.desk.float_in_place_where(|w| w == other);
        self.tile_and_configure(id, area);
        self.settle_in_container(id, window);
        tracing::info!("container {} started with two windows", id.get());
        Ok(())
    }

    /// `leave-container`: take `window` out of its container.
    pub(crate) fn leave_container(&mut self, window: &Window) -> Result<(), String> {
        self.may_change_container(window)?;
        if self.desk.container_of(|w| w == window).is_none() {
            return Err("the window is in no container".to_string());
        }
        let pos = self
            .desk
            .pos_of(|w| w == window)
            .ok_or("the window is gone")?;
        let size = window.geometry().size;
        let center = (
            f64::from(pos.0) + f64::from(size.w) / 2.0,
            f64::from(pos.1) + f64::from(size.h) / 2.0,
        );
        self.eject_from_container(window, center.into());
        Ok(())
    }

    /// Why `window` cannot join or leave a container now, if there is a reason.
    fn may_change_container(&self, window: &Window) -> Result<(), String> {
        if !self.config.tiling_containers() {
            return Err("tiling-containers is off".to_string());
        }
        if self.overview_active() || self.session_locked() {
            return Err("not while the overview is open or the session is locked".to_string());
        }
        let entry = self
            .desk
            .find_by(|w| w == window)
            .ok_or("the window is gone")?;
        if entry.mode == WindowMode::Fullscreen {
            return Err("the window is fullscreen".to_string());
        }
        if self.desk.is_hidden(|w| w == window) {
            return Err("the window is minimized or in the scratchpad".to_string());
        }
        Ok(())
    }

    /// Takes `window` out of the container it is in, if any, without a place of its own yet.
    fn leave_for_another(&mut self, window: &Window) {
        let Some(from) = self.desk.container_of(|w| w == window) else {
            return;
        };
        self.remember_container_layout(from);
        if self.desk.leave_container(|w| w == window) {
            self.retile_container(from);
        }
    }

    /// `window` has just joined container `id`. It gets the keyboard, unless the container is
    /// on a workspace that is not shown: then what is on top here does.
    fn settle_in_container(&mut self, id: ContainerId, window: &Window) {
        self.retile_container(id);
        self.autosave_container_layout(id);
        let shown = self
            .desk
            .container(id)
            .is_some_and(|c| self.desk.current_on(c.output()) == c.workspace());
        if shown {
            self.focus_window(window);
        } else if self.focused_window.as_ref() == Some(window) {
            self.refocus_topmost();
        }
        self.refresh_pointer_focus();
    }

    /// `container-eject`: take the focused window out of its container.
    pub fn eject_focused(&mut self) {
        if let Some(window) = self.focused_window() {
            self.eject(&window);
        }
    }

    /// Take `window` out of its container, to float in the middle. Not a fullscreen one.
    pub(crate) fn eject(&mut self, window: &Window) {
        let Some(pos) = self.desk.pos_of(|w| w == window) else {
            return;
        };
        if self.desk.mode_of(|w| w == window) == WindowMode::Fullscreen {
            return;
        }
        let size = window.geometry().size;
        let center = (
            f64::from(pos.0) + f64::from(size.w) / 2.0,
            f64::from(pos.1) + f64::from(size.h) / 2.0,
        );
        self.eject_from_container(window, center.into());
    }

    /// Take `window` out of its container: the tree closes up around it and the others take its
    /// room, and it floats at half the size of its monitor, put so that `at` is at the same
    /// relative spot in it as in the monitor. It keeps the keyboard. Returns where it was put
    /// and its size, or `None`, having changed nothing, for a window that is in no container.
    pub(crate) fn eject_from_container(
        &mut self,
        window: &Window,
        at: Point<f64, Logical>,
    ) -> Option<((i32, i32), (i32, i32))> {
        let from = self.desk.container_of(|w| w == window)?;
        let pos = self.desk.pos_of(|w| w == window)?;
        let size = window.geometry().size;
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let (new_pos, new_size) = shrunk_geometry(monitor, at);
        // With the window in it, so the same windows tiled together again get this back.
        self.remember_container_layout(from);
        if !self.desk.leave_container(|w| w == window) {
            return None;
        }
        self.desk.set_pos_where(|w| w == window, new_pos);
        if let Some(toplevel) = window.toplevel() {
            configure_mode(toplevel, WindowMode::Floating, false, Some(new_size));
        }
        self.retile_container(from);
        self.focus_window(window);
        tracing::info!("window left container {}", from.get());
        Some((new_pos, new_size))
    }

    /// Float `window`, which is in no container any more, at half the size of its monitor.
    pub(crate) fn float_half_size(&mut self, window: &Window, pos: (i32, i32)) {
        let size = window.geometry().size;
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let (pos, size) = shrunk_geometry(monitor, layout::center(pos, (size.w, size.h)).into());
        self.desk.set_pos_where(|w| w == window, pos);
        if let Some(toplevel) = window.toplevel() {
            configure_mode(toplevel, WindowMode::Floating, false, Some(size));
        }
    }

    /// The rectangle a container started by a snap fills: the usable area of `monitor`, the same
    /// as any other container.
    fn snapped_area(&self, monitor: Rect) -> Rect {
        self.container_area(monitor)
    }

    /// The rectangle a container fills on the monitor at `monitor`: what panels leave free,
    /// kept `gaps` (or the border width) away from the edges. `maximize-fill` does not touch
    /// it: the windows of a container are tiles with borders, not maximized windows.
    fn container_area(&self, monitor: Rect) -> Rect {
        geom::inset_rect(self.panel_free_rect(monitor), self.config.maximize_inset())
    }

    /// `window` is snapped to `side` (a drag to the edge of the monitor, `snap-*` binds): with
    /// `tiling-containers` on it starts a container of its own that fills the monitor's usable
    /// area, tiled together with every other window of the workspace on that monitor, and
    /// windows dropped on it or opened from it join it from then on. Returns
    /// true when it did. Returns false, having changed nothing, when it does not, and the
    /// caller snaps the window as usual: `tiling-containers` is off, the window is in a
    /// container already or fullscreen, or a `window-rule` keeps it `floating`.
    pub(crate) fn snap_as_container(&mut self, window: &Window, side: Side) -> bool {
        if !self.config.tiling_containers() || self.floats_by_rule(window) {
            return false;
        }
        let Some((pos, size)) = self
            .desk
            .find_by(|w| w == window)
            .filter(|e| e.container.is_none() && e.mode != WindowMode::Fullscreen)
            .map(|e| (e.pos, e.window.geometry().size))
        else {
            return false;
        };
        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let area = self.snapped_area(monitor);
        let name = self
            .with_facts(window, |facts| {
                self.config.container_name_for(facts).map(str::to_owned)
            })
            .flatten();
        // Every other window of the workspace on the same monitor is tiled with it, topmost
        // first: the ones that are in no container, not fullscreen, and that no `window-rule`
        // keeps floating.
        let rects = self.output_rects();
        let monitor_index = layout::nearest(layout::center(pos, (size.w, size.h)), &rects);
        let others: Vec<Window> = self
            .desk
            .top_down()
            .filter(|e| {
                e.window != *window && e.container.is_none() && e.mode != WindowMode::Fullscreen
            })
            .filter(|e| {
                let size = e.window.geometry().size;
                layout::nearest(layout::center(e.pos, (size.w, size.h)), &rects) == monitor_index
            })
            .filter(|e| !self.floats_by_rule(&e.window))
            .map(|e| e.window.clone())
            .collect();
        // The first one goes on the side opposite to the snap, the rest split the window that
        // joined last, along its longer side.
        let created = match others.first() {
            Some(first) => {
                self.desk
                    .create_container_beside(|w| w == window, |w| w == first, side, name)
            }
            None => self.desk.create_container(|w| w == window, name),
        };
        let id = match created {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!("could not start a container: {err:?}");
                return false;
            }
        };
        let gap = self.config.snap_gap();
        for other in others.iter().skip(1) {
            if let Err(err) = self.desk.join_container(id, None, |w| w == other, gap) {
                tracing::warn!("could not add a window to the container: {err:?}");
            }
        }
        // Snapped to the bottom, the windows are tabs of one container.
        if side == Side::Bottom {
            self.desk
                .set_container_tabs(id, Some(self.config.tabs().layout));
        }
        // A member does not float, snap or maximize: its place comes from the tree.
        self.desk.float_in_place_where(|w| w == window);
        for other in &others {
            self.desk.float_in_place_where(|w| w == other);
        }
        // The snapped window keeps the focus inside the container, as it has the keyboard.
        self.desk.set_container_focus(|w| w == window);
        let members: Vec<Window> = std::iter::once(window.clone())
            .chain(others.iter().cloned())
            .collect();
        // A rule's layout first, else the way these windows were arranged before.
        if !self.auto_apply_layout_any(id, &members) {
            self.restore_container_layout(id);
        }
        self.tile_and_configure(id, area);
        tracing::info!(
            "container {} started by a window snapped {side:?}",
            id.get()
        );
        true
    }

    /// Lay container `id` out on the monitor at `monitor`.
    pub(crate) fn tile_on_monitor(&mut self, id: ContainerId, monitor: Rect) {
        let area = self.container_area(monitor);
        self.tile_and_configure(id, area);
    }

    /// Lay container `id` out in `area` and tell every member its rectangle.
    fn tile_and_configure(&mut self, id: ContainerId, area: Rect) {
        self.drop_tile_step(id);
        self.refresh_tabs(id);
        let tiles = self.desk.tile_container(id, area, self.config.snap_gap());
        self.configure_members(id, &tiles);
    }

    /// Tell every member of container `id` the rectangle it gets where the container is, and
    /// return them. The windows stay where they are until [`Desk::place_members`].
    pub(crate) fn configure_tiles(&mut self, id: ContainerId) -> Vec<(WindowId, Rect)> {
        crate::zone!("configure_tiles");
        self.refresh_tabs(id);
        let area = self
            .desk
            .container(id)
            .and_then(|container| container.area());
        let Some(area) = area else {
            return Vec::new();
        };
        let tiles = self.desk.container_rects(id, area, self.config.snap_gap());
        self.configure_members(id, &tiles);
        tiles
    }

    /// A tabbed container takes the strip's shape from the config again, so a reload moves it.
    fn refresh_tabs(&mut self, id: ContainerId) {
        if self
            .desk
            .container(id)
            .is_some_and(|container| container.tabs().is_some())
        {
            self.desk
                .set_container_tabs(id, Some(self.config.tabs().layout));
        }
    }

    fn configure_members(&mut self, id: ContainerId, tiles: &[(WindowId, Rect)]) {
        // Tabs are not maximized windows, they only share the room the strip leaves.
        let zoomed = self
            .desk
            .container(id)
            .filter(|container| container.tabs().is_none())
            .and_then(|container| container.zoomed());
        for &(member, rect) in tiles {
            // A fullscreen member stays as it is until it leaves fullscreen.
            if self
                .desk
                .find_by_id(member)
                .is_some_and(|entry| entry.mode == WindowMode::Fullscreen)
            {
                continue;
            }
            let toplevel = self
                .desk
                .find_by_id(member)
                .and_then(|entry| entry.window.toplevel().cloned());
            if let Some(toplevel) = toplevel {
                configure_member(&toplevel, (rect.2, rect.3), zoomed == Some(member));
            }
        }
    }

    /// Lay container `id` out again where it is, after its tree or its maximized member
    /// changed, and configure every member. Does nothing for a container that was never laid
    /// out or is gone.
    pub fn retile_container(&mut self, id: ContainerId) {
        let Some(area) = self
            .desk
            .container(id)
            .and_then(|container| container.area())
        else {
            return;
        };
        self.tile_and_configure(id, area);
    }

    /// A member of container `id` was closed and has left the desk: the others take its room,
    /// and when it had the keyboard, the container's focused window gets it. The container is
    /// gone with its last window, and then there is nothing to do.
    pub fn container_after_close(&mut self, id: ContainerId, closed: &Window) {
        let Some(focused) = self.desk.container(id).map(|container| container.focused()) else {
            return;
        };
        self.retile_container(id);
        if self.focused_window.as_ref() != Some(closed) {
            return;
        }
        let next = self
            .desk
            .find_by_id(focused)
            .map(|entry| entry.window.clone());
        if let Some(window) = next {
            self.focus_window(&window);
        }
    }

    /// `window` is out of its container (fullscreen, or it was minimized) and gets the mode
    /// `target`: put it back where it was and return true. Returns false when it has no container
    /// to go back to, the caller goes on as for any window then.
    pub(crate) fn leave_fullscreen_to_container(
        &mut self,
        window: &Window,
        target: WindowMode,
    ) -> bool {
        if !self.desk.is_parked(|w| w == window) {
            return false;
        }
        match target {
            WindowMode::Fullscreen => return false,
            // A member is never maximized, and asking for it does not end fullscreen. Still
            // answered with a configure, as the protocol requires.
            WindowMode::Maximized => {
                if let Some(toplevel) = window
                    .toplevel()
                    .filter(|toplevel| toplevel.is_initial_configure_sent())
                {
                    toplevel.send_configure();
                }
                return true;
            }
            WindowMode::Floating | WindowMode::Snapped(_) => {}
        }
        let monitor = self.rect_for_window(
            self.desk.pos_of(|w| w == window).unwrap_or_default(),
            window.geometry().size.into(),
        );
        let focused = self.focused_window.as_ref() == Some(window);
        let Some(id) = self.desk.unpark_where(|w| w == window, focused) else {
            return false;
        };
        self.tile_and_configure(id, self.container_area(monitor));
        tracing::info!("window back in container {}", id.get());
        true
    }

    /// Carry out a maximize or a put back (`target`) for `window` when it is a member of a
    /// container, and return true: the member fills the container's area or goes back to its
    /// place in the tree, and everyone is configured. A member never floats or snaps, so those
    /// answer with the tree's rectangle. Returns false for a window in no container and for
    /// fullscreen, which the caller does as for any window.
    pub fn set_member_mode(&mut self, window: &Window, target: WindowMode) -> bool {
        let Some(id) = self.desk.container_of(|w| w == window) else {
            return false;
        };
        let zoom = match target {
            WindowMode::Fullscreen => return false,
            // A member is never maximized, whoever asks (`maximize-new-windows`, the client, the
            // keybind): it keeps its tile. Still answered with a configure, as the protocol
            // requires.
            WindowMode::Maximized => {
                self.retile_container(id);
                return true;
            }
            WindowMode::Floating => {
                // Also what leaving fullscreen comes to.
                self.desk.float_in_place_where(|w| w == window);
                false
            }
            // Snapping a member to the bottom turns the container's tabs on, snapping it
            // there again, with the tabs on, takes the container apart and the windows go
            // back to the stack, as they do for a tiled container.
            WindowMode::Snapped(Side::Bottom) => {
                if self.container_is_tabbed(id) {
                    self.dissolve_container(id, window);
                } else {
                    self.set_container_tabs(id, true);
                }
                return true;
            }
            // Snapping a member anywhere else puts a tabbed container back to its tiles.
            WindowMode::Snapped(_) => {
                if self
                    .desk
                    .container(id)
                    .is_some_and(|container| container.tabs().is_some())
                {
                    self.set_container_tabs(id, false);
                } else {
                    self.retile_container(id);
                }
                return true;
            }
        };
        if self.desk.zoom_in_container(|w| w == window, zoom).is_err() {
            return false;
        }
        self.retile_container(id);
        true
    }

    /// Give the keyboard to the window after (`backwards` false) or before the focused one in
    /// its container, in tree order, wrapping. When the focused one is maximized, the next one
    /// is maximized instead, so what is shown is what has the keyboard. Does nothing when the
    /// focused window is in no container.
    pub fn focus_container_step(&mut self, backwards: bool) {
        let Some(window) = self.focused_window() else {
            return;
        };
        let Some(id) = self.desk.container_of(|w| *w == window) else {
            return;
        };
        let Some(next) = self
            .desk
            .step_in_container(|w| *w == window, !backwards)
            .map(|entry| entry.window.clone())
        else {
            return;
        };
        if next == window {
            return;
        }
        if self.desk.is_maximized(|w| *w == window)
            && self.desk.zoom_in_container(|w| *w == next, true).is_ok()
        {
            self.retile_container(id);
        }
        self.focus_window(&next);
    }

    /// Focus the first container named `name` on the current workspace (see
    /// [`JffState::select_container`]). When there is none, shows an error toast and returns
    /// false.
    pub fn focus_container_named(&mut self, name: &str) -> bool {
        let workspace = self.current_workspace();
        let found = self
            .desk
            .container_named(workspace, name)
            .is_some_and(|id| self.select_container(id));
        if !found {
            self.show_error(
                "No such container",
                &format!("There is no container named \"{name}\" on this workspace."),
            );
        }
        found
    }
}

/// The look of a container's border: the `border` block of the config when it has one, else a
/// thin one in the default colours. A container is a visible object, so it always has one.
pub fn container_border_style(config: &Config) -> Border {
    let border = config.border();
    if border.on() {
        border
    } else {
        Border {
            width: DEFAULT_BORDER_WIDTH,
            ..Border::default()
        }
    }
}

/// The picture of the carried window (`carry`), for the frame of the monitor at `origin`
/// (`rect`), with the pointer at `at`. It is the live window drawn small and hung from the
/// pointer, in front of everything but the cursor, so the user sees what they are moving.
/// Empty when nothing is carried, the window is gone, or the picture is off this monitor.
///
/// Free function: the renderers borrow the backend inside `JffState`, so callers pass the
/// fields they need.
pub fn tile_carry_elements(
    carry: Option<&TileCarry>,
    at: Point<f64, Logical>,
    radius: i32,
    renderer: &mut GlesRenderer,
    origin: Point<i32, Logical>,
    rect: Rect,
) -> Vec<JffElement> {
    let Some(carry) = carry.filter(|c| c.shown && c.window.alive()) else {
        return Vec::new();
    };
    let size = carry.window.geometry().size;
    if size.w <= 0 || size.h <= 0 {
        return Vec::new();
    }
    let scale = (f64::from(CARRY_MAX.0) / f64::from(size.w))
        .min(f64::from(CARRY_MAX.1) / f64::from(size.h))
        .min(1.0);
    let shown = (
        (f64::from(size.w) * scale).round() as i32,
        (f64::from(size.h) * scale).round() as i32,
    );
    let thumb = Thumb {
        pos: (
            (at.x - carry.anchor.0 * f64::from(shown.0)).round() as i32,
            (at.y - carry.anchor.1 * f64::from(shown.1)).round() as i32,
        ),
        size: shown,
        scale,
    };
    let mut out = Vec::new();
    if !layout::intersects(thumb.rect(), rect) {
        drop_elements(carry, radius, renderer, origin, rect, &mut out);
        return out;
    }
    thumb_elements(
        renderer,
        &carry.window,
        &thumb,
        origin,
        None,
        radius,
        &mut out,
        None,
    );
    // The border, behind the picture (later in the list): a dark hairline against the picture,
    // then the neon ring round it with its bloom, in step with the clock of this carry.
    let corner = (f64::from(radius) * scale).round() as i32;
    let picture = Rectangle::<i32, Logical>::new(
        (thumb.pos.0 - origin.x, thumb.pos.1 - origin.y).into(),
        (shown.0, shown.1).into(),
    );
    let hairline = ring_area(picture, CARRY_HAIRLINE);
    let phase = border_phase(carry.since, CARRY_PERIOD_MS);
    let motion = RingMotion {
        color2: CARRY_COLOR_2,
        phase,
        amount: 1.0,
        style: RingStyle::Neon,
        margin: CARRY_BLOOM,
        paper: false,
    };
    // Front to back: the hairline against the picture, then the neon ring round it.
    let hairline_ring = make_ring(
        renderer,
        hairline,
        CARRY_HAIRLINE,
        corner,
        CARRY_HAIRLINE_COLOR,
        RingMotion::default(),
    );
    let neon_ring = make_ring(
        renderer,
        ring_area(hairline, CARRY_RING + CARRY_BLOOM),
        CARRY_RING,
        corner + CARRY_HAIRLINE,
        CARRY_COLOR,
        motion,
    );
    out.extend(hairline_ring.into_iter().map(JffElement::Ring));
    out.extend(neon_ring.into_iter().map(JffElement::Ring));
    // The place it goes to, behind the picture.
    drop_elements(carry, radius, renderer, origin, rect, &mut out);
    out
}

/// The highlight of the place the carried window goes to: a ring just inside its edge and a
/// light fill, in a colour that says whether it takes a place in a container or leaves it.
fn drop_elements(
    carry: &TileCarry,
    radius: i32,
    renderer: &mut GlesRenderer,
    origin: Point<i32, Logical>,
    rect: Rect,
    out: &mut Vec<JffElement>,
) {
    let Some(drop) = carry.drop.filter(|d| layout::intersects(d.rect, rect)) else {
        return;
    };
    let color = if drop.leaves { DROP_OUT } else { DROP_IN };
    let (x, y, w, h) = drop.rect;
    let area = Rectangle::<i32, Logical>::new((x - origin.x, y - origin.y).into(), (w, h).into());
    if w > 2 * DROP_RING && h > 2 * DROP_RING {
        // The ring is made around a rectangle: the one inside the tile, so it stays in it.
        let inner = Rectangle::<i32, Logical>::new(
            (area.loc.x + DROP_RING, area.loc.y + DROP_RING).into(),
            (area.size.w - 2 * DROP_RING, area.size.h - 2 * DROP_RING).into(),
        );
        // A comet runs round the place, in the colour of what dropping there does.
        let motion = RingMotion {
            color2: if drop.leaves { DROP_OUT_2 } else { DROP_IN_2 },
            phase: border_phase(carry.since, DROP_PERIOD_MS),
            amount: 1.0,
            style: RingStyle::Neon,
            margin: 0,
            paper: false,
        };
        if let Some(ring) = make_ring(
            renderer,
            ring_area(inner, DROP_RING),
            DROP_RING,
            radius,
            color,
            motion,
        ) {
            out.push(JffElement::Ring(ring));
        }
    }
    // Solid colours are premultiplied.
    let [r, g, b, _] = color;
    let a = DROP_FILL_ALPHA;
    let geometry = Rectangle::<i32, Physical>::new((area.loc.x, area.loc.y).into(), (w, h).into());
    out.push(JffElement::Solid(SolidColorRenderElement::new(
        carry.fill.clone(),
        geometry,
        CommitCounter::default(),
        [r * a, g * a, b * a, a],
        Kind::Unspecified,
    )));
}

/// Where the animation of a carry's borders is in its turn of `period_ms`, `since` its start.
fn border_phase(since: Instant, period_ms: u64) -> f32 {
    border_phase_ms(since.elapsed(), period_ms)
}

/// Where the window of `entry` is drawn. A member's tile moves as soon as the container is laid
/// out again, but its buffer only changes size when the client commits, so a member still too
/// big for its tile would stick out of the container, onto the next monitor. It is kept inside
/// the container's area instead, and every other window is drawn at `entry.pos`. Takes the desk
/// rather than the state, so it can be called while the backend is borrowed.
pub fn drawn_pos(desk: &Desk<Window>, entry: &Entry<Window>) -> Pos {
    let area = entry
        .container
        .and_then(|id| desk.container(id))
        .and_then(|container| container.area());
    match area {
        Some(area) if entry.mode != WindowMode::Fullscreen => {
            let size = entry.window.geometry().size;
            layout::fit_into(entry.pos, (size.w, size.h), area)
        }
        _ => entry.pos,
    }
}
