//! A fullscreen or minimized window out of its container, and its way back.
//!
//! A member that goes fullscreen or is minimized leaves its container, so the others stay usable.
//! The desk remembers where it was, and the window goes back there afterwards.

use super::*;
use crate::primitives::tile_tree::Slot;

/// Where a fullscreen window was in its container.
#[derive(Clone, Debug)]
pub struct Parked {
    /// The container with the window still in it. Started again from this when it is gone.
    was: Container,
    slot: Slot<WindowId>,
    /// Its place in the group of its tab, when it was in one.
    group: Option<Slot<WindowId>>,
}

/// A container as it is with its fullscreen windows back in it.
pub struct WholeContainer {
    pub id: ContainerId,
    pub name: Option<String>,
    pub tabbed: bool,
    pub tree: TileTree<WindowId>,
}

impl Container {
    /// Put `window` where `parked` says, or at the end when nothing it was next to is left.
    fn take_back(&mut self, window: WindowId, parked: &Parked) {
        // In another container (its own became a tab there) the tree it was in is a group now.
        let group = match &parked.group {
            None if self.id != parked.was.id => Some(&parked.slot),
            group => group.as_ref(),
        };
        if let (Some(slot), true) = (group, self.tabs.is_some()) {
            let known = |g: &&mut Group| g.tree.leaves().into_iter().any(|w| slot.knows(w));
            if let Some(group) = self.groups.iter_mut().find(known) {
                group.tree.put_back(window, slot);
            }
        }
        if self.tree.put_back(window, &parked.slot) {
            return;
        }
        if let Some(last) = self.tree.leaves().last() {
            let _ = self.tree.split(*last, Axis::Horizontal, window);
        }
    }
}

impl<W> Desk<W> {
    /// The first window matching `pred` goes fullscreen: take it out of its container and
    /// remember its place there. Returns the container, `None` for a window in none.
    pub fn park_where(&mut self, pred: impl Fn(&W) -> bool) -> Option<ContainerId> {
        let entry = self.entries.iter().find(|e| pred(&e.window))?;
        let (window, above) = (entry.id, self.above_of(entry));
        let mut was = self.container(entry.container?)?.clone();
        // The ones that are away already count as neighbours, any of them may be back first.
        for other in &self.entries {
            if let Some(parked) = other.parked.as_ref().filter(|p| p.was.id == was.id) {
                was.take_back(other.id, parked);
            }
        }
        let parked = Parked {
            slot: was.tree.slot(window)?,
            group: was.group_of(window).and_then(|g| g.tree.slot(window)),
            was,
        };
        let id = parked.was.id;
        self.leave_container(|w| pred(w));
        let entry = self.entries.iter_mut().find(|e| e.id == window)?;
        entry.parked = Some(Box::new(parked));
        // The container was always on top as a whole, the window still is.
        entry.above = above;
        self.settle();
        Some(id)
    }

    /// Whether the first window matching `pred` is out of its container while fullscreen.
    pub fn is_parked(&self, pred: impl Fn(&W) -> bool) -> bool {
        self.find_by(pred).is_some_and(|e| e.parked.is_some())
    }

    /// The first window matching `pred` left fullscreen: put it back in its container, where it
    /// was. With `focused` it is the focused member and the container goes on top. Returns the
    /// container, to be laid out again.
    ///
    /// `None`, and the window is on its own from now on, when it was in no container, or the
    /// user moved it or the container to another workspace or monitor, hid it or made it sticky.
    pub fn unpark_where(
        &mut self,
        pred: impl Fn(&W) -> bool,
        focused: bool,
    ) -> Option<ContainerId> {
        let entry = self.entries.iter_mut().find(|e| pred(&e.window))?;
        let parked = entry.parked.take()?;
        if entry.hidden.is_some() || entry.scratch || entry.sticky {
            return None;
        }
        let (window, workspace, output) = (entry.id, entry.workspace, entry.output.clone());
        let ci = self.container_index(parked.was.id).or_else(|| {
            let known = |c: &Container| c.tree.leaves().iter().any(|w| parked.slot.knows(*w));
            self.containers.iter().position(known)
        });
        let ci = match ci {
            Some(ci) => {
                let c = self.containers.get_mut(ci)?;
                if c.workspace != workspace || c.output != output {
                    return None;
                }
                c.take_back(window, &parked);
                if c.zoomed.is_some() {
                    c.zoomed = Some(window);
                }
                ci
            }
            None => {
                if parked.was.workspace != workspace || parked.was.output != output {
                    return None;
                }
                self.containers.push(Container {
                    tree: TileTree::new(window),
                    focused: window,
                    zoomed: None,
                    groups: Vec::new(),
                    ..parked.was
                });
                self.containers.len() - 1
            }
        };
        let c = self.containers.get_mut(ci)?;
        let id = c.id;
        if focused {
            c.note_focus(window);
        }
        let entry = self.entries.iter_mut().find(|e| e.id == window)?;
        entry.container = Some(id);
        entry.mode = WindowMode::Floating;
        entry.before_fullscreen = WindowMode::Floating;
        entry.restore = None;
        self.sync_members(ci);
        self.gather_members(id, focused);
        Some(id)
    }

    /// Container `id` is taken apart: its fullscreen windows have no place to go back to, and
    /// leave fullscreen maximized as the others are now.
    pub fn forget_parked(&mut self, id: ContainerId) {
        for entry in &mut self.entries {
            if entry.parked.as_ref().is_some_and(|p| p.was.id == id) {
                entry.parked = None;
                entry.before_fullscreen = WindowMode::Maximized;
            }
        }
    }

    /// Every container with its fullscreen windows back in it, for what is saved.
    pub fn whole_containers(&self) -> Vec<WholeContainer> {
        let mut out: Vec<Container> = self.containers.clone();
        for entry in &self.entries {
            let Some(parked) = entry.parked.as_ref() else {
                continue;
            };
            match out.iter_mut().find(|c| c.id == parked.was.id) {
                Some(c) => c.take_back(entry.id, parked),
                None => out.push(Container {
                    tree: TileTree::new(entry.id),
                    ..parked.was.clone()
                }),
            }
        }
        out.into_iter()
            .map(|c| WholeContainer {
                id: c.id,
                tabbed: c.tabs.is_some(),
                name: c.name,
                tree: c.tree,
            })
            .collect()
    }
}
