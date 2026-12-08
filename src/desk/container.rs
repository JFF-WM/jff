//! A tiling container: a group of windows that tile among themselves on one workspace of one
//! monitor.
//!
//! No Smithay/Wayland types in here, like the rest of the desk. A container is not a workspace:
//! it is one object that sits on a workspace, next to the floating windows and the other
//! containers there.
//!
//! A [`Container`] cannot be built or changed from outside the desk: [`Desk`](super::Desk)
//! keeps it in step with its windows (the workspace and the monitor of every member, the order
//! of the members in the stack), and what is written here is read through the getters.

use crate::primitives::tab_strip::{self, Tabs};
use crate::primitives::tile_tree::{Rect, TileTree};

/// Names a window of a [`Desk`](super::Desk) for as long as the desk has it. The layout tree
/// holds these, because it needs a handle that is `Copy` and the desk's own `W` need not be.
/// The desk hands one out for every window it adds and never uses a number twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub(super) u64);

impl WindowId {
    /// The number behind the id, for output (IPC) and logs.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Names a [`Container`] of a [`Desk`](super::Desk). Unique for as long as the desk lives, a
/// number is not reused after its container is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContainerId(pub(super) u64);

impl ContainerId {
    /// The number behind the id, for output (IPC) and logs.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Why a container operation of the desk did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerError {
    /// There is no container with that id (it may be gone: the last window leaves, it goes).
    NoSuchContainer,
    /// No window of the desk matches.
    NoSuchWindow,
    /// Both windows asked about are the same one.
    SameWindow,
    /// The window is not a member of the container it was asked about.
    NotInContainer,
    /// The window is a member of a container already (this one or another), a window is in at
    /// most one.
    AlreadyInContainer,
    /// The container is not shown as tabs, so it has no tab to put something in.
    NotTabbed,
    /// The container is shown as tabs, and only a tiling container becomes a tab.
    TabbedSource,
    /// Both containers asked about are the same one.
    SameContainer,
    /// The tab of the window is a single window, not a group of tiled ones.
    NotAGroup,
}

/// What `Desk::apply_container_layout` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutApplied {
    /// Slots in the saved layout.
    pub slots: usize,
    /// Slots left empty and closed up.
    pub empty: usize,
    /// Windows with no slot, split off the last one.
    pub extra: usize,
}

/// A tab of a tabbed container that holds several windows tiled by a tree of their own, in the
/// room the tab leaves. Its windows are members of the container like any other, and leaves of
/// its tree too, in the same order.
#[derive(Clone, Debug)]
pub struct Group {
    pub(super) tree: TileTree<WindowId>,
    pub(super) focused: WindowId,
}

impl Group {
    /// The layout of the windows of the tab.
    pub fn tree(&self) -> &TileTree<WindowId> {
        &self.tree
    }

    /// The window of the tab that has the focus inside it, the one a new window is split off.
    pub fn focused(&self) -> WindowId {
        self.focused
    }
}

/// One tab of a tabbed container, as the strip shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabView {
    /// The window the tab stands for: the window itself, or the focused one of its group. A
    /// click on the tab gives it the focus, and it names the tab.
    pub window: WindowId,
    /// How many windows the tab shows at once, `1` unless it is a group.
    pub count: usize,
    /// Whether the tab is the shown one.
    pub active: bool,
}

/// A group of windows tiled by a tree, on one workspace of one monitor.
///
/// It always has at least one window: the desk removes it with its last one. `focused` is
/// always one of them.
#[derive(Clone, Debug)]
pub struct Container {
    pub(super) id: ContainerId,
    pub(super) name: Option<String>,
    pub(super) tree: TileTree<WindowId>,
    pub(super) focused: WindowId,
    pub(super) workspace: usize,
    pub(super) output: String,
    pub(super) background: Option<String>,
    pub(super) area: Option<Rect>,
    pub(super) zoomed: Option<WindowId>,
    pub(super) tabs: Option<Tabs>,
    /// The tabs that tile several windows. Only a tabbed container has them, and every window
    /// of one is a leaf of `tree` as well.
    pub(super) groups: Vec<Group>,
}

impl Container {
    pub fn id(&self) -> ContainerId {
        self.id
    }

    /// The name the user gave it, if any.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The layout of its windows: the shape, the ratios, the order of the leaves.
    pub fn tree(&self) -> &TileTree<WindowId> {
        &self.tree
    }

    /// The window that has the focus inside the container, the one a new window is split off.
    pub fn focused(&self) -> WindowId {
        self.focused
    }

    /// The workspace it sits on (0-based), the same as that of every window in it.
    pub fn workspace(&self) -> usize {
        self.workspace
    }

    /// The monitor it sits on, by name (empty: none yet), the same as that of every window in
    /// it.
    pub fn output(&self) -> &str {
        &self.output
    }

    /// A wallpaper for the container, as a path. Always `None` for now: the field is here so
    /// that giving containers a background later is a fill-in and not a refactor.
    pub fn background(&self) -> Option<&str> {
        self.background.as_deref()
    }

    /// The rectangle the container was last laid out in, border not included. `None` until it
    /// is laid out ([`Desk::tile_container`](super::Desk::tile_container)).
    pub fn area(&self) -> Option<Rect> {
        self.area
    }

    /// The member that is maximized: it fills [`Container::area`] and covers the others, which
    /// keep their places in the tree. `None` when the container is laid out by its tree alone.
    /// In a tabbed container it is always the focused member.
    pub fn zoomed(&self) -> Option<WindowId> {
        if self.tabs.is_some() {
            Some(self.focused)
        } else {
            self.zoomed
        }
    }

    /// The member the user maximized. Not the shown tab of a tabbed container: that one only
    /// fills what the strip leaves.
    pub fn maximized(&self) -> Option<WindowId> {
        self.zoomed
    }

    /// The strip of a tabbed container, `None` when the container is tiled by its tree.
    pub fn tabs(&self) -> Option<Tabs> {
        self.tabs
    }

    /// The tabs of the container that tile several windows, empty when every tab is one window.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// The group that holds `window`, if its tab is a group.
    pub fn group_of(&self, window: WindowId) -> Option<&Group> {
        self.groups.iter().find(|g| g.tree.contains(window))
    }

    /// The tabs in the order of the strip: a window that is in no group is a tab, and so is a
    /// group, at the place of its first window in tree order. A container that is not tabbed
    /// has none.
    pub fn tab_views(&self) -> Vec<TabView> {
        if self.tabs.is_none() {
            return Vec::new();
        }
        let mut seen: Vec<usize> = Vec::new();
        let mut out = Vec::new();
        for window in self.tree.leaves() {
            match self.groups.iter().position(|g| g.tree.contains(window)) {
                Some(i) => {
                    if seen.contains(&i) {
                        continue;
                    }
                    seen.push(i);
                    let group = &self.groups[i];
                    out.push(TabView {
                        window: group.focused,
                        count: group.tree.len(),
                        active: group.tree.contains(self.focused),
                    });
                }
                None => out.push(TabView {
                    window,
                    count: 1,
                    active: window == self.focused,
                }),
            }
        }
        out
    }

    /// The window to split a new tab off, with where: the first window of tab `index`, in front
    /// of it (`true`), or the last window of the container, behind it, for an `index` past the
    /// last tab. `None` for a container with no window.
    pub(super) fn tab_anchor(&self, index: usize) -> Option<(WindowId, bool)> {
        let mut firsts: Vec<WindowId> = Vec::new();
        let mut seen: Vec<usize> = Vec::new();
        for window in self.tree.leaves() {
            match self.groups.iter().position(|g| g.tree.contains(window)) {
                Some(i) if seen.contains(&i) => {}
                Some(i) => {
                    seen.push(i);
                    firsts.push(window);
                }
                None => firsts.push(window),
            }
        }
        match firsts.get(index) {
            Some(first) => Some((*first, true)),
            None => self.tree.leaves().last().map(|last| (*last, false)),
        }
    }

    /// Whether `a` and `b` are in the same tab: the same window, or the same group.
    pub(super) fn same_tab(&self, a: WindowId, b: WindowId) -> bool {
        a == b || self.group_of(a).is_some_and(|g| g.tree.contains(b))
    }

    /// Whether the tab of `window` is on show: a tabbed container shows the tab of its focused
    /// window, a tiled one shows everything but what a maximized member covers.
    pub fn shows(&self, window: WindowId) -> bool {
        if self.tabs.is_some() {
            self.same_tab(window, self.focused)
        } else {
            self.zoomed.map_or(true, |z| z == window)
        }
    }

    /// Whether a window can be moved to the place of another without leaving its tab: they are
    /// in the same group, or neither is in one.
    pub(super) fn same_kind_of_tab(&self, a: WindowId, b: WindowId) -> bool {
        let of = |w: WindowId| self.groups.iter().position(|g| g.tree.contains(w));
        of(a) == of(b)
    }

    /// Give the focus inside the container to `window`, and inside its group if it is in one.
    pub(super) fn note_focus(&mut self, window: WindowId) {
        self.focused = window;
        if let Some(group) = self.groups.iter_mut().find(|g| g.tree.contains(window)) {
            group.focused = window;
        }
    }

    /// The rectangles of the windows of the shown tab when it is a group, laid out in what the
    /// strip leaves of the area with `gap` px between them. `None` when the container is not
    /// tabbed, has not been laid out, or the shown tab is one window.
    pub(super) fn group_layout(&self, gap: i32) -> Option<Vec<(WindowId, Rect)>> {
        let (tabs, area) = (self.tabs?, self.area?);
        let group = self.group_of(self.focused)?;
        Some(group.tree.layout(tab_strip::content_rect(area, tabs), gap))
    }

    /// Take `window` out of its group, the group goes with its last window. Returns the window
    /// of the group that has the focus inside it now, `None` when there is none.
    pub(super) fn leave_group(&mut self, window: WindowId) -> Option<WindowId> {
        use crate::primitives::tile_tree::Removal;
        let i = self.groups.iter().position(|g| g.tree.contains(window))?;
        match self.groups[i].tree.remove(window) {
            Removal::Emptied => {
                self.groups.remove(i);
                None
            }
            Removal::Removed { focus } => {
                let group = &mut self.groups[i];
                if group.focused == window {
                    group.focused = focus;
                }
                Some(group.focused)
            }
            Removal::NotFound => None,
        }
    }

    /// Turn every group back into part of the tree: the first window of a group is replaced by
    /// the tree of the group, the others leave the tree where they were.
    pub(super) fn graft_groups(&mut self) {
        for group in std::mem::take(&mut self.groups) {
            let windows = group.tree.leaves();
            let Some((anchor, rest)) = windows.split_first() else {
                continue;
            };
            for window in rest {
                self.tree.remove(*window);
            }
            self.tree.replace_leaf(*anchor, group.tree);
        }
    }
}
