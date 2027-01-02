//! The desk: an ordered stack of windows with positions.
//!
//! No Smithay/Wayland types in here, on purpose, the stacking policy can be tested
//! without a compositor. `W` is whatever handle the caller uses for a window.
//!
//! The desk also keeps the tiling containers (see [`container`]). A window is in at most one.
//! The members of a container are next to each other in the stack, in tree order from the
//! bottom up, so [`Desk::top_down`], [`Desk::all_top_down`] and [`Desk::iter_mut`] walk them
//! like any other window, the first leaf first when going bottom up and last when going top
//! down. A member does not own its position: [`Desk::tile_container`] derives it from the tree.

pub mod container;
pub mod layout_store;
mod parked;
pub mod session_store;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub use container::{
    Container, ContainerError, ContainerId, Group, LayoutApplied, TabView, WindowId,
};

pub use parked::{Parked, WholeContainer};

use crate::primitives::container_drop::{
    axis_for, in_rect, snapped_is_first, split_axis, LeafDrop,
};
use crate::primitives::layout_template::Template;
use crate::primitives::tab_strip::{self, Tabs};
use crate::primitives::tile_tree::{Axis, Edge, Rect, Removal, SplitError, TileTree};
use crate::primitives::view_scale::ViewScale;

pub type Pos = (i32, i32);

/// Where a workspace request leads: a specific workspace, or the neighbour of the current one
/// (wraps around).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goto {
    /// A workspace by index, 0-based. Too big a number means the last workspace.
    To(usize),
    Next,
    Prev,
}

/// The workspace `goto` leads to, out of `count` workspaces, when `current` is the one shown.
pub fn resolve(goto: Goto, current: usize, count: usize) -> usize {
    let count = count.max(1);
    match goto {
        Goto::To(n) => n.min(count - 1),
        Goto::Next => (current % count + 1) % count,
        Goto::Prev => (current % count + count - 1) % count,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Floating,
    Maximized,
    Fullscreen,
    Snapped(Side),
}

pub struct Entry<W> {
    pub window: W,
    pub pos: Pos,
    /// The workspace the window lives on (0-based). Windows on other workspaces aren't shown,
    /// drawn, or reachable with the pointer.
    pub workspace: usize,
    pub mode: WindowMode,
    pub before_fullscreen: WindowMode,
    /// Where the window floats back to. `Some` unless it's floating.
    pub restore: Option<(Pos, (i32, i32))>,
    /// Whether the window's first real size has already been checked against the output. Set
    /// once, see `mark_fitted_where`.
    pub fitted: bool,
    /// When the window first had something to show (the same moment `fitted` is set). The open
    /// animation runs from here, not from `add`: a client can take 100 ms to send its first
    /// frame, and the fade would be over by then.
    pub shown: Option<std::time::Instant>,
    /// The monitor the window lives on, by name (empty: none yet). Only matters with
    /// per-output workspaces, where a window is shown when this monitor shows its workspace.
    /// The caller keeps it up to date, see [`Desk::assign_outputs`].
    pub output: String,
    /// Names this window in a container's layout tree. Given by the desk when the window is
    /// added, never changes.
    pub id: WindowId,
    /// The container the window is a member of, if any. A member's `workspace` and `output` are
    /// those of its container, and its `pos` is derived from the container's tree
    /// ([`Desk::tile_container`]).
    pub container: Option<ContainerId>,
    /// Where a fullscreen or minimized window goes back to in a container, see [`Desk::park_where`].
    pub parked: Option<Box<Parked>>,
    /// Set while the window is out of sight on purpose (minimized, or put away in the
    /// scratchpad): the number says how recently, higher is later. It keeps its workspace and
    /// monitor, but is not shown, drawn or reachable, see [`Desk::is_visible`].
    pub hidden: Option<u64>,
    /// Whether the window belongs to the scratchpad: put away with [`Desk::hide_where`] and
    /// brought back by the scratchpad key, as opposed to a minimized one.
    pub scratch: bool,
    /// How opaque the window is drawn, 0 to 1 (a `window-rule` sets it).
    pub opacity: f32,
    /// The titlebar strip to blur (a `window-rule` sets it).
    pub csd: Option<crate::primitives::csd::CsdLook>,
    /// Always on top, see [`Desk::set_above_where`] (read it with [`Desk::is_above`], a container goes as a whole).
    pub above: bool,
    /// Shown on every workspace of its monitor (sticky), see [`Desk::set_sticky_where`]. Its `workspace` is always the one its monitor shows.
    pub sticky: bool,
    /// How the window is drawn when it is fullscreen: at a render size of its own, stretched
    /// to the monitor (a `window-rule` sets it). `None` draws it at the monitor's size.
    pub view: Option<ViewScale>,
    /// Frames per second the window's frame callbacks are held to (`fps-limit` of a
    /// `window-rule`, `window-fps` of `jff msg`). `None` leaves it at the monitor's rate. See
    /// [`FpsGate`].
    pub fps_limit: Option<u32>,
    /// Paces the callbacks to `fps_limit`.
    pub fps_gate: FpsGate,
}

/// Holds the frame callbacks of one window to a rate. A client that draws when its callback
/// arrives (vsync through Wayland, which is what most games do) then draws at that rate.
///
/// The callbacks go out while the desk is only borrowed, so the state is behind a lock and an
/// atomic. A window whose client ignores callbacks and draws as fast as it can is not slowed.
#[derive(Default)]
pub struct FpsGate {
    /// When the next callback is due, on the clock `send_frame_callbacks` reads.
    due: Mutex<Option<Duration>>,
    /// The last ask was turned away: the monitor has to keep cycling, or no cycle would ever
    /// come that lets the callback through.
    waiting: AtomicBool,
    /// When the last ask came, in milliseconds.
    asked: AtomicU64,
}

impl FpsGate {
    /// Jitter of the vblank times that still counts as being on time.
    const SLACK: Duration = Duration::from_millis(2);
    /// Longer than a cycle of the slowest monitor.
    const ASKED_WITHIN: Duration = Duration::from_millis(250);

    /// Whether the window may get a callback at `now` with the rate at `hz`. Callbacks are
    /// laid out on a grid of `1/hz`, so a rate that is not a divisor of the refresh rate
    /// still averages out (40 on a 60 Hz monitor alternates 2 and 1 cycles).
    pub fn admit(&self, now: Duration, hz: u32) -> bool {
        let interval = Duration::from_secs_f64(1.0 / f64::from(hz.max(1)));
        let mut due = self.due.lock().unwrap_or_else(|e| e.into_inner());
        let admit = match *due {
            Some(at) if now + Self::SLACK < at => false,
            Some(at) => {
                let next = at + interval;
                // A full interval late or more (the window was away): start the grid again.
                *due = Some(if next <= now { now + interval } else { next });
                true
            }
            None => {
                *due = Some(now + interval);
                true
            }
        };
        self.waiting.store(!admit, Ordering::Relaxed);
        self.asked.store(now.as_millis() as u64, Ordering::Relaxed);
        admit
    }

    /// Whether a callback is being held back right now.
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Relaxed)
    }

    /// Whether a callback is held back and still asked for. Nothing asks for a window behind a
    /// fullscreen one: it may not keep the monitor cycling until the game ends.
    pub fn wants_cycles(&self, now: Duration) -> bool {
        let asked = Duration::from_millis(self.asked.load(Ordering::Relaxed));
        self.waiting() && now.saturating_sub(asked) < Self::ASKED_WITHIN
    }

    /// Forget the grid: the next callback goes out at once.
    pub fn reset(&self) {
        *self.due.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.waiting.store(false, Ordering::Relaxed);
    }
}

impl Entry<smithay::desktop::Window> {
    /// The picture of a fullscreen window with a `view` on the monitor at `area`, `None` when
    /// it has none or sits on another monitor: [`Entry::view_display`], only for the monitor
    /// the window is on.
    pub fn view_display_on(&self, area: Rect) -> Option<Rect> {
        let (x, y) = self.pos;
        let on_it = x >= area.0 && y >= area.1 && x < area.0 + area.2 && y < area.1 + area.3;
        on_it.then(|| self.view_display(area)).flatten()
    }

    /// Where the window's picture is, the one place everything that asks "what does this
    /// window draw over" reads: the display rect of its `view`, or its position and size.
    pub fn display_rect(&self, area: Rect) -> Rect {
        self.view_display_on(area).unwrap_or_else(|| {
            let size = self.window.geometry().size;
            (self.pos.0, self.pos.1, size.w, size.h)
        })
    }

    /// What the window hides on the monitor at `area`: all of it when it has a `view` (the
    /// bars around its picture are opaque black), [`Entry::display_rect`] otherwise.
    pub fn cover_rect(&self, area: Rect) -> Rect {
        match self.view_display_on(area) {
            Some(_) => area,
            None => self.display_rect(area),
        }
    }
}

impl<W> Entry<W> {
    /// The size to configure the window to when it fills the monitor at `area` in its mode: the
    /// render size of its `view` when it is fullscreen and has one, otherwise `area` itself.
    pub fn configured_size(&self, area: Rect) -> (i32, i32) {
        match self.view {
            Some(view) if self.mode == WindowMode::Fullscreen => view.configure_size(area),
            _ => (area.2, area.3),
        }
    }

    /// Where the window is drawn when it fills the monitor at `area` and its `view` makes that
    /// differ from `area`: its picture, shaped by the aspect of the view. `None` when the
    /// window is not fullscreen or has no view, and it is drawn where `pos` and its size say.
    pub fn view_display(&self, area: Rect) -> Option<Rect> {
        match self.view {
            Some(view) if self.mode == WindowMode::Fullscreen => Some(view.display(area)),
            _ => None,
        }
    }
}

pub struct Desk<W> {
    /// Bottom of the stack first, topmost window last. One stack for every workspace: the
    /// order of the windows of a workspace is the order they have here.
    entries: Vec<Entry<W>>,
    /// The workspace that's shown. With per-output workspaces: the one a monitor shows until it
    /// gets its own.
    current: usize,
    /// Every monitor has its own shown workspace (`shown`) instead of all of them showing
    /// `current`.
    per_output: bool,
    /// The workspace each monitor shows, by name, with per-output workspaces (a short list: a
    /// lookup is a few string compares, no hashing). A monitor that's
    /// not in here shows `current`. Kept for monitors that are unplugged, they pick up where
    /// they were when plugged back in.
    shown: Vec<(String, usize)>,
    /// The way a window that joins a container on a monitor is split off, by monitor name (the
    /// `split` of the config). A monitor that's not in here splits along the longer side.
    splits: HashMap<String, Axis>,
    /// The tiling containers, oldest first. Every member of one is an entry of `entries`, and
    /// every entry with a `container` is a member of one of these.
    containers: Vec<Container>,
    /// The number the next window and the next container get.
    next_window: u64,
    next_container: u64,
    /// The number the next hidden window gets, see [`Entry::hidden`].
    next_hidden: u64,
}

impl<W> Default for Desk<W> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            current: 0,
            per_output: false,
            shown: Vec::new(),
            splits: HashMap::new(),
            containers: Vec::new(),
            next_window: 0,
            next_container: 0,
            next_hidden: 0,
        }
    }
}

impl<W> Desk<W> {
    /// Say how a window that joins a container is split off, by monitor name (the `split` of
    /// the config): a monitor in `splits` always gets that axis, any other one is cut along the
    /// longer side of the leaf. Replaces what was set before. A drop on an edge of a leaf
    /// still splits that way.
    pub fn set_output_splits(&mut self, splits: HashMap<String, Axis>) {
        self.splits = splits;
    }

    /// Add a window on top of the current workspace, cascading so new windows don't hide each
    /// other. Returns the position it was given.
    pub fn add(&mut self, window: W) -> Pos {
        self.add_on(window, "")
    }

    /// [`Desk::add`] on the monitor `output`: with per-output workspaces the window goes on the
    /// workspace that monitor shows, and cascades among the windows there.
    pub fn add_on(&mut self, window: W, output: &str) -> Pos {
        let workspace = self.current_on(output);
        let per_output = self.per_output;
        let on_workspace = self
            .entries
            .iter()
            .filter(|e| e.workspace == workspace && (!per_output || e.output == output))
            .count();
        let step = (on_workspace % 10) as i32;
        let pos = (40 + step * 32, 40 + step * 32);
        let id = WindowId(self.next_window);
        self.next_window += 1;
        self.entries.push(Entry {
            window,
            pos,
            workspace,
            mode: WindowMode::Floating,
            before_fullscreen: WindowMode::Floating,
            restore: None,
            fitted: false,
            shown: None,
            output: output.to_owned(),
            id,
            container: None,
            parked: None,
            hidden: None,
            scratch: false,
            opacity: 1.0,
            csd: None,
            above: false,
            sticky: false,
            view: None,
            fps_limit: None,
            fps_gate: FpsGate::default(),
        });
        self.settle();
        pos
    }

    /// The workspace that's shown (0-based). With per-output workspaces this is only what a
    /// monitor without its own shows, ask [`Desk::current_on`] instead.
    pub fn current(&self) -> usize {
        self.current
    }

    /// Show another workspace on every monitor (or, with per-output workspaces, on those that
    /// don't have their own). Doesn't touch the windows.
    pub fn set_current(&mut self, workspace: usize) {
        self.current = workspace;
        self.follow_shown();
    }

    /// Whether every monitor has its own workspace.
    pub fn per_output(&self) -> bool {
        self.per_output
    }

    /// Switch between one workspace for all monitors and one per monitor. Turning it on, every
    /// monitor keeps showing what is shown now. Turning it off, every monitor shows what
    /// `active` (the monitor that's in use) showed.
    pub fn set_per_output(&mut self, on: bool, active: &str) {
        if on == self.per_output {
            return;
        }
        if !on {
            self.current = self.current_on(active);
        }
        self.per_output = on;
        self.shown.clear();
        self.follow_shown();
    }

    /// The workspace shown on the monitor `output` (0-based).
    pub fn current_on(&self, output: &str) -> usize {
        if self.per_output {
            self.shown
                .iter()
                .find(|(name, _)| name == output)
                .map_or(self.current, |(_, workspace)| *workspace)
        } else {
            self.current
        }
    }

    /// Show a workspace on the monitor `output`. Everywhere without per-output workspaces.
    /// Doesn't touch the windows.
    pub fn set_current_on(&mut self, output: &str, workspace: usize) {
        if self.per_output {
            match self.shown.iter_mut().find(|(name, _)| name == output) {
                Some((_, shown)) => *shown = workspace,
                None => self.shown.push((output.to_owned(), workspace)),
            }
        } else {
            self.current = workspace;
        }
        self.follow_shown();
    }

    /// Put every sticky window on the workspace its monitor shows, which is what makes it visible on all of them.
    fn follow_shown(&mut self) {
        if !self.entries.iter().any(|e| e.sticky) {
            return;
        }
        let shown: Vec<usize> = self
            .entries
            .iter()
            .map(|e| self.current_on(&e.output))
            .collect();
        for (entry, workspace) in self.entries.iter_mut().zip(shown) {
            if entry.sticky {
                entry.workspace = workspace;
            }
        }
    }

    /// Whether `entry` is on the workspace that's shown where it is, and not put away.
    pub fn is_visible(&self, entry: &Entry<W>) -> bool {
        entry.hidden.is_none() && entry.workspace == self.current_on(&entry.output)
    }

    /// Put the first window matching `pred` out of sight, as the newest hidden one. With
    /// `scratch` it also joins the scratchpad. Returns false, having changed nothing, when
    /// there is no such window, it is hidden already, or it is a member of a container (take it
    /// out first with [`Desk::leave_container`]).
    pub fn hide_where(&mut self, pred: impl Fn(&W) -> bool, scratch: bool) -> bool {
        let next = self.next_hidden;
        let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) else {
            return false;
        };
        if e.container.is_some() || e.hidden.is_some() {
            return false;
        }
        e.hidden = Some(next);
        e.scratch |= scratch;
        self.next_hidden += 1;
        true
    }

    /// Put a container out of sight with all its members, which stay in it: it comes back as it
    /// was when any of them is brought back with [`Desk::unhide_where`]. The focused member
    /// counts as the one hidden last. Returns false when there is no such container or it is
    /// hidden already.
    pub fn hide_container(&mut self, id: ContainerId) -> bool {
        let Some(focused) = self.container(id).map(|c| c.focused) else {
            return false;
        };
        let mut next = self.next_hidden;
        let mut last = None;
        for (i, e) in self.entries.iter_mut().enumerate() {
            if e.container != Some(id) || e.hidden.is_some() {
                continue;
            }
            e.hidden = Some(next);
            next += 1;
            if e.id == focused {
                last = Some(i);
            }
        }
        if let Some(e) = last.and_then(|i| self.entries.get_mut(i)) {
            e.hidden = Some(next);
            next += 1;
        }
        let hid = next != self.next_hidden;
        self.next_hidden = next;
        hid
    }

    /// Bring the first hidden window matching `pred` back, on top of its workspace, with its
    /// whole container when it is in one. Returns false when there is no such window or it was
    /// not hidden.
    pub fn unhide_where(&mut self, pred: impl Fn(&W) -> bool) -> bool {
        let Some(i) = self
            .entries
            .iter()
            .position(|e| pred(&e.window) && e.hidden.is_some())
        else {
            return false;
        };
        if let Some(id) = self.entries.get(i).and_then(|e| e.container) {
            self.reveal_members(id);
            self.gather_members(id, true);
            return true;
        }
        let mut entry = self.entries.remove(i);
        entry.hidden = None;
        self.entries.push(entry);
        self.settle();
        true
    }

    /// Start the open animation of the first window matching `pred` again, from now (a window
    /// that comes back from a minimize fades in under the picture that flies to its place).
    pub fn mark_shown_where(&mut self, pred: impl Fn(&W) -> bool) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.shown = Some(std::time::Instant::now());
        }
    }

    /// Draw the first window matching `pred` at the render size and shape of `view` while it is
    /// fullscreen, or at the monitor's size again with `None`. The caller configures the window.
    pub fn set_view_where(&mut self, pred: impl Fn(&W) -> bool, view: Option<ViewScale>) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.view = view;
        }
    }

    /// Hold the frame callbacks of the first window matching `pred` to `fps` frames per second,
    /// or let it run at the monitor's rate again with `None`.
    pub fn set_fps_limit_where(&mut self, pred: impl Fn(&W) -> bool, fps: Option<u32>) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.fps_limit = fps;
            e.fps_gate.reset();
        }
    }

    /// Draw the first window matching `pred` with this opacity (clamped to 0 to 1).
    pub fn set_opacity_where(&mut self, pred: impl Fn(&W) -> bool, opacity: f32) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.opacity = opacity.clamp(0.0, 1.0);
        }
    }

    /// Draw the titlebar of the first window matching `pred` like `csd` says.
    pub fn set_csd_where(
        &mut self,
        pred: impl Fn(&W) -> bool,
        csd: Option<crate::primitives::csd::CsdLook>,
    ) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.csd = csd;
        }
    }

    /// Take the first window matching `pred` into the scratchpad, or out of it.
    pub fn set_scratch_where(&mut self, pred: impl Fn(&W) -> bool, scratch: bool) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.scratch = scratch;
        }
    }

    /// The window that has been hidden the longest, of the scratchpad (`scratch`) or the
    /// minimized ones. The scratchpad key takes this one, so a window put away goes to the back
    /// of the line and the keys step through them all.
    pub fn oldest_hidden(&self, scratch: bool) -> Option<&Entry<W>> {
        self.entries
            .iter()
            .filter(|e| e.scratch == scratch)
            .filter_map(|e| e.hidden.map(|at| (at, e)))
            .min_by_key(|(at, _)| *at)
            .map(|(_, e)| e)
    }

    /// The window that was hidden last, of the scratchpad (`scratch`) or the minimized ones.
    pub fn newest_hidden(&self, scratch: bool) -> Option<&Entry<W>> {
        self.entries
            .iter()
            .filter(|e| e.scratch == scratch)
            .filter_map(|e| e.hidden.map(|at| (at, e)))
            .max_by_key(|(at, _)| *at)
            .map(|(_, e)| e)
    }

    /// With per-output workspaces: put every window on the monitor `home` names for it (`None`:
    /// leave it where it is). A window that was shown and moved to another monitor goes on the
    /// workspace that monitor shows, so it doesn't disappear on the way. A hidden one keeps its
    /// workspace. Does nothing without per-output workspaces.
    pub fn assign_outputs(&mut self, mut home: impl FnMut(&Entry<W>) -> Option<String>) {
        if !self.per_output {
            return;
        }
        for i in 0..self.entries.len() {
            // A member goes where its container goes, see below.
            if self.entries[i].container.is_some() {
                continue;
            }
            let Some(name) = home(&self.entries[i]) else {
                continue;
            };
            if self.entries[i].output == name {
                continue;
            }
            let was_shown = self.is_visible(&self.entries[i]);
            let target = self.current_on(&name);
            let entry = &mut self.entries[i];
            if was_shown {
                entry.workspace = target;
            }
            entry.output = name;
        }
        // A container moves as one, `home` is asked about its first window.
        for ci in 0..self.containers.len() {
            let Some(first) = self
                .containers
                .get(ci)
                .and_then(|c| c.tree.leaves().first().copied())
            else {
                continue;
            };
            let Some(name) = self
                .entries
                .iter()
                .find(|e| e.id == first)
                .and_then(|e| home(e))
            else {
                continue;
            };
            let Some(c) = self.containers.get(ci) else {
                continue;
            };
            if c.output == name {
                continue;
            }
            let was_shown = c.workspace == self.current_on(&c.output);
            let target = self.current_on(&name);
            if let Some(c) = self.containers.get_mut(ci) {
                if was_shown {
                    c.workspace = target;
                }
                c.output = name;
            }
            self.sync_members(ci);
        }
        self.follow_shown();
    }

    /// With per-output workspaces: the monitors `a` and `b` trade what they show. The windows
    /// of the workspace `a` shows go to `b`, onto the workspace `b` shows, and the windows of
    /// that one come to `a` the same way, so every monitor keeps showing the workspace number
    /// it showed and nothing lands among windows that were hidden. A container goes as one with
    /// all its windows. Windows on other workspaces stay where they are. Only the books are
    /// kept here: the caller moves the windows' positions to the other monitor (and lays the
    /// containers out there), or [`Desk::assign_outputs`] puts them back. Returns false, having
    /// changed nothing, without per-output workspaces or when `a` and `b` are the same monitor.
    pub fn swap_monitors(&mut self, a: &str, b: &str) -> bool {
        if !self.per_output || a == b {
            return false;
        }
        let (shown_a, shown_b) = (self.current_on(a), self.current_on(b));
        // The place a thing on (monitor, workspace) goes to, `None` when it stays.
        let destination = |output: &str, workspace: usize| {
            if output == a && workspace == shown_a {
                Some((b.to_owned(), shown_b))
            } else if output == b && workspace == shown_b {
                Some((a.to_owned(), shown_a))
            } else {
                None
            }
        };
        for entry in &mut self.entries {
            // A member goes where its container goes, below.
            if entry.container.is_some() {
                continue;
            }
            if let Some((output, workspace)) = destination(&entry.output, entry.workspace) {
                entry.output = output;
                entry.workspace = workspace;
            }
        }
        for ci in 0..self.containers.len() {
            let moved = match self.containers.get_mut(ci) {
                Some(c) => match destination(&c.output, c.workspace) {
                    Some((output, workspace)) => {
                        c.output = output;
                        c.workspace = workspace;
                        true
                    }
                    None => false,
                },
                None => false,
            };
            if moved {
                self.sync_members(ci);
            }
        }
        self.follow_shown();
        true
    }

    /// How many windows live on `workspace`. A hidden one does not count, the workspace is
    /// as empty as it looks.
    pub fn count_on(&self, workspace: usize) -> usize {
        self.entries
            .iter()
            .filter(|e| e.workspace == workspace && e.hidden.is_none())
            .count()
    }

    /// Where `steps` workspaces from `from` lands on monitor `output` when workspaces without
    /// windows don't count: negative goes down, positive up. Walks past empty workspaces, and
    /// stops at the last one with windows when there are fewer than asked for. `from` itself may
    /// be empty. Stays at `from` when nothing in that direction has a window. Without
    /// per-output workspaces the monitor makes no difference.
    pub fn step_occupied(&self, output: &str, from: usize, steps: i32, count: usize) -> usize {
        let last = count.max(1) - 1;
        let occupied = |workspace: usize| {
            self.entries.iter().any(|e| {
                e.hidden.is_none()
                    && e.workspace == workspace
                    && (!self.per_output || e.output == output)
            })
        };
        let mut at = from.min(last);
        let mut left = steps.unsigned_abs();
        while left > 0 {
            let next = if steps < 0 {
                match (0..at).rev().find(|&w| occupied(w)) {
                    Some(w) => w,
                    None => break,
                }
            } else {
                match (at + 1..=last).find(|&w| occupied(w)) {
                    Some(w) => w,
                    None => break,
                }
            };
            at = next;
            left -= 1;
        }
        at
    }

    /// The monitor and the workspace of the first window matching `pred`.
    pub fn home_of(&self, pred: impl Fn(&W) -> bool) -> Option<(String, usize)> {
        self.entries
            .iter()
            .find(|e| pred(&e.window))
            .map(|e| (e.output.clone(), e.workspace))
    }

    /// The workspace of the first window matching `pred`.
    pub fn workspace_of(&self, pred: impl Fn(&W) -> bool) -> Option<usize> {
        self.entries
            .iter()
            .find(|e| pred(&e.window))
            .map(|e| e.workspace)
    }

    /// Send the first window matching `pred` to `workspace`, on top of it. Returns false when
    /// there's no such window. A member of a container takes its whole container along, see
    /// [`Desk::move_container_to_workspace`], to send it alone, take it out first
    /// ([`Desk::leave_container`]).
    pub fn move_to_workspace(&mut self, pred: impl Fn(&W) -> bool, workspace: usize) -> bool {
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return false;
        };
        if let Some(container) = self.entries.get(i).and_then(|e| e.container) {
            return self.move_container_to_workspace(container, workspace);
        }
        let mut entry = self.entries.remove(i);
        entry.workspace = workspace;
        // Sent to a workspace, it is no longer on all of them.
        entry.sticky = false;
        self.entries.push(entry);
        self.settle();
        true
    }

    /// There are only `count` workspaces now: windows beyond them (and the shown workspace)
    /// move to the last one.
    pub fn clamp_workspaces(&mut self, count: usize) {
        let last = count.max(1) - 1;
        for entry in &mut self.entries {
            entry.workspace = entry.workspace.min(last);
        }
        // The same number as that of its members, so they stay together.
        for container in &mut self.containers {
            container.workspace = container.workspace.min(last);
        }
        self.current = self.current.min(last);
        for (_, shown) in &mut self.shown {
            *shown = (*shown).min(last);
        }
        self.follow_shown();
    }

    /// Windows of the current workspace, topmost first - the order renderers want. Windows on
    /// other workspaces are skipped, use [`Desk::all_top_down`] for those.
    pub fn top_down(&self) -> impl Iterator<Item = &Entry<W>> {
        self.entries
            .iter()
            .rev()
            .filter(move |e| self.is_visible(e))
    }

    /// The windows of `workspace` that are not put away, topmost first, whether it is the one
    /// shown or not. With `output`, only those on that monitor. For drawing a workspace that is
    /// sliding in or out next to the shown one.
    pub fn top_down_on<'a>(
        &'a self,
        workspace: usize,
        output: Option<&'a str>,
    ) -> impl Iterator<Item = &'a Entry<W>> {
        self.entries.iter().rev().filter(move |e| {
            e.hidden.is_none()
                && e.workspace == workspace
                && output.is_none_or(|name| e.output == name)
        })
    }

    /// Every window of every workspace, topmost first.
    pub fn all_top_down(&self) -> impl Iterator<Item = &Entry<W>> {
        self.entries.iter().rev()
    }

    /// Every entry, bottom of the stack first, open to changes. Note the direction: this walks
    /// the storage vector as-is, which is the *opposite* of `top_down` / `all_top_down`.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Entry<W>> {
        self.entries.iter_mut()
    }

    pub fn find_by(&self, pred: impl Fn(&W) -> bool) -> Option<&Entry<W>> {
        self.entries.iter().find(|e| pred(&e.window))
    }

    /// Position of the first window matching `pred`.
    /// Set when the open animation of the first window matching `pred` starts (an instant in
    /// the future holds it back: the window is drawn fully transparent until then).
    pub fn set_shown_where(
        &mut self,
        pred: impl Fn(&W) -> bool,
        shown: Option<std::time::Instant>,
    ) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            e.shown = shown;
        }
    }

    pub fn pos_of(&self, pred: impl Fn(&W) -> bool) -> Option<Pos> {
        self.entries.iter().find(|e| pred(&e.window)).map(|e| e.pos)
    }

    /// Returns true the first time it's called for the matching window, false afterwards.
    pub fn mark_fitted_where(&mut self, pred: impl Fn(&W) -> bool) -> bool {
        match self.entries.iter_mut().find(|e| pred(&e.window)) {
            Some(e) if !e.fitted => {
                e.fitted = true;
                e.shown = Some(std::time::Instant::now());
                true
            }
            _ => false,
        }
    }

    pub fn mode_of(&self, pred: impl Fn(&W) -> bool) -> WindowMode {
        self.find_by(pred).map(|e| e.mode).unwrap_or_default()
    }

    pub fn is_floating(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.mode_of(pred) == WindowMode::Floating
    }

    /// Whether the window is minimized: out of sight on purpose, and not in the scratchpad.
    pub fn is_minimized(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred)
            .is_some_and(|e| e.hidden.is_some() && !e.scratch)
    }

    /// Whether the window belongs to the scratchpad, shown or away.
    pub fn is_scratch(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred).is_some_and(|e| e.scratch)
    }

    /// Whether the window is out of sight on purpose: minimized, or away in the scratchpad.
    pub fn is_hidden(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred).is_some_and(|e| e.hidden.is_some())
    }

    /// Whether the window is maximized: in that mode, or the maximized member of a container
    /// (see [`Desk::zoom_in_container`]).
    pub fn is_maximized(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred)
            .is_some_and(|e| self.entry_is_maximized(e))
    }

    /// [`Desk::is_maximized`] for an entry already in hand. For callers that describe every
    /// window: asking by predicate searches the stack again for each question.
    pub fn entry_is_maximized(&self, e: &Entry<W>) -> bool {
        e.mode == WindowMode::Maximized
            || e.container
                .and_then(|id| self.container(id))
                .is_some_and(|c| c.maximized() == Some(e.id))
    }

    /// [`Desk::is_above`] for an entry already in hand.
    pub fn entry_is_above(&self, e: &Entry<W>) -> bool {
        self.above_of(e)
    }

    pub fn mode_after_fullscreen(&self, pred: impl Fn(&W) -> bool) -> WindowMode {
        match self.find_by(pred) {
            Some(e) if e.mode == WindowMode::Fullscreen => e.before_fullscreen,
            Some(e) => e.mode,
            None => WindowMode::Floating,
        }
    }

    /// What floats back is only taken while the window floats, so mode to mode keeps it.
    pub fn set_mode_where(
        &mut self,
        pred: impl Fn(&W) -> bool,
        mode: WindowMode,
        area_pos: Pos,
        size: (i32, i32),
    ) -> bool {
        if mode == WindowMode::Floating {
            return false;
        }
        let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) else {
            return false;
        };
        if e.mode == WindowMode::Floating {
            e.restore = Some((e.pos, size));
        }
        if mode == WindowMode::Fullscreen && e.mode != WindowMode::Fullscreen {
            e.before_fullscreen = e.mode;
        }
        if mode != WindowMode::Fullscreen {
            e.parked = None;
        }
        e.mode = mode;
        e.pos = area_pos;
        true
    }

    pub fn float_where(&mut self, pred: impl Fn(&W) -> bool) -> Option<(i32, i32)> {
        let e = self.entries.iter_mut().find(|e| pred(&e.window))?;
        let (pos, size) = e.restore.take()?;
        e.parked = None;
        e.pos = pos;
        e.mode = WindowMode::Floating;
        e.before_fullscreen = WindowMode::Floating;
        Some(size)
    }

    pub fn float_in_place_where(&mut self, pred: impl Fn(&W) -> bool) -> Option<(Pos, (i32, i32))> {
        let e = self.entries.iter_mut().find(|e| pred(&e.window))?;
        e.parked = None;
        e.mode = WindowMode::Floating;
        e.before_fullscreen = WindowMode::Floating;
        e.restore.take()
    }

    pub fn set_restore_where(&mut self, pred: impl Fn(&W) -> bool, restore: (Pos, (i32, i32))) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            if e.restore.is_some() {
                e.restore = Some(restore);
            }
        }
    }

    /// Put the first window matching `pred` on the monitor `output`. With per-output
    /// workspaces it lands on the workspace that monitor shows, so it stays in view. Returns
    /// false when there's no such window. A member of a container takes its whole container
    /// along.
    pub fn set_output_where(&mut self, pred: impl Fn(&W) -> bool, output: &str) -> bool {
        let shown = self.current_on(output);
        let per_output = self.per_output;
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return false;
        };
        if let Some(container) = self.entries.get(i).and_then(|e| e.container) {
            if let Some(ci) = self.container_index(container) {
                if let Some(c) = self.containers.get_mut(ci) {
                    c.output = output.to_owned();
                    if per_output {
                        c.workspace = shown;
                    }
                }
                self.sync_members(ci);
            }
            return true;
        }
        let Some(e) = self.entries.get_mut(i) else {
            return false;
        };
        e.output = output.to_owned();
        if per_output {
            e.workspace = shown;
        }
        self.follow_shown();
        true
    }

    /// Place the first window matching `pred` at `pos`. A member of a container is left where
    /// it is: its position comes from the container's tree ([`Desk::tile_container`]).
    pub fn set_pos_where(&mut self, pred: impl Fn(&W) -> bool, pos: Pos) {
        if let Some(e) = self.entries.iter_mut().find(|e| pred(&e.window)) {
            if e.container.is_none() {
                e.pos = pos;
            }
        }
    }

    pub fn set_restore_pos_where(&mut self, pred: impl Fn(&W) -> bool, pos: Pos) {
        if let Some(restore) = self
            .entries
            .iter_mut()
            .find(|e| pred(&e.window))
            .and_then(|e| e.restore.as_mut())
        {
            restore.0 = pos;
        }
    }

    /// Take every window matching `pred` off the desk. A member leaves the tree of its
    /// container, which closes up around it, and goes with its last window.
    pub fn remove_where(&mut self, pred: impl Fn(&W) -> bool) {
        let mut kept = Vec::with_capacity(self.entries.len());
        let mut gone = Vec::new();
        for entry in std::mem::take(&mut self.entries) {
            if pred(&entry.window) {
                if let Some(container) = entry.container {
                    gone.push((container, entry.id));
                }
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        for (container, window) in gone {
            self.drop_leaf(container, window);
        }
    }

    /// Move the first window matching `pred` to the top of the stack. A member of a container
    /// takes its whole container up with it, the members stay together in tree order.
    pub fn raise_where(&mut self, pred: impl Fn(&W) -> bool) {
        if let Some(i) = self.entries.iter().position(|e| pred(&e.window)) {
            if let Some(container) = self.entries.get(i).and_then(|e| e.container) {
                self.gather_members(container, true);
                return;
            }
            let entry = self.entries.remove(i);
            self.entries.push(entry);
            self.settle();
        }
    }

    /// Put the first window matching `pred` just below the first matching `anchor`: below the
    /// lowest member when the anchor is in a container, so the container is not split. Windows
    /// that are always on top stay above anyway. Nothing happens when either is missing.
    pub fn place_below_where(&mut self, pred: impl Fn(&W) -> bool, anchor: impl Fn(&W) -> bool) {
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return;
        };
        let Some(a) = self.entries.iter().position(|e| anchor(&e.window)) else {
            return;
        };
        if i == a {
            return;
        }
        let container = self.entries.get(a).and_then(|e| e.container);
        let target = match container {
            Some(id) => self
                .entries
                .iter()
                .position(|e| e.container == Some(id))
                .unwrap_or(a),
            None => a,
        };
        let entry = self.entries.remove(i);
        // Removing an entry below the target moves the target down by one.
        let target = if i < target { target - 1 } else { target };
        self.entries.insert(target, entry);
        self.settle();
    }

    /// Whether the window is always on top, which a member of a container is when any member of it is.
    pub fn is_above(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred).is_some_and(|e| self.above_of(e))
    }

    /// Make the first window matching `pred` always on top (`on`) or an ordinary one again, its whole container with it, false when there is no such window or nothing changed.
    pub fn set_above_where(&mut self, pred: impl Fn(&W) -> bool, on: bool) -> bool {
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return false;
        };
        if self.entries.get(i).is_some_and(|e| self.above_of(e) == on) {
            return false;
        }
        match self.entries.get(i).and_then(|e| e.container) {
            Some(container) => {
                for entry in &mut self.entries {
                    if entry.container == Some(container) {
                        entry.above = on;
                    }
                }
                if on {
                    self.gather_members(container, true);
                } else {
                    self.settle();
                }
            }
            None => {
                if let Some(entry) = self.entries.get_mut(i) {
                    entry.above = on;
                }
                if on {
                    let entry = self.entries.remove(i);
                    self.entries.push(entry);
                }
                self.settle();
            }
        }
        true
    }

    /// Whether the window is sticky: shown on every workspace of its monitor.
    pub fn is_sticky(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred).is_some_and(|e| e.sticky)
    }

    /// Make the first window matching `pred` sticky (`on`) or an ordinary window of the workspace it is on, false when there is no such window, it is a member of a container, or nothing changed.
    pub fn set_sticky_where(&mut self, pred: impl Fn(&W) -> bool, on: bool) -> bool {
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return false;
        };
        let Some(e) = self.entries.get_mut(i) else {
            return false;
        };
        if e.container.is_some() || e.sticky == on {
            return false;
        }
        e.sticky = on;
        self.follow_shown();
        true
    }

    /// Whether `entry` counts as always on top: it is, or a member of its container is.
    fn above_of(&self, entry: &Entry<W>) -> bool {
        entry.above
            || entry.container.is_some_and(|id| {
                self.entries
                    .iter()
                    .any(|e| e.container == Some(id) && e.above)
            })
    }

    /// Keep the windows that are always on top above the rest, each group in its own order, after anything that puts a window on top of the stack.
    fn settle(&mut self) {
        if !self.entries.iter().any(|e| e.above) {
            return;
        }
        let above: Vec<bool> = self.entries.iter().map(|e| self.above_of(e)).collect();
        let mut keyed: Vec<(bool, Entry<W>)> = above
            .into_iter()
            .zip(std::mem::take(&mut self.entries))
            .collect();
        // The sort is stable, so the order inside both groups stays.
        keyed.sort_by_key(|(above, _)| *above);
        self.entries = keyed.into_iter().map(|(_, entry)| entry).collect();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Tiling containers.
impl<W> Desk<W> {
    /// Every container, oldest first.
    pub fn containers(&self) -> impl Iterator<Item = &Container> {
        self.containers.iter()
    }

    pub fn container(&self, id: ContainerId) -> Option<&Container> {
        self.containers.iter().find(|c| c.id == id)
    }

    /// The container the first window matching `pred` is a member of. `None` when there is no
    /// such window or it is in none.
    pub fn container_of(&self, pred: impl Fn(&W) -> bool) -> Option<ContainerId> {
        self.entries
            .iter()
            .find(|e| pred(&e.window))
            .and_then(|e| e.container)
    }

    /// The window `id` names.
    pub fn find_by_id(&self, id: WindowId) -> Option<&Entry<W>> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The members of a container in tree order, empty when there is no such container.
    pub fn members(&self, id: ContainerId) -> Vec<&Entry<W>> {
        let Some(container) = self.container(id) else {
            return Vec::new();
        };
        container
            .tree
            .leaves()
            .into_iter()
            .filter_map(|window| self.find_by_id(window))
            .collect()
    }

    /// One member for every tab of a tabbed container, in the order of the strip: the window
    /// itself, or the focused window of a group of tiled ones. Empty when there is no such
    /// container or it is not tabbed.
    pub fn tab_members(&self, id: ContainerId) -> Vec<&Entry<W>> {
        let Some(container) = self.container(id) else {
            return Vec::new();
        };
        container
            .tab_views()
            .into_iter()
            .filter_map(|tab| self.find_by_id(tab.window))
            .collect()
    }

    /// The windows of every tab of a tabbed container, in the order of the strip: one window for
    /// a tab that is a window, all the tiled windows of a group (in tree order) for a group.
    /// Empty when there is no such container or it is not tabbed.
    pub fn tab_windows(&self, id: ContainerId) -> Vec<Vec<&Entry<W>>> {
        let Some(container) = self.container(id) else {
            return Vec::new();
        };
        container
            .tab_views()
            .into_iter()
            .map(|tab| match container.group_of(tab.window) {
                Some(group) => group
                    .tree
                    .leaves()
                    .into_iter()
                    .filter_map(|window| self.find_by_id(window))
                    .collect(),
                None => self.find_by_id(tab.window).into_iter().collect(),
            })
            .collect()
    }

    /// Start a container with the first window matching `pred` as its only member. It sits
    /// where the window is: its workspace and its monitor. The window keeps its mode, what a
    /// member may be is for the caller to decide.
    pub fn create_container(
        &mut self,
        pred: impl Fn(&W) -> bool,
        name: Option<String>,
    ) -> Result<ContainerId, ContainerError> {
        let Some(entry) = self.entries.iter_mut().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        if entry.container.is_some() {
            return Err(ContainerError::AlreadyInContainer);
        }
        let id = ContainerId(self.next_container);
        self.next_container += 1;
        entry.container = Some(id);
        self.containers.push(Container {
            id,
            name,
            tree: TileTree::new(entry.id),
            focused: entry.id,
            workspace: entry.workspace,
            output: entry.output.clone(),
            background: None,
            area: None,
            zoomed: None,
            tabs: None,
            groups: Vec::new(),
        });
        Ok(id)
    }

    /// Start a container for a window dropped beside one that is snapped to `side`: the first
    /// window matching `snapped` and the first matching `dragged` become its two windows, split
    /// along the axis of `side` so that each stays on its own side (the snapped one is the left
    /// or top half for `Left` and `Top`, the dragged one for `Right` and `Bottom`). The
    /// container sits where the snapped window is, its workspace and its monitor, and the
    /// dragged window joins it there. The focus inside it is on the dragged window.
    ///
    /// The windows keep their mode, as in [`Desk::create_container`]. It fails, and changes
    /// nothing, when a window is missing, they are the same one, or either is a member of a
    /// container already.
    pub fn create_container_beside(
        &mut self,
        snapped: impl Fn(&W) -> bool,
        dragged: impl Fn(&W) -> bool,
        side: Side,
        name: Option<String>,
    ) -> Result<ContainerId, ContainerError> {
        let Some(snapped) = self.entries.iter().find(|e| snapped(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(dragged) = self.entries.iter().find(|e| dragged(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        if snapped.id == dragged.id {
            return Err(ContainerError::SameWindow);
        }
        if snapped.container.is_some() || dragged.container.is_some() {
            return Err(ContainerError::AlreadyInContainer);
        }
        let (snapped_id, dragged_id) = (snapped.id, dragged.id);
        let (workspace, output) = (snapped.workspace, snapped.output.clone());
        let (first, second) = if snapped_is_first(side) {
            (snapped_id, dragged_id)
        } else {
            (dragged_id, snapped_id)
        };
        let mut tree = TileTree::new(first);
        tree.split(first, axis_for(side), second)
            .map_err(|_| ContainerError::AlreadyInContainer)?;

        let id = ContainerId(self.next_container);
        self.next_container += 1;
        for entry in &mut self.entries {
            if entry.id == snapped_id || entry.id == dragged_id {
                entry.container = Some(id);
            }
        }
        self.containers.push(Container {
            id,
            name,
            tree,
            focused: dragged_id,
            workspace,
            output,
            background: None,
            area: None,
            zoomed: None,
            tabs: None,
            groups: Vec::new(),
        });
        let ci = self.containers.len() - 1;
        self.sync_members(ci);
        self.gather_members(id, false);
        Ok(id)
    }

    /// Split the member of `container` matching `at` along `axis` and put the window matching
    /// `new` in the second half. `new` joins the container: it moves to its workspace and
    /// monitor, and takes its place in the stack next to the other members. The focus inside
    /// the container stays where it was.
    pub fn split_container(
        &mut self,
        container: ContainerId,
        at: impl Fn(&W) -> bool,
        axis: Axis,
        new: impl Fn(&W) -> bool,
    ) -> Result<(), ContainerError> {
        if self.container_index(container).is_none() {
            return Err(ContainerError::NoSuchContainer);
        }
        let Some(at) = self.entries.iter().find(|e| at(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        if at.container != Some(container) {
            return Err(ContainerError::NotInContainer);
        }
        let at = at.id;
        let Some(new) = self.entries.iter().find(|e| new(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let new = new.id;
        self.split_ids(container, at, axis, new)
    }

    /// [`Desk::split_container`] for windows named by id.
    fn split_ids(
        &mut self,
        container: ContainerId,
        at: WindowId,
        axis: Axis,
        new: WindowId,
    ) -> Result<(), ContainerError> {
        let Some(ci) = self.container_index(container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some(at_entry) = self.find_by_id(at) else {
            return Err(ContainerError::NoSuchWindow);
        };
        if at_entry.container != Some(container) {
            return Err(ContainerError::NotInContainer);
        }
        let Some(new_entry) = self.find_by_id(new) else {
            return Err(ContainerError::NoSuchWindow);
        };
        if new_entry.container.is_some() {
            return Err(ContainerError::AlreadyInContainer);
        }
        let split = match self.containers.get_mut(ci) {
            Some(c) => c.tree.split(at, axis, new),
            None => return Err(ContainerError::NoSuchContainer),
        };
        split.map_err(|e| match e {
            SplitError::NoSuchLeaf => ContainerError::NotInContainer,
            SplitError::Duplicate => ContainerError::AlreadyInContainer,
        })?;
        // A window split off one of a group is tiled in the group, not a tab of its own.
        if let Some(group) = self
            .containers
            .get_mut(ci)
            .and_then(|c| c.groups.iter_mut().find(|g| g.tree.contains(at)))
        {
            let _ = group.tree.split(at, axis, new);
        }
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == new) {
            entry.container = Some(container);
        }
        self.sync_members(ci);
        self.gather_members(container, false);
        Ok(())
    }

    /// The container a window that just opened joins, if any: the one the window matching
    /// `focus` (what has the keyboard) is a member of. It has to be shown, on the same workspace
    /// and monitor as the window matching `new`, laid out already, and not have the focused
    /// member fullscreen, which keeps the monitor for itself. `new` must be in no container.
    /// Any kind of window joins, the desk does not look at what it is.
    pub fn container_to_join(
        &self,
        focus: impl Fn(&W) -> bool,
        new: impl Fn(&W) -> bool,
    ) -> Option<ContainerId> {
        let focus = self.entries.iter().find(|e| focus(&e.window))?;
        let new = self.entries.iter().find(|e| new(&e.window))?;
        let container = self.container(focus.container?)?;
        if new.container.is_some() || container.area.is_none() {
            return None;
        }
        if new.workspace != container.workspace || new.output != container.output {
            return None;
        }
        if self.current_on(&container.output) != container.workspace {
            return None;
        }
        let fullscreen = |id: WindowId| {
            self.find_by_id(id)
                .is_some_and(|e| e.mode == WindowMode::Fullscreen)
        };
        if fullscreen(focus.id) || fullscreen(container.focused) {
            return None;
        }
        Some(container.id)
    }

    /// The shown container whose area holds `p`, the topmost one when several do (containers
    /// that sit on the same monitor and workspace fill the same room). `None` for a point over
    /// no container, or over one that is not laid out or not shown.
    pub fn container_at(&self, p: (f64, f64)) -> Option<ContainerId> {
        self.top_down().find_map(|entry| {
            let container = self.container(entry.container?)?;
            in_rect(container.area?, p).then_some(container.id)
        })
    }

    /// The member of `container` a window dropped at `p` is split off: the maximized one when
    /// there is one, because it covers the others, else the one whose rectangle holds `p` when
    /// the tree is laid out in the container's area with `gap` px between the windows, else (`p`
    /// is in a gap, or the container has no area) the focused one. `None` when there is no such
    /// container.
    pub fn leaf_at(&self, container: ContainerId, p: (f64, f64), gap: i32) -> Option<WindowId> {
        let c = self.container(container)?;
        if let Some(layout) = c.group_layout(gap) {
            let under = layout.into_iter().find(|(_, rect)| in_rect(*rect, p));
            return Some(under.map_or(c.focused, |(window, _)| window));
        }
        if let Some(zoomed) = c.zoomed() {
            return Some(zoomed);
        }
        let under = c.area.and_then(|area| {
            c.tree
                .layout(area, gap)
                .into_iter()
                .find(|(_, rect)| in_rect(*rect, p))
                .map(|(window, _)| window)
        });
        Some(under.unwrap_or(c.focused))
    }

    /// Put the window matching `new` into `container`: it is split off the member `at` (the
    /// focused one when `None`) along the longer side of that member's rectangle (see
    /// [`split_axis`]) and goes in the second half, so what is there keeps its side. `new`
    /// moves to the workspace and monitor of the container and takes its place in the stack
    /// next to the other members. It does not float, snap or maximize any more, its place comes
    /// from the tree, and it becomes the focused member of the container, and the maximized one
    /// when a member is maximized, so it is what is shown. The caller lays the container out
    /// again ([`Desk::tile_container`]).
    ///
    /// Fails, and changes nothing, when there is no such container or window, `at` is not a
    /// member of the container, or `new` is a member of a container already.
    pub fn join_container(
        &mut self,
        container: ContainerId,
        at: Option<WindowId>,
        new: impl Fn(&W) -> bool,
        gap: i32,
    ) -> Result<(), ContainerError> {
        let Some(c) = self.container(container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let at = at.unwrap_or(c.focused);
        let Some(new) = self.entries.iter().find(|e| new(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let new = new.id;
        self.join_ids(container, at, new, None, gap)
    }

    /// [`Desk::join_container`] for windows named by id. With `beside` the window goes on that
    /// side of `at` (left and top are the first half) and not along the longer side of it.
    fn join_ids(
        &mut self,
        container: ContainerId,
        at: WindowId,
        new: WindowId,
        beside: Option<Side>,
        gap: i32,
    ) -> Result<(), ContainerError> {
        let Some(c) = self.container(container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        // The rectangle the member has now, not the maximized one: the tree is what gets cut.
        let axis = match beside {
            Some(side) => axis_for(side),
            None => self.splits.get(&c.output).copied().unwrap_or_else(|| {
                c.area
                    .and_then(|area| {
                        let tiles = match (c.tabs, c.group_of(at)) {
                            (Some(tabs), Some(group)) => {
                                group.tree.layout(tab_strip::content_rect(area, tabs), gap)
                            }
                            _ => c.tree.layout(area, gap),
                        };
                        tiles
                            .into_iter()
                            .find(|(window, _)| *window == at)
                            .map(|(_, rect)| split_axis(rect))
                    })
                    .unwrap_or(Axis::Horizontal)
            }),
        };
        self.split_ids(container, at, axis, new)?;
        if let Some(c) = self.containers.iter_mut().find(|c| c.id == container) {
            // The new window is the second half, a drop on the left or top edge wants it first.
            if beside.is_some_and(snapped_is_first) {
                c.tree.swap_leaves(at, new);
                if let Some(group) = c.groups.iter_mut().find(|g| g.tree.contains(at)) {
                    group.tree.swap_leaves(at, new);
                }
            }
            c.note_focus(new);
            if c.zoomed.is_some() {
                c.zoomed = Some(new);
            }
        }
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == new) {
            entry.parked = None;
            entry.mode = WindowMode::Floating;
            entry.before_fullscreen = WindowMode::Floating;
            entry.restore = None;
        }
        // The maximized member is the topmost of them, and the order in the tree is the order
        // in the stack.
        self.gather_members(container, false);
        Ok(())
    }

    /// Rebuilds the tree of `container` from `template`, windows matched to slots by `tag` (see [`Template::fill`]), extras split off the last leaf.
    pub fn apply_container_layout(
        &mut self,
        container: ContainerId,
        template: &Template,
        tag: impl Fn(&W) -> Option<String>,
        gap: i32,
    ) -> Result<LayoutApplied, ContainerError> {
        self.apply_container_layout_ordered(container, template, tag, &[], gap)
    }

    /// [`Desk::apply_container_layout`], with the windows offered to the slots in the order of
    /// `prefer` first (an id that is not a member is skipped), then the members it does not
    /// name, in tree order. Free slots take windows in that order, so it decides which window
    /// goes where.
    pub fn apply_container_layout_ordered(
        &mut self,
        container: ContainerId,
        template: &Template,
        tag: impl Fn(&W) -> Option<String>,
        prefer: &[WindowId],
        gap: i32,
    ) -> Result<LayoutApplied, ContainerError> {
        let Some(ci) = self.container_index(container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let (leaves, area) = match self.containers.get(ci) {
            Some(c) => (c.tree.leaves(), c.area),
            None => return Err(ContainerError::NoSuchContainer),
        };
        let mut order: Vec<WindowId> = Vec::with_capacity(leaves.len());
        for id in prefer {
            if leaves.contains(id) && !order.contains(id) {
                order.push(*id);
            }
        }
        for id in &leaves {
            if !order.contains(id) {
                order.push(*id);
            }
        }
        let windows: Vec<(WindowId, Option<String>)> = order
            .iter()
            .filter_map(|id| self.find_by_id(*id).map(|e| (*id, tag(&e.window))))
            .collect();
        let Some(fill) = template.fill(&windows) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let forced = self
            .containers
            .get(ci)
            .and_then(|c| self.splits.get(&c.output))
            .copied();
        let mut tree = TileTree::from_root(fill.root);
        for window in &fill.extra {
            let Some(at) = tree.leaves().last().copied() else {
                break;
            };
            let axis = forced.unwrap_or_else(|| {
                area.and_then(|area| {
                    tree.layout(area, gap)
                        .into_iter()
                        .find(|(leaf, _)| *leaf == at)
                        .map(|(_, rect)| split_axis(rect))
                })
                .unwrap_or(Axis::Horizontal)
            });
            // A window is never a leaf twice, so this cannot fail.
            let _ = tree.split(at, axis, *window);
        }
        if let Some(c) = self.containers.get_mut(ci) {
            c.tree = tree;
            // The new tree has the windows in the order of the template: the groups are undone.
            c.groups.clear();
        }
        self.gather_members(container, false);
        Ok(LayoutApplied {
            slots: template.slots().len(),
            empty: fill.empty,
            extra: fill.extra.len(),
        })
    }

    /// Where a member dropped at `p` on `container` lands: the leaf under `p` and its rectangle
    /// when the tree is laid out in the container's area with `gap` px between the windows.
    /// With a maximized member that is the maximized one, and the whole area, because it covers
    /// the others. `None` for a point in a gap or outside the container, and for a container
    /// that is gone or not laid out.
    pub fn drop_target(
        &self,
        container: ContainerId,
        p: (f64, f64),
        gap: i32,
    ) -> Option<(WindowId, Rect)> {
        let c = self.container(container)?;
        let area = c.area?;
        if let Some(layout) = c.group_layout(gap) {
            return layout.into_iter().find(|(_, rect)| in_rect(*rect, p));
        }
        // A tabbed container shows one window, in what the strip leaves of its area.
        if let Some(tabs) = c.tabs {
            let content = tab_strip::content_rect(area, tabs);
            return in_rect(content, p).then_some((c.focused, content));
        }
        if let Some(zoomed) = c.zoomed() {
            return in_rect(area, p).then_some((zoomed, area));
        }
        c.tree
            .layout(area, gap)
            .into_iter()
            .find(|(_, rect)| in_rect(*rect, p))
    }

    /// Where the tab of the window matching `pred` would be tiled if it were let go at `p` over
    /// the tabbed container `container` it is in: the window of the shown tab under `p` and its
    /// rectangle (see [`Desk::drop_target`]). `None` over the strip, in a gap, outside the
    /// container, for a container that is not tabbed, and when the shown tab is the tab of the
    /// window itself: it has nothing to be tiled with.
    pub fn tile_target(
        &self,
        pred: impl Fn(&W) -> bool,
        container: ContainerId,
        p: (f64, f64),
        gap: i32,
    ) -> Option<(WindowId, Rect)> {
        let moved = self.entries.iter().find(|e| pred(&e.window))?;
        if moved.container != Some(container) {
            return None;
        }
        let c = self.container(container)?;
        let (tabs, area) = (c.tabs?, c.area?);
        if tab_strip::contains(tab_strip::strip_rect(area, tabs), p) {
            return None;
        }
        let (target, rect) = self.drop_target(container, p, gap)?;
        (!c.same_tab(moved.id, target)).then_some((target, rect))
    }

    /// Tile the tab of the window matching `pred` with the tab of `target`, in the tabbed
    /// container they are both in: the window (or all the windows of its group) goes beside
    /// `target` the way `drop` says (see [`leaf_drop`](crate::primitives::container_drop::leaf_drop):
    /// an edge puts it on that side, the middle along the longer side of the room of
    /// `target`, in the second half), and the two tabs become one, a group tiled in the room of
    /// the tab, the focus on the window that was carried. A tab that is a group of its own
    /// brings its tree along, and one that is a group already takes the new windows in.
    /// The caller lays the container out again ([`Desk::tile_container`]).
    ///
    /// Fails, and changes nothing, when there is no such window or it is in no container, it
    /// and `target` are not in the same tabbed container (`NotTabbed` for one that is not tabbed,
    /// `NotInContainer` for another one), or they are in the same tab (`SameWindow`).
    pub fn tile_tab_into(
        &mut self,
        pred: impl Fn(&W) -> bool,
        target: WindowId,
        drop: LeafDrop,
    ) -> Result<(), ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(container) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let moved = entry.id;
        match self.find_by_id(target) {
            None => return Err(ContainerError::NoSuchWindow),
            Some(e) if e.container != Some(container) => {
                return Err(ContainerError::NotInContainer)
            }
            Some(_) => {}
        }
        let Some(ci) = self.container_index(container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let splits = self.splits.get(&self.containers[ci].output).copied();
        let Some(c) = self.containers.get_mut(ci) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let (Some(tabs), Some(area)) = (c.tabs, c.area) else {
            return Err(ContainerError::NotTabbed);
        };
        if c.same_tab(moved, target) {
            return Err(ContainerError::SameWindow);
        }
        let (axis, before) = match drop {
            LeafDrop::Beside(side) => (axis_for(side), snapped_is_first(side)),
            LeafDrop::Swap => {
                let room = c.group_of(target).map_or_else(
                    || tab_strip::content_rect(area, tabs),
                    |g| {
                        g.tree
                            .layout(tab_strip::content_rect(area, tabs), 0)
                            .into_iter()
                            .find(|(w, _)| *w == target)
                            .map_or_else(|| tab_strip::content_rect(area, tabs), |(_, r)| r)
                    },
                );
                (splits.unwrap_or_else(|| split_axis(room)), false)
            }
        };
        // What goes: the group of the carried tab, or the window alone.
        let (carried, focus) = match c.group_of(moved).cloned() {
            Some(group) => {
                c.groups.retain(|g| !g.tree.contains(moved));
                (group.tree, group.focused)
            }
            None => (TileTree::new(moved), moved),
        };
        // In the tree of the container its windows leave the place they had and come back
        // beside `target`, so every group stays together in it.
        for leaf in carried.leaves() {
            c.tree.remove(leaf);
        }
        if !c.tree.insert_beside(target, axis, carried.clone(), before) {
            // Not reachable, `target` is in the tree. Put the windows back rather than lose them.
            let anchor = c.tree.leaves().first().copied();
            if let Some(anchor) = anchor {
                c.tree
                    .insert_beside(anchor, Axis::Horizontal, carried.clone(), false);
            }
            if carried.len() > 1 {
                c.groups.push(Group {
                    tree: carried,
                    focused: focus,
                });
            }
            return Err(ContainerError::AlreadyInContainer);
        }
        match c.groups.iter_mut().find(|g| g.tree.contains(target)) {
            Some(group) => {
                group.tree.insert_beside(target, axis, carried, before);
            }
            None => {
                let mut tree = TileTree::new(target);
                tree.insert_beside(target, axis, carried, before);
                c.groups.push(Group {
                    tree,
                    focused: focus,
                });
            }
        }
        c.note_focus(focus);
        self.gather_members(container, false);
        Ok(())
    }

    /// Move the member matching `window` onto the member `target` of `container`, the way `drop`
    /// says (see [`leaf_drop`](crate::primitives::container_drop::leaf_drop)). Within its own
    /// container the window takes the place of `target` or goes beside it, and the tree closes up
    /// around where it was. From another container it leaves that one (which goes with its last
    /// window) and joins this, beside `target` for an edge, and for the middle split off it along
    /// its longer side, as a window that is in none does ([`Desk::join_container`]). Dropping a
    /// window on itself changes nothing. It becomes the focused member of the container, and the
    /// maximized one if a member is. The caller lays the container out again, and the container
    /// it left too when that is another one.
    ///
    /// Fails, and changes nothing, when there is no such container or window, `window` is in no
    /// container (it joins with [`Desk::join_container`]), or `target` is not a member of
    /// `container`.
    pub fn move_member(
        &mut self,
        window: impl Fn(&W) -> bool,
        container: ContainerId,
        target: WindowId,
        drop: LeafDrop,
        gap: i32,
    ) -> Result<(), ContainerError> {
        if self.container_index(container).is_none() {
            return Err(ContainerError::NoSuchContainer);
        }
        let Some(moved) = self.entries.iter().find(|e| window(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(from) = moved.container else {
            return Err(ContainerError::NotInContainer);
        };
        let moved = moved.id;
        match self.find_by_id(target) {
            None => return Err(ContainerError::NoSuchWindow),
            Some(entry) if entry.container != Some(container) => {
                return Err(ContainerError::NotInContainer)
            }
            Some(_) => {}
        }
        if moved == target {
            return Ok(());
        }
        let beside = match drop {
            LeafDrop::Beside(side) => Some(side),
            LeafDrop::Swap => None,
        };
        if from != container {
            // Out of the old container, which closes up, and into this one.
            self.leave_container(|w| window(w));
            return self.join_ids(container, target, moved, beside, gap);
        }
        // Between a group and another tab, or another group, the window leaves its tab and
        // joins the other one, tiled in it when that is a group.
        let across = self
            .container(container)
            .is_some_and(|c| !c.same_kind_of_tab(moved, target));
        if across {
            self.detach_member(container, moved);
            return self.join_ids(container, target, moved, beside, gap);
        }
        let Some(c) = self.containers.iter_mut().find(|c| c.id == container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        // Inside a group the window changes places in the tree of the group as well.
        if let Some(group) = c
            .groups
            .iter_mut()
            .find(|g| g.tree.contains(moved) && g.tree.contains(target))
        {
            place_in_tree(&mut group.tree, moved, target, beside);
        }
        match beside {
            None => {
                c.tree.swap_leaves(moved, target);
            }
            Some(side) => {
                let before = c.tree.clone();
                c.tree.remove(moved);
                if c.tree.split(target, axis_for(side), moved).is_err() {
                    // Not reachable, the target is in the tree. Keep the tree as it was
                    // rather than lose the window.
                    c.tree = before;
                    return Err(ContainerError::NotInContainer);
                }
                if snapped_is_first(side) {
                    c.tree.swap_leaves(target, moved);
                }
            }
        }
        c.note_focus(moved);
        self.gather_members(container, false);
        Ok(())
    }

    /// Take the window `window` out of the tree and the groups of `container` and make it a
    /// member of no container, so that it can join one again. The container stays: the caller
    /// has another member in it.
    fn detach_member(&mut self, container: ContainerId, window: WindowId) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == window) {
            entry.container = None;
        }
        self.drop_leaf(container, window);
    }

    /// Take the first window matching `pred` out of its container: the tree closes up around
    /// it, and the container goes if it was the last one. The window stays on the desk where it
    /// was laid out, on top of the stack, with the mode it had: what it becomes is for the
    /// caller to decide. Returns false when there is no such window or it is in no container.
    pub fn leave_container(&mut self, pred: impl Fn(&W) -> bool) -> bool {
        let Some(i) = self.entries.iter().position(|e| pred(&e.window)) else {
            return false;
        };
        let mut entry = self.entries.remove(i);
        let Some(container) = entry.container.take() else {
            self.entries.insert(i, entry);
            return false;
        };
        let window = entry.id;
        self.entries.push(entry);
        self.drop_leaf(container, window);
        self.settle();
        true
    }

    /// Make the first window matching `pred` the focused one of its container. Returns false
    /// when there is no such window or it is in no container.
    pub fn set_container_focus(&mut self, pred: impl Fn(&W) -> bool) -> bool {
        let Some((container, window)) = self
            .entries
            .iter()
            .find(|e| pred(&e.window))
            .and_then(|e| e.container.map(|c| (c, e.id)))
        else {
            return false;
        };
        let Some(c) = self.containers.iter_mut().find(|c| c.id == container) else {
            return false;
        };
        let moved = c.focused != window && c.tabs.is_some();
        c.note_focus(window);
        // The shown tab is the topmost member.
        if moved {
            self.gather_members(container, false);
        }
        true
    }

    /// Show the members of a container as tabs (`Some`), or tile them by their tree again
    /// (`None`). A tabbed container shows its focused member, every member fills what the strip
    /// leaves, and the tree is kept as it was. With a strip already, only its shape changes.
    /// Returns false when there is no such container.
    pub fn set_container_tabs(&mut self, id: ContainerId, tabs: Option<Tabs>) -> bool {
        let Some(c) = self.containers.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        let toggled = c.tabs.is_some() != tabs.is_some();
        c.tabs = tabs;
        // Tiled again, every group is part of the tree again, as a subtree.
        if tabs.is_none() {
            c.graft_groups();
        }
        if toggled {
            self.gather_members(id, false);
        }
        true
    }

    /// Whether `entry` is a member of a tabbed container that is not showing it.
    pub fn inactive_tab(&self, entry: &Entry<W>) -> bool {
        entry
            .container
            .and_then(|id| self.container(id))
            .is_some_and(|c| c.tabs.is_some() && !c.same_tab(c.focused, entry.id))
    }

    /// Name a container, or take its name away. Returns false when there is no such container.
    pub fn set_container_name(&mut self, id: ContainerId, name: Option<String>) -> bool {
        match self.containers.iter_mut().find(|c| c.id == id) {
            Some(c) => {
                c.name = name;
                true
            }
            None => false,
        }
    }

    /// Maximize (`on`) or put back the member of a container matching `pred`. The maximized
    /// member fills the container's area ([`Desk::tile_container`]) and is the topmost of the
    /// members, the container and its tree stay as they are. Only one member is maximized at a
    /// time: maximizing another moves it. Putting back a member that is not maximized changes
    /// nothing. Fails, and changes nothing, when there is no such window or it is in no
    /// container.
    pub fn zoom_in_container(
        &mut self,
        pred: impl Fn(&W) -> bool,
        on: bool,
    ) -> Result<(), ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(container) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        let Some(c) = self.containers.iter_mut().find(|c| c.id == container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        if on {
            c.zoomed = Some(window);
        } else if c.zoomed == Some(window) {
            c.zoomed = None;
        }
        self.gather_members(container, false);
        Ok(())
    }

    /// Drag the `edge` of the member matching `pred` to `to` (a coordinate in the shared space)
    /// by moving the divider of its container's tree, see
    /// [`TileTree::resize`](crate::primitives::tile_tree::TileTree::resize): the window on the
    /// other side of the divider follows, and no half gets smaller than `min` px. Only the
    /// tree changes, [`Desk::tile_container`] lays it out. Returns the new ratio, or `None`
    /// when nothing moved: the edge is on the outer border of the container, or the container
    /// has not been laid out. Fails when there is no such window or it is in no container.
    pub fn resize_container(
        &mut self,
        pred: impl Fn(&W) -> bool,
        edge: Edge,
        to: i32,
        gap: i32,
        min: i32,
    ) -> Result<Option<f64>, ContainerError> {
        self.resize_container_with_mins(pred, edge, to, gap, min, &|_| (0, 0))
    }

    /// [`resize_container`](Self::resize_container) that also stops the divider where a member
    /// reaches the smallest size `mins` gives for its window, `(width, height)` with `0` for no
    /// limit, see [`TileTree::resize_with_mins`](crate::primitives::tile_tree::TileTree::resize_with_mins).
    pub fn resize_container_with_mins(
        &mut self,
        pred: impl Fn(&W) -> bool,
        edge: Edge,
        to: i32,
        gap: i32,
        min: i32,
        mins: &dyn Fn(&W) -> (i32, i32),
    ) -> Result<Option<f64>, ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(container) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        let entries = &self.entries;
        let Some(c) = self.containers.iter_mut().find(|c| c.id == container) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some(area) = c.area else {
            return Ok(None);
        };
        let of = |id: WindowId| {
            entries
                .iter()
                .find(|e| e.id == id)
                .map_or((0, 0), |e| mins(&e.window))
        };
        // In a tabbed container the windows of a group tab are tiled by the tree of the group,
        // in what the strip leaves of the area, so that is the tree whose divider moves. The
        // tree of the container only orders the tabs.
        if let Some(tabs) = c.tabs {
            if let Some(group) = c.groups.iter_mut().find(|g| g.tree.contains(window)) {
                let content = tab_strip::content_rect(area, tabs);
                return Ok(group
                    .tree
                    .resize_with_mins(window, edge, to, content, gap, min, &of));
            }
        }
        Ok(c.tree
            .resize_with_mins(window, edge, to, area, gap, min, &of))
    }

    /// The member of the container of the first window matching `pred` that follows it in
    /// tree order (`forward`) or precedes it, wrapping. The window itself when it is alone in
    /// its container. `None` when there is no such window or it is in no container.
    pub fn step_in_container(&self, pred: impl Fn(&W) -> bool, forward: bool) -> Option<&Entry<W>> {
        let entry = self.entries.iter().find(|e| pred(&e.window))?;
        let tree = &self.container(entry.container?)?.tree;
        let to = if forward {
            tree.next_leaf(entry.id)
        } else {
            tree.prev_leaf(entry.id)
        }?;
        self.find_by_id(to)
    }

    /// The containers on `workspace` (0-based), oldest first.
    pub fn containers_on(&self, workspace: usize) -> Vec<&Container> {
        self.containers
            .iter()
            .filter(|c| c.workspace == workspace)
            .collect()
    }

    /// The oldest container on `workspace` (0-based) with this name.
    pub fn container_named(&self, workspace: usize, name: &str) -> Option<ContainerId> {
        self.containers
            .iter()
            .find(|c| c.workspace == workspace && c.name.as_deref() == Some(name))
            .map(|c| c.id)
    }

    /// The oldest container on `workspace` (0-based) of monitor `output` with this name. With a
    /// workspace of its own per monitor, the same number is a different workspace on each.
    pub fn container_named_on(
        &self,
        workspace: usize,
        output: &str,
        name: &str,
    ) -> Option<ContainerId> {
        self.containers
            .iter()
            .find(|c| {
                c.workspace == workspace && c.output == output && c.name.as_deref() == Some(name)
            })
            .map(|c| c.id)
    }

    /// The oldest container on `workspace` (0-based) of monitor `output` that a new window can
    /// join: one that has been laid out and whose focused member is not fullscreen.
    pub fn container_for_new(&self, workspace: usize, output: &str) -> Option<ContainerId> {
        self.containers
            .iter()
            .find(|c| {
                c.workspace == workspace
                    && c.output == output
                    && c.area.is_some()
                    && !self
                        .find_by_id(c.focused)
                        .is_some_and(|e| e.mode == WindowMode::Fullscreen)
            })
            .map(|c| c.id)
    }

    /// Send a container, with all its windows, to `workspace`, on top of it. Returns false when
    /// there is no such container.
    pub fn move_container_to_workspace(&mut self, id: ContainerId, workspace: usize) -> bool {
        let Some(ci) = self.container_index(id) else {
            return false;
        };
        if let Some(c) = self.containers.get_mut(ci) {
            c.workspace = workspace;
        }
        self.sync_members(ci);
        self.gather_members(id, true);
        true
    }

    /// Lay a container's tree out in `area`, `gap` px between the windows (see
    /// [`TileTree::layout`](crate::primitives::tile_tree::TileTree::layout)), and put every
    /// member at the corner of its rectangle. Returns the rectangles in tree order so the
    /// caller can configure the windows to their size, empty when there is no such container.
    /// The maximized member, if there is one, gets `area` whole.
    pub fn tile_container(
        &mut self,
        id: ContainerId,
        area: Rect,
        gap: i32,
    ) -> Vec<(WindowId, Rect)> {
        let rects = self.container_rects(id, area, gap);
        if let Some(container) = self.containers.iter_mut().find(|c| c.id == id) {
            container.area = Some(area);
        }
        let places: Vec<(WindowId, Pos)> = rects
            .iter()
            .map(|(window, rect)| (*window, (rect.0, rect.1)))
            .collect();
        self.place_members(id, &places);
        rects
    }

    /// Put members of container `id` at `places`. A fullscreen one keeps the monitor, not its
    /// place in the tree, and one that has left the container stays where it is.
    pub fn place_members(&mut self, id: ContainerId, places: &[(WindowId, Pos)]) {
        for (window, pos) in places {
            let member = self
                .entries
                .iter_mut()
                .find(|e| e.id == *window && e.container == Some(id));
            if let Some(entry) = member.filter(|e| e.mode != WindowMode::Fullscreen) {
                entry.pos = *pos;
            }
        }
    }

    /// The rectangles [`Desk::tile_container`] would give, with every window left alone.
    pub fn container_rects(&self, id: ContainerId, area: Rect, gap: i32) -> Vec<(WindowId, Rect)> {
        let Some(container) = self.container(id) else {
            return Vec::new();
        };
        let mut rects = container.tree.layout(area, gap);
        if let Some(tabs) = container.tabs {
            // Every tab fills what the strip leaves, only the focused one is shown.
            let content = tab_strip::content_rect(area, tabs);
            for tile in &mut rects {
                tile.1 = content;
            }
            // The windows of a group share the room of their tab.
            for group in &container.groups {
                for (window, rect) in group.tree.layout(content, gap) {
                    if let Some(tile) = rects.iter_mut().find(|(w, _)| *w == window) {
                        tile.1 = rect;
                    }
                }
            }
        } else if let Some(zoomed) = container.zoomed {
            // The maximized member fills the area and covers the rest, which stay where the
            // tree put them.
            if let Some(tile) = rects.iter_mut().find(|(window, _)| *window == zoomed) {
                tile.1 = area;
            }
        }
        rects
    }

    fn container_index(&self, id: ContainerId) -> Option<usize> {
        self.containers.iter().position(|c| c.id == id)
    }

    fn reveal_members(&mut self, id: ContainerId) {
        for entry in &mut self.entries {
            if entry.container == Some(id) {
                entry.hidden = None;
            }
        }
    }

    /// Give every member of the container at `ci` the workspace and the monitor of the
    /// container. A hidden container that a shown window joined comes back.
    fn sync_members(&mut self, ci: usize) {
        let Some(c) = self.containers.get(ci) else {
            return;
        };
        let (id, workspace, output) = (c.id, c.workspace, c.output.clone());
        for entry in &mut self.entries {
            if entry.container == Some(id) {
                entry.workspace = workspace;
                entry.output = output.clone();
                // A container is on one workspace, so a member is not on all of them.
                entry.sticky = false;
            }
        }
        let shown = |e: &Entry<W>| e.container == Some(id) && e.hidden.is_none();
        if self.entries.iter().any(shown) {
            self.reveal_members(id);
        }
    }

    /// Put the members of a container next to each other in the stack, in tree order from the
    /// bottom up: on top of the stack with `top`, otherwise where the topmost member was.
    fn gather_members(&mut self, id: ContainerId, top: bool) {
        let Some(ci) = self.container_index(id) else {
            return;
        };
        let order = self
            .containers
            .get(ci)
            .map(|c| c.tree.leaves())
            .unwrap_or_default();
        let mut others = Vec::with_capacity(self.entries.len());
        let mut members = Vec::new();
        // How many other windows are below the topmost member.
        let mut at = 0;
        for entry in std::mem::take(&mut self.entries) {
            if entry.container == Some(id) {
                at = others.len();
                members.push(entry);
            } else {
                others.push(entry);
            }
        }
        // A maximized or fullscreen member is the topmost of them, it covers the others.
        let zoomed = self.containers.get(ci).and_then(Container::zoomed);
        // So is every window of the shown tab, when that is a group.
        let shown: Vec<WindowId> = self
            .containers
            .get(ci)
            .filter(|c| c.tabs.is_some())
            .map(|c| match c.group_of(c.focused) {
                Some(group) => group.tree.leaves(),
                None => vec![c.focused],
            })
            .unwrap_or_default();
        members.sort_by_key(|e| {
            (
                zoomed == Some(e.id) || shown.contains(&e.id) || e.mode == WindowMode::Fullscreen,
                order.iter().position(|w| *w == e.id).unwrap_or(usize::MAX),
            )
        });
        let at = if top { others.len() } else { at };
        let above = others.split_off(at);
        others.extend(members);
        others.extend(above);
        self.entries = others;
        self.settle();
    }

    /// `window` is no longer in the tree of `container`: take it out, and drop the container
    /// when it was the last one. The focus moves to a neighbour when it was on `window`.
    fn drop_leaf(&mut self, container: ContainerId, window: WindowId) {
        let Some(ci) = self.container_index(container) else {
            return;
        };
        let Some(c) = self.containers.get_mut(ci) else {
            return;
        };
        // A maximized member that goes takes the maximize with it: the others show again.
        if c.zoomed == Some(window) {
            c.zoomed = None;
        }
        // The focus stays in the group of the window that goes, when it has other windows.
        let group_focus = c.leave_group(window);
        match c.tree.remove(window) {
            Removal::Emptied => {
                self.containers.remove(ci);
            }
            Removal::Removed { focus } => {
                if c.focused == window {
                    c.note_focus(group_focus.unwrap_or(focus));
                }
            }
            Removal::NotFound => {}
        }
    }

    /// Make the tiling container `source` a tab of the tabbed container `target`, at place
    /// `index` of its strip (`0` first, the number of tabs or more last). The tree of `source`
    /// becomes a group: its windows stay tiled among themselves in the room of the tab, and
    /// become members of `target`, on its workspace and monitor. `source` is gone, and the
    /// new tab is the shown one, with the focus on the window `source` had focused. The caller
    /// lays `target` out again ([`Desk::tile_container`]).
    ///
    /// Fails, and changes nothing, when either container is missing, they are the same one,
    /// `source` is tabbed (only tiling goes into tabs) or `target` is not.
    pub fn absorb_container_as_tab(
        &mut self,
        source: ContainerId,
        target: ContainerId,
        index: usize,
    ) -> Result<(), ContainerError> {
        if source == target {
            return Err(ContainerError::SameContainer);
        }
        let Some(si) = self.container_index(source) else {
            return Err(ContainerError::NoSuchContainer);
        };
        match self.container(target) {
            None => return Err(ContainerError::NoSuchContainer),
            Some(c) if c.tabs.is_none() => return Err(ContainerError::NotTabbed),
            Some(_) => {}
        }
        if self.containers[si].tabs.is_some() {
            return Err(ContainerError::TabbedSource);
        }
        let source = self.containers.remove(si);
        self.adopt_tab(target, source.tree, source.focused, index)
    }

    /// Move the group tab of the window matching `pred` to the tabbed container `target`, at
    /// place `index` of its strip, the way [`Desk::absorb_container_as_tab`] does with a
    /// container. The container it leaves goes with its last window, and the caller lays both
    /// out again.
    ///
    /// Fails, and changes nothing, when there is no such window, it is in no container, its tab
    /// is one window (`NotAGroup`), `target` is missing, not tabbed or its own container.
    pub fn move_group_as_tab(
        &mut self,
        pred: impl Fn(&W) -> bool,
        target: ContainerId,
        index: usize,
    ) -> Result<(), ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(from) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        if from == target {
            return Err(ContainerError::SameContainer);
        }
        match self.container(target) {
            None => return Err(ContainerError::NoSuchContainer),
            Some(c) if c.tabs.is_none() => return Err(ContainerError::NotTabbed),
            Some(_) => {}
        }
        let Some(group) = self
            .container(from)
            .and_then(|c| c.group_of(window))
            .cloned()
        else {
            return Err(ContainerError::NotAGroup);
        };
        for leaf in group.tree.leaves() {
            self.detach_member(from, leaf);
        }
        self.adopt_tab(target, group.tree, group.focused, index)
    }

    /// Make the window matching `pred` a tab of its own in the tabbed container `target`, at
    /// place `index` of its strip (`0` first, the number of tabs or more last). The window can
    /// come out of a group of the same container (it leaves the group, which stays a tab if it
    /// has windows left), be a tab of it already (it moves in the strip), or come from another
    /// container, which closes up around it and goes with its last window. It becomes the
    /// focused window of `target`, so its tab is the shown one. The caller lays `target` out
    /// again ([`Desk::tile_container`]), and the container it left too when that is another one.
    ///
    /// Fails, and changes nothing, when there is no such window, it is in no container, or
    /// `target` is missing or not tabbed.
    pub fn move_member_as_tab(
        &mut self,
        pred: impl Fn(&W) -> bool,
        target: ContainerId,
        index: usize,
    ) -> Result<(), ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(from) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        let Some(c) = self.container(target) else {
            return Err(ContainerError::NoSuchContainer);
        };
        if c.tabs.is_none() {
            return Err(ContainerError::NotTabbed);
        }
        let mut index = index;
        if from == target {
            // Alone in its container, there is nowhere to move to.
            if c.tree.len() == 1 {
                return Ok(());
            }
            // A tab of its own goes from its place in the strip, the places behind it close up.
            if c.group_of(window).is_none() {
                if let Some(own) = c.tab_views().iter().position(|tab| tab.window == window) {
                    if own < index {
                        index -= 1;
                    }
                }
            }
        }
        self.detach_member(from, window);
        let Some(ti) = self.container_index(target) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some(c) = self.containers.get_mut(ti) else {
            return Err(ContainerError::NoSuchContainer);
        };
        // A group left with one window is a tab of one window.
        c.groups.retain(|group| group.tree.len() > 1);
        let Some((anchor, before)) = c.tab_anchor(index) else {
            return Err(ContainerError::NoSuchContainer);
        };
        if !c
            .tree
            .insert_beside(anchor, Axis::Horizontal, TileTree::new(window), before)
        {
            return Err(ContainerError::AlreadyInContainer);
        }
        c.note_focus(window);
        for entry in &mut self.entries {
            if entry.id == window {
                entry.container = Some(target);
                if from != target {
                    entry.mode = WindowMode::Floating;
                    entry.before_fullscreen = WindowMode::Floating;
                    entry.restore = None;
                }
            }
        }
        self.sync_members(ti);
        self.gather_members(target, false);
        Ok(())
    }

    /// Move the tab of the window matching `pred` to place `index` of the strip of its own
    /// tabbed container (`0` first, the number of tabs or more last), counted in the strip as it
    /// is now: the place before the tab at `index`. The tab can be a window or a group of tiled
    /// windows, which moves whole. Moving a tab to where it already is changes nothing, and so
    /// does a container with one tab. The caller lays the container out again
    /// ([`Desk::tile_container`]).
    ///
    /// Fails, and changes nothing, when there is no such window, it is in no container, or its
    /// container is not tabbed.
    pub fn move_tab(
        &mut self,
        pred: impl Fn(&W) -> bool,
        index: usize,
    ) -> Result<(), ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(from) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        let Some(c) = self.container(from) else {
            return Err(ContainerError::NoSuchContainer);
        };
        if c.tabs.is_none() {
            return Err(ContainerError::NotTabbed);
        }
        let Some(group) = c.group_of(window).cloned() else {
            // A tab of one window: it moves in the strip by itself.
            return self.move_member_as_tab(pred, from, index);
        };
        let views = c.tab_views();
        let Some(own) = views.iter().position(|tab| tab.window == group.focused) else {
            return Ok(());
        };
        // The places behind its own close up when it goes.
        let mut index = index.min(views.len());
        if own < index {
            index -= 1;
        }
        if views.len() < 2 || index == own {
            return Ok(());
        }
        for leaf in group.tree.leaves() {
            self.detach_member(from, leaf);
        }
        self.adopt_tab(from, group.tree, group.focused, index)
    }

    /// Take the group tab of the window matching `pred` out of its tabbed container and make it
    /// a tiling container of its own: the tree of the group is the tree of the new container,
    /// the focused window of the group is its focused one. It starts on the workspace and the
    /// monitor of the container it left, on top of the stack, and is not laid out yet: the
    /// caller puts it where it belongs ([`Desk::set_output_where`]) and lays it out
    /// ([`Desk::tile_container`]), and lays the container it left out again, which goes with
    /// its last window.
    ///
    /// Fails, and changes nothing, when there is no such window, it is in no container, or its
    /// tab is one window (`NotAGroup`).
    pub fn detach_group_as_container(
        &mut self,
        pred: impl Fn(&W) -> bool,
    ) -> Result<ContainerId, ContainerError> {
        let Some(entry) = self.entries.iter().find(|e| pred(&e.window)) else {
            return Err(ContainerError::NoSuchWindow);
        };
        let Some(from) = entry.container else {
            return Err(ContainerError::NotInContainer);
        };
        let window = entry.id;
        let Some(source) = self.container(from) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some(group) = source.group_of(window).cloned() else {
            return Err(ContainerError::NotAGroup);
        };
        let (workspace, output) = (source.workspace, source.output.clone());
        let leaves = group.tree.leaves();
        for leaf in &leaves {
            self.detach_member(from, *leaf);
        }
        let id = ContainerId(self.next_container);
        self.next_container += 1;
        for entry in &mut self.entries {
            if leaves.contains(&entry.id) {
                entry.container = Some(id);
            }
        }
        self.containers.push(Container {
            id,
            name: None,
            tree: group.tree,
            focused: group.focused,
            workspace,
            output,
            background: None,
            area: None,
            zoomed: None,
            tabs: None,
            groups: Vec::new(),
        });
        let ci = self.containers.len() - 1;
        self.sync_members(ci);
        self.gather_members(id, true);
        Ok(id)
    }

    /// Put `tree` in the tabbed container `target` as a group at place `index` of its strip,
    /// its windows (members of no container, or of one that is already without them) become
    /// members of `target`, and `focused` is the focused window of the container.
    fn adopt_tab(
        &mut self,
        target: ContainerId,
        tree: TileTree<WindowId>,
        focused: WindowId,
        index: usize,
    ) -> Result<(), ContainerError> {
        let Some(ti) = self.container_index(target) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some(c) = self.containers.get_mut(ti) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let Some((anchor, before)) = c.tab_anchor(index) else {
            return Err(ContainerError::NoSuchContainer);
        };
        let leaves = tree.leaves();
        if !c
            .tree
            .insert_beside(anchor, Axis::Horizontal, tree.clone(), before)
        {
            return Err(ContainerError::AlreadyInContainer);
        }
        c.groups.push(Group { tree, focused });
        c.note_focus(focused);
        for entry in &mut self.entries {
            if leaves.contains(&entry.id) {
                entry.container = Some(target);
            }
        }
        self.sync_members(ti);
        self.gather_members(target, false);
        Ok(())
    }
}

/// Move `moved` to the place of `target` in `tree`, or beside it with `beside`, the way
/// [`Desk::move_member`] does in the tree of a container.
fn place_in_tree(
    tree: &mut TileTree<WindowId>,
    moved: WindowId,
    target: WindowId,
    beside: Option<Side>,
) {
    match beside {
        None => {
            tree.swap_leaves(moved, target);
        }
        Some(side) => {
            let before = tree.clone();
            tree.remove(moved);
            if tree.split(target, axis_for(side), moved).is_err() {
                *tree = before;
                return;
            }
            if snapped_is_first(side) {
                tree.swap_leaves(target, moved);
            }
        }
    }
}
