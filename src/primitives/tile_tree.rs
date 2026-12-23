//! The layout tree of a tiling container, no Smithay/Wayland types, so it can be unit-tested on
//! its own.
//!
//! A container tiles its windows with a binary tree. A leaf is one window: `W` is whatever
//! handle the caller uses for it, the tree never looks inside. A split cuts its rectangle in
//! two along an axis, `ratio` of the room going to the first child, with `gap` px between the
//! halves. The first child is the left or the top half.
//!
//! The tree knows nothing about monitors, workspaces or focus. The caller passes the rectangle
//! in and gets rectangles out. All sizes are whole pixels, and nothing here panics on odd
//! input: a rectangle with no room gives leaves with no size, never a negative one.

/// `(x, y, width, height)`, the same shape as `layout::Rect`. Declared again here so that this
/// module depends on nothing.
pub type Rect = (i32, i32, i32, i32);

/// The ratio a new split starts with.
pub const DEFAULT_RATIO: f64 = 0.5;

/// The direction a split lays its two children out in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Side by side: the first child is on the left, the divider is a vertical line.
    Horizontal,
    /// One above the other: the first child is on top, the divider is a horizontal line.
    Vertical,
}

/// The edge of a leaf the user is dragging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    /// The axis of the split this edge can move.
    fn axis(self) -> Axis {
        match self {
            Edge::Left | Edge::Right => Axis::Horizontal,
            Edge::Top | Edge::Bottom => Axis::Vertical,
        }
    }

    /// Whether this is the right or bottom edge, the one next to the second half.
    fn is_far(self) -> bool {
        matches!(self, Edge::Right | Edge::Bottom)
    }
}

/// One node of the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Node<W> {
    Leaf(W),
    Split {
        axis: Axis,
        /// Share of the room (the gap not counted) the first child gets, in `0.0..=1.0`.
        ratio: f64,
        first: Box<Node<W>>,
        second: Box<Node<W>>,
    },
}

/// Why [`TileTree::split`] did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitError {
    /// The leaf to split is not in the tree.
    NoSuchLeaf,
    /// The new window is already a leaf of the tree.
    Duplicate,
}

/// What [`TileTree::remove`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal<W> {
    /// The window is not in the tree, which is unchanged.
    NotFound,
    /// The window was the last one, the tree is empty now.
    Emptied,
    /// The window is gone and its parent split collapsed. `focus` is the leaf nearest to where
    /// it was in tree order: the first leaf of the sibling if the window was the first child,
    /// the last leaf of the sibling if it was the second.
    Removed { focus: W },
}

/// The place of a leaf in a tree, to put it back there after it was taken out: every split
/// around it, the nearest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot<W> {
    splits: Vec<SlotSplit<W>>,
}

#[derive(Clone, Debug, PartialEq)]
struct SlotSplit<W> {
    axis: Axis,
    ratio: f64,
    /// The leaf was in the first half.
    first: bool,
    /// The leaves of the other half.
    others: Vec<W>,
}

impl<W: Copy + Eq> Slot<W> {
    /// Whether `window` was in the tree next to the leaf.
    pub fn knows(&self, window: W) -> bool {
        self.splits.iter().any(|s| s.others.contains(&window))
    }
}

/// A tree of splits, empty only after its last leaf was removed.
#[derive(Clone, Debug, PartialEq)]
pub struct TileTree<W> {
    root: Option<Node<W>>,
}

impl<W: Copy + Eq> TileTree<W> {
    /// A tree with `window` as its only leaf.
    pub fn new(window: W) -> Self {
        Self {
            root: Some(Node::Leaf(window)),
        }
    }

    /// A tree that is `root`. The caller makes sure no window is a leaf twice.
    pub fn from_root(root: Node<W>) -> Self {
        Self { root: Some(root) }
    }

    /// The root of the tree, `None` when it is empty. For callers that need its shape.
    pub fn root(&self) -> Option<&Node<W>> {
        self.root.as_ref()
    }

    /// Whether the last leaf is gone.
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// How many leaves the tree has.
    pub fn len(&self) -> usize {
        self.leaves().len()
    }

    pub fn contains(&self, window: W) -> bool {
        self.root
            .as_ref()
            .is_some_and(|root| node_contains(root, window))
    }

    /// Every leaf in tree order: the first child before the second, depth first.
    pub fn leaves(&self) -> Vec<W> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            collect_leaves(root, &mut out);
        }
        out
    }

    /// The rectangle of every leaf, in tree order, when the tree fills `area`.
    ///
    /// A split of length `len` along its axis keeps `gap` px (at most `len`, never negative)
    /// between its children and shares the rest: the first child gets `ratio` of it, rounded
    /// to a whole pixel, the second child the remainder. So the leaves and the gaps add up to
    /// `area` exactly, with nothing lost and nothing counted twice. There is no gap along the
    /// outer edge of `area`.
    pub fn layout(&self, area: Rect, gap: i32) -> Vec<(W, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            collect_rects(root, area, gap, &mut out);
        }
        out
    }

    /// Split the leaf `focused` along `axis`. It stays the first half, `new` is the second,
    /// and the two share the room equally.
    pub fn split(&mut self, focused: W, axis: Axis, new: W) -> Result<(), SplitError> {
        if !self.contains(focused) {
            return Err(SplitError::NoSuchLeaf);
        }
        if self.contains(new) {
            return Err(SplitError::Duplicate);
        }
        let root = self.root.as_mut().ok_or(SplitError::NoSuchLeaf)?;
        if split_leaf(root, focused, axis, new) {
            Ok(())
        } else {
            Err(SplitError::NoSuchLeaf)
        }
    }

    /// Replace the leaf `leaf` with the whole of `with`, shape and ratios kept. Returns false,
    /// and changes nothing, when `leaf` is not in the tree, `with` is empty, or they share a
    /// window other than `leaf`.
    pub fn replace_leaf(&mut self, leaf: W, with: TileTree<W>) -> bool {
        let Some(sub) = with.root else {
            return false;
        };
        if !self.contains(leaf) || with_clash(self, &sub, leaf) {
            return false;
        }
        let Some(root) = self.root.as_mut() else {
            return false;
        };
        let mut build = Some(move |_: W| sub);
        rebuild_leaf(root, leaf, &mut build)
    }

    /// Put the whole of `other` beside the leaf `anchor`: a split along `axis` holding both,
    /// `other` first with `before`. The two share the room equally. Returns false, and changes
    /// nothing, when `anchor` is not in the tree, `other` is empty, or they share a window.
    pub fn insert_beside(
        &mut self,
        anchor: W,
        axis: Axis,
        other: TileTree<W>,
        before: bool,
    ) -> bool {
        let Some(sub) = other.root else {
            return false;
        };
        if !self.contains(anchor) || with_clash(self, &sub, anchor) || node_contains(&sub, anchor) {
            return false;
        }
        let Some(root) = self.root.as_mut() else {
            return false;
        };
        let mut build = Some(move |at: W| {
            let (first, second) = if before {
                (sub, Node::Leaf(at))
            } else {
                (Node::Leaf(at), sub)
            };
            Node::Split {
                axis,
                ratio: DEFAULT_RATIO,
                first: Box::new(first),
                second: Box::new(second),
            }
        });
        rebuild_leaf(root, anchor, &mut build)
    }

    /// Take `window` out. Its parent split goes away too, the sibling takes the parent's place
    /// with its own splits and ratios untouched.
    pub fn remove(&mut self, window: W) -> Removal<W> {
        let Some(root) = self.root.take() else {
            return Removal::NotFound;
        };
        let (rest, near) = remove_node(root, window);
        self.root = rest;
        match (&self.root, near) {
            (None, _) => Removal::Emptied,
            (Some(_), Some(focus)) => Removal::Removed { focus },
            (Some(_), None) => Removal::NotFound,
        }
    }

    /// Where `window` is, `None` when it is not in the tree.
    pub fn slot(&self, window: W) -> Option<Slot<W>> {
        let mut splits = Vec::new();
        slot_in(self.root.as_ref()?, window, &mut splits).then_some(Slot { splits })
    }

    /// Put `window` back at `slot`: beside what is left of the half it shared a split with, on
    /// the same side and with the same ratio. When that half is gone the next split around it
    /// counts. Returns false, and changes nothing, when nothing of the slot is left or
    /// `window` is in the tree.
    pub fn put_back(&mut self, window: W, slot: &Slot<W>) -> bool {
        if self.contains(window) {
            return false;
        }
        for split in &slot.splits {
            let left: Vec<W> = split
                .others
                .iter()
                .copied()
                .filter(|w| self.contains(*w))
                .collect();
            if left.is_empty() {
                continue;
            }
            let Some(root) = self.root.take() else {
                return false;
            };
            self.root = Some(split_around(root, &left, window, split));
            return true;
        }
        false
    }

    /// Drag the `edge` of `leaf` to the coordinate `to` (x for the left and right edges, y for
    /// the top and bottom ones), in the same space as `area`. `area` and `gap` are what
    /// [`layout`](Self::layout) was given, they say how long the split is.
    ///
    /// The edge moves the divider of the nearest split around `leaf` that has `leaf` on that
    /// side of it: the right edge of a leaf in the first half, the left edge of a leaf in the
    /// second half, and the same for top and bottom. Neither half ends up smaller than `min`
    /// px, so a drag far past the other side stops there. Where the split is too short for two
    /// halves of `min` px, the ratio goes back to [`DEFAULT_RATIO`].
    ///
    /// The ratio is worked out from `to` alone, not from the old ratio, so a drag that sends
    /// the same position twice gives the same result, and rounding cannot build up.
    ///
    /// Returns the new ratio, or `None` when nothing moved: `leaf` is not in the tree, or the
    /// edge is on the outer border of the container.
    pub fn resize(
        &mut self,
        leaf: W,
        edge: Edge,
        to: i32,
        area: Rect,
        gap: i32,
        min: i32,
    ) -> Option<f64> {
        self.resize_with_mins(leaf, edge, to, area, gap, min, &|_| (0, 0))
    }

    /// [`resize`](Self::resize) that also keeps every leaf at least as big as `mins` says: the
    /// `(width, height)` a window cannot be made smaller than, `0` for no limit. A half holding
    /// several leaves needs room for all of them: the sum of their minimums along the axis of
    /// the splits between them, the largest one across it. The divider stops where a half
    /// reaches its minimum, as it does at `min`, whichever is larger.
    ///
    /// When the two halves cannot both have their minimum, the divider does not move: the ratio
    /// is returned as it was.
    #[allow(clippy::too_many_arguments)]
    pub fn resize_with_mins(
        &mut self,
        leaf: W,
        edge: Edge,
        to: i32,
        area: Rect,
        gap: i32,
        min: i32,
        mins: &dyn Fn(W) -> (i32, i32),
    ) -> Option<f64> {
        resize_node(self.root.as_mut()?, leaf, edge, to, area, gap, min, mins)
    }

    /// Exchange the places of the leaves `a` and `b`: each takes the rectangle the other had.
    /// The shape and the ratios stay. Returns false, and changes nothing, when either is not in
    /// the tree or they are the same one.
    pub fn swap_leaves(&mut self, a: W, b: W) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        if let Some(root) = self.root.as_mut() {
            swap_in(root, a, b);
        }
        true
    }

    /// The leaf after `from` in tree order, the first one after the last. `None` if `from` is
    /// not in the tree.
    pub fn next_leaf(&self, from: W) -> Option<W> {
        self.step(from, true)
    }

    /// The leaf before `from` in tree order, the last one before the first. `None` if `from`
    /// is not in the tree.
    pub fn prev_leaf(&self, from: W) -> Option<W> {
        self.step(from, false)
    }

    fn step(&self, from: W, forward: bool) -> Option<W> {
        let leaves = self.leaves();
        let at = leaves.iter().position(|w| *w == from)?;
        let n = leaves.len();
        let to = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        leaves.get(to).copied()
    }
}

/// The share of `avail` px the first child gets. `ratio` is trusted only so far as to stay in
/// `0.0..=1.0`.
fn first_len(ratio: f64, avail: i32) -> i32 {
    let ratio = if ratio.is_nan() {
        DEFAULT_RATIO
    } else {
        ratio.clamp(0.0, 1.0)
    };
    ((ratio * f64::from(avail)).round() as i32).clamp(0, avail)
}

/// The rectangles of the two children of a split that fills `rect`.
fn split_rect(rect: Rect, axis: Axis, ratio: f64, gap: i32) -> (Rect, Rect) {
    let (x, y) = (rect.0, rect.1);
    let (w, h) = (rect.2.max(0), rect.3.max(0));
    let len = match axis {
        Axis::Horizontal => w,
        Axis::Vertical => h,
    };
    let gap = gap.clamp(0, len);
    let first = first_len(ratio, len - gap);
    let second = len - gap - first;
    match axis {
        Axis::Horizontal => ((x, y, first, h), (x + first + gap, y, second, h)),
        Axis::Vertical => ((x, y, w, first), (x, y + first + gap, w, second)),
    }
}

fn collect_leaves<W: Copy>(node: &Node<W>, out: &mut Vec<W>) {
    match node {
        Node::Leaf(w) => out.push(*w),
        Node::Split { first, second, .. } => {
            collect_leaves(first, out);
            collect_leaves(second, out);
        }
    }
}

fn collect_rects<W: Copy>(node: &Node<W>, rect: Rect, gap: i32, out: &mut Vec<(W, Rect)>) {
    match node {
        Node::Leaf(w) => out.push((*w, (rect.0, rect.1, rect.2.max(0), rect.3.max(0)))),
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (a, b) = split_rect(rect, *axis, *ratio, gap);
            collect_rects(first, a, gap, out);
            collect_rects(second, b, gap, out);
        }
    }
}

fn node_contains<W: Copy + Eq>(node: &Node<W>, target: W) -> bool {
    match node {
        Node::Leaf(w) => *w == target,
        Node::Split { first, second, .. } => {
            node_contains(first, target) || node_contains(second, target)
        }
    }
}

/// Collect the splits around `target` under `node`, the nearest first. Whether it was found.
fn slot_in<W: Copy + Eq>(node: &Node<W>, target: W, out: &mut Vec<SlotSplit<W>>) -> bool {
    let (axis, ratio, a, b) = match node {
        Node::Leaf(w) => return *w == target,
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => (*axis, *ratio, first, second),
    };
    let first = slot_in(a, target, out);
    if !first && !slot_in(b, target, out) {
        return false;
    }
    let mut others = Vec::new();
    collect_leaves(if first { b } else { a }, &mut others);
    out.push(SlotSplit {
        axis,
        ratio,
        first,
        others,
    });
    true
}

/// `node` with `window` split off the smallest part that holds all of `near`, as `at` says.
fn split_around<W: Copy + Eq>(node: Node<W>, near: &[W], window: W, at: &SlotSplit<W>) -> Node<W> {
    let holds = |node: &Node<W>| near.iter().all(|w| node_contains(node, *w));
    match node {
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } if holds(&first) => Node::Split {
            axis,
            ratio,
            first: Box::new(split_around(*first, near, window, at)),
            second,
        },
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } if holds(&second) => Node::Split {
            axis,
            ratio,
            first,
            second: Box::new(split_around(*second, near, window, at)),
        },
        node => {
            let leaf = Box::new(Node::Leaf(window));
            let node = Box::new(node);
            let (first, second) = if at.first { (leaf, node) } else { (node, leaf) };
            Node::Split {
                axis: at.axis,
                ratio: at.ratio,
                first,
                second,
            }
        }
    }
}

/// Rename the leaf `a` to `b` and the leaf `b` to `a` under `node`.
fn swap_in<W: Copy + Eq>(node: &mut Node<W>, a: W, b: W) {
    match node {
        Node::Leaf(w) => {
            if *w == a {
                *w = b;
            } else if *w == b {
                *w = a;
            }
        }
        Node::Split { first, second, .. } => {
            swap_in(first, a, b);
            swap_in(second, a, b);
        }
    }
}

/// The first leaf of `node` in tree order, or the last one with `last`.
fn edge_leaf<W: Copy>(node: &Node<W>, last: bool) -> W {
    let mut node = node;
    loop {
        match node {
            Node::Leaf(w) => return *w,
            Node::Split { first, second, .. } => {
                node = if last { &**second } else { &**first };
            }
        }
    }
}

/// Replace the leaf `target` under `node` with a split holding it and `new`. Whether it was
/// found.
fn split_leaf<W: Copy + Eq>(node: &mut Node<W>, target: W, axis: Axis, new: W) -> bool {
    if matches!(*node, Node::Leaf(w) if w == target) {
        *node = Node::Split {
            axis,
            ratio: DEFAULT_RATIO,
            first: Box::new(Node::Leaf(target)),
            second: Box::new(Node::Leaf(new)),
        };
        return true;
    }
    match node {
        Node::Leaf(_) => false,
        Node::Split { first, second, .. } => {
            split_leaf(first, target, axis, new) || split_leaf(second, target, axis, new)
        }
    }
}

/// Whether any leaf of `node` other than `except` is a leaf of `tree` too.
fn with_clash<W: Copy + Eq>(tree: &TileTree<W>, node: &Node<W>, except: W) -> bool {
    let mut leaves = Vec::new();
    collect_leaves(node, &mut leaves);
    leaves
        .into_iter()
        .any(|leaf| leaf != except && tree.contains(leaf))
}

/// Replace the leaf `target` under `node` with what `build` makes of it. `build` runs once.
/// Whether the leaf was found.
fn rebuild_leaf<W: Copy + Eq, F: FnOnce(W) -> Node<W>>(
    node: &mut Node<W>,
    target: W,
    build: &mut Option<F>,
) -> bool {
    if matches!(*node, Node::Leaf(w) if w == target) {
        if let Some(build) = build.take() {
            *node = build(target);
        }
        return true;
    }
    match node {
        Node::Leaf(_) => false,
        Node::Split { first, second, .. } => {
            rebuild_leaf(first, target, build) || rebuild_leaf(second, target, build)
        }
    }
}

/// `node` without the leaf `target`, and the leaf nearest to where it was. Both are `None` when
/// `node` was that leaf itself. The leaf is `None` and the node comes back unchanged when
/// `target` was not under it.
fn remove_node<W: Copy + Eq>(node: Node<W>, target: W) -> (Option<Node<W>>, Option<W>) {
    match node {
        Node::Leaf(w) if w == target => (None, None),
        Node::Leaf(w) => (Some(Node::Leaf(w)), None),
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (rest, near) = remove_node(*first, target);
            let Some(first) = rest else {
                // The first child was the leaf: the second takes the split's place.
                let focus = edge_leaf(&*second, false);
                return (Some(*second), Some(focus));
            };
            if near.is_some() {
                let split = Node::Split {
                    axis,
                    ratio,
                    first: Box::new(first),
                    second,
                };
                return (Some(split), near);
            }
            let (rest, near) = remove_node(*second, target);
            let Some(second) = rest else {
                let focus = edge_leaf(&first, true);
                return (Some(first), Some(focus));
            };
            let split = Node::Split {
                axis,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            };
            (Some(split), near)
        }
    }
}

/// The least length along `axis` that `node` can be laid out in without a leaf getting less than
/// its minimum, with `gap` px between the halves of every split.
fn min_len<W: Copy>(node: &Node<W>, axis: Axis, gap: i32, mins: &dyn Fn(W) -> (i32, i32)) -> i32 {
    match node {
        Node::Leaf(w) => {
            let (min_w, min_h) = mins(*w);
            match axis {
                Axis::Horizontal => min_w.max(0),
                Axis::Vertical => min_h.max(0),
            }
        }
        Node::Split {
            axis: split,
            first,
            second,
            ..
        } => {
            let a = min_len(first, axis, gap, mins);
            let b = min_len(second, axis, gap, mins);
            if *split == axis {
                a.saturating_add(gap.max(0)).saturating_add(b)
            } else {
                a.max(b)
            }
        }
    }
}

/// The work of [`TileTree::resize_with_mins`] under `node`, which fills `rect`.
#[allow(clippy::too_many_arguments)]
fn resize_node<W: Copy + Eq>(
    node: &mut Node<W>,
    leaf: W,
    edge: Edge,
    to: i32,
    rect: Rect,
    gap: i32,
    min: i32,
    mins: &dyn Fn(W) -> (i32, i32),
) -> Option<f64> {
    let Node::Split {
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return None;
    };
    let axis = *axis;
    let (a, b) = split_rect(rect, axis, *ratio, gap);
    let in_first = node_contains(first, leaf);
    if !in_first && !node_contains(second, leaf) {
        return None;
    }

    // The nearest split that fits wins, so look further down first.
    let deeper = if in_first {
        resize_node(first, leaf, edge, to, a, gap, min, mins)
    } else {
        resize_node(second, leaf, edge, to, b, gap, min, mins)
    };
    if deeper.is_some() {
        return deeper;
    }
    // The divider is the right/bottom edge of the first half and the left/top edge of the
    // second one.
    if edge.axis() != axis || edge.is_far() != in_first {
        return None;
    }

    let (start, len) = match axis {
        Axis::Horizontal => (rect.0, rect.2.max(0)),
        Axis::Vertical => (rect.1, rect.3.max(0)),
    };
    let gap = gap.clamp(0, len);
    let avail = len - gap;
    let min = min.max(0);
    let min_first = min.max(min_len(first, axis, gap, mins));
    let min_second = min.max(min_len(second, axis, gap, mins));
    let new = if avail == 0 || avail < min.saturating_mul(2) {
        DEFAULT_RATIO
    } else if min_first.saturating_add(min_second) > avail {
        // The windows' own minimums leave no room to move the divider.
        return Some(*ratio);
    } else {
        // How long the first half must be for the dragged edge to land on `to`: the far edge of
        // the first half is its end, the near edge of the second half is one gap after it.
        let from_start = to.saturating_sub(start);
        let wanted = if edge.is_far() {
            from_start
        } else {
            from_start.saturating_sub(gap)
        };
        f64::from(wanted.clamp(min_first, avail - min_second)) / f64::from(avail)
    };
    *ratio = new;
    Some(new)
}
