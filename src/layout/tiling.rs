//! Tiling algorithms for the windows of a set. Dwindle is the default; others implement the
//! same trait and can be chosen per set.

use std::sync::atomic::{AtomicU64, Ordering};

use smithay::utils::{Logical, Rectangle};

use crate::config::action::Direction;

pub type Rect = Rectangle<f64, Logical>;

/// A split between tiles that can be dragged: which child it is at each level from the root
/// (true: the first), whether its children sit side by side, and the area it divides.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitHandle {
    pub path: Vec<bool>,
    pub horizontal: bool,
    pub rect: Rect,
}

impl SplitHandle {
    /// Where the line between its children is now (an x for side by side, else a y), given the
    /// gap between them.
    pub fn line(&self, ratio: f64, gap: f64) -> f64 {
        let (start, extent) = if self.horizontal { (self.rect.loc.x, self.rect.size.w) } else { (self.rect.loc.y, self.rect.size.h) };
        start + ((extent - gap).max(0.0) * ratio).round() + gap / 2.0
    }

    /// The ratio that puts the line between its children at `line`.
    pub fn ratio_for(&self, line: f64, gap: f64) -> f64 {
        let (start, extent) = if self.horizontal { (self.rect.loc.x, self.rect.size.w) } else { (self.rect.loc.y, self.rect.size.h) };
        ((line - start - gap / 2.0) / (extent - gap).max(1.0)).clamp(0.1, 0.9)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId(pub u64);

impl TileId {
    pub fn new() -> TileId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        TileId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// How far a tile placed on a chosen side of another reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Halves the tile it's placed beside.
    Half,
    /// Goes on the line between that tile and its neighbour on that side, and the three share
    /// their combined width (or height) equally.
    Share,
}

/// A part of a layout: a tile, or empty space (left by `open_gap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    Tile(TileId),
    Space,
}

/// Where the next tile goes next to a given one (`place`), instead of the automatic split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub side: Direction,
    pub reach: Reach,
}

pub trait Tiling: std::fmt::Debug {
    fn name(&self) -> &'static str;
    /// Tiles in a stable order (used for cycling).
    fn tiles(&self) -> Vec<TileId>;
    /// Adds `tile`, splitting `near` (usually the focused tile) when given.
    fn insert(&mut self, tile: TileId, near: Option<TileId>, area: Rect) {
        self.insert_at(tile, near, area, None);
    }
    /// Adds `tile` next to `near` as `place` says, or as `insert` does without one.
    fn insert_at(&mut self, tile: TileId, near: Option<TileId>, area: Rect, place: Option<Placement>);
    fn remove(&mut self, tile: TileId);
    fn arrange(&self, area: Rect, gap: f64) -> Vec<(TileId, Rect)>;
    /// Where `insert_at` would put a tile.
    fn predict_at(&self, near: Option<TileId>, area: Rect, gap: f64, place: Option<Placement>) -> Rect;
    /// Whether `Reach::Share` toward `side` of `tile` has a neighbour line to go on.
    fn can_share(&self, tile: TileId, side: Direction) -> bool;
    fn swap(&mut self, a: TileId, b: TileId);
    /// Moves the edge of `tile` facing `dir` by `delta` logical px (positive grows the tile).
    fn resize(&mut self, tile: TileId, dir: Direction, delta: f64, area: Rect) -> bool;
    /// Shrinks a tile that has no other tile in its row (or column, for Up/Down) by `delta`
    /// px, leaving empty space beside it: the edge behind `dir` moves toward it, as `resize`
    /// does at the outer edge. False when the tile shares its row.
    fn open_gap(&mut self, tile: TileId, dir: Direction, delta: f64, area: Rect) -> bool;
    fn toggle_split(&mut self, tile: TileId) -> bool;
    /// The tiles and empty spaces filling `area`, without gaps between them.
    fn cells(&self, area: Rect) -> Vec<(Cell, Rect)>;
    /// Lays the tiles out as `cells` (a partition of `area` holding every tile) says. False
    /// when that can't be done (it isn't cut by straight lines all the way across).
    fn rebuild(&mut self, cells: &[(Cell, Rect)], area: Rect) -> bool;
    /// The splits whose line is under `point`: within half of `grab` or of the gap (whichever is
    /// wider) of the line between its children, so tiles without a gap between them can be
    /// resized too. At most one each way (the innermost), two where lines cross.
    fn splits_at(&self, _area: Rect, _gap: f64, _point: smithay::utils::Point<f64, Logical>, _grab: f64) -> Vec<SplitHandle> {
        Vec::new()
    }
    /// The ratio of the split at `path`, and setting it (kept within 0.1–0.9).
    fn ratio_at(&self, _path: &[bool]) -> Option<f64> {
        None
    }
    fn set_ratio(&mut self, _path: &[bool], _ratio: f64) -> bool {
        false
    }
    /// Moves the splits so each tile gets at least what `mins` says (its windows' minimum
    /// sizes), where the space allows; where it doesn't, the space is shared by the minimums.
    fn fit_minimums(&mut self, _area: Rect, _gap: f64, _mins: &dyn Fn(TileId) -> (f64, f64)) {}
    /// Sets the split `tile` was made by so it gets `size` that way (its width beside the other
    /// side, its height above or below it), kept within 0.1–0.9. False when it has no split.
    fn fit_tile(&mut self, _tile: TileId, _size: (f64, f64), _area: Rect, _gap: f64) -> bool {
        false
    }
    /// The tile on the other side of the split `tile` was made by, if that side is one tile.
    fn sibling(&self, _tile: TileId) -> Option<TileId> {
        None
    }
}

pub fn new_tiling(name: &str) -> Box<dyn Tiling> {
    match name {
        "dwindle" => Box::new(Dwindle::default()),
        other => {
            tracing::warn!("unknown tiling `{other}`, using dwindle");
            Box::new(Dwindle::default())
        }
    }
}

pub fn known_tiling(name: &str) -> bool {
    matches!(name, "dwindle")
}

#[derive(Debug, Clone)]
enum Node {
    Leaf(TileId),
    /// Empty space cut from the subtree beside it (`open_gap`). It goes when that subtree does,
    /// and the next tile inserted next to it takes its place.
    Gap,
    /// `horizontal`: children side by side (a vertical split line).
    Split { horizontal: bool, ratio: f64, a: Box<Node>, b: Box<Node> },
}

/// The probe tile `predict` inserts into a copy of the tree.
const PROBE: TileId = TileId(u64::MAX);

/// A gap narrower than this (logical px) closes.
const MIN_GAP: f64 = 2.0;

/// Binary space partitioning: each new tile halves the focused one along its longer side.
#[derive(Debug, Default, Clone)]
pub struct Dwindle {
    root: Option<Node>,
}

fn split_rect(area: Rect, horizontal: bool, ratio: f64, gap: f64) -> (Rect, Rect) {
    if horizontal {
        let usable = (area.size.w - gap).max(0.0);
        let wa = (usable * ratio).round();
        let a = Rectangle::new(area.loc, (wa, area.size.h).into());
        let b = Rectangle::new((area.loc.x + wa + gap, area.loc.y).into(), (usable - wa, area.size.h).into());
        (a, b)
    } else {
        let usable = (area.size.h - gap).max(0.0);
        let ha = (usable * ratio).round();
        let a = Rectangle::new(area.loc, (area.size.w, ha).into());
        let b = Rectangle::new((area.loc.x, area.loc.y + ha + gap).into(), (area.size.w, usable - ha).into());
        (a, b)
    }
}

impl Node {
    fn leaves(&self, out: &mut Vec<TileId>) {
        match self {
            Node::Leaf(id) => out.push(*id),
            Node::Gap => (),
            Node::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            }
        }
    }

    fn arrange(&self, area: Rect, gap: f64, out: &mut Vec<(TileId, Rect)>) {
        match self {
            Node::Leaf(id) => out.push((*id, area)),
            Node::Gap => (),
            Node::Split { horizontal, ratio, a, b } => {
                let (ra, rb) = split_rect(area, *horizontal, *ratio, gap);
                a.arrange(ra, gap, out);
                b.arrange(rb, gap, out);
            }
        }
    }

    fn splits_at(&self, area: Rect, gap: f64, point: (f64, f64), grab: f64, path: &mut Vec<bool>, out: &mut Vec<SplitHandle>) {
        let Node::Split { horizontal, ratio, a, b } = self else { return };
        let (ra, rb) = split_rect(area, *horizontal, *ratio, gap);
        let reach = gap.max(grab) / 2.0;
        // Along the line (with some slack at its ends, where it meets a crossing line), and
        // across it within reach. Splits beside an opened gap are moved by resizing instead.
        let (along, across, line) = if *horizontal {
            (point.1, point.0, (ra.loc.x + ra.size.w + rb.loc.x) / 2.0)
        } else {
            (point.0, point.1, (ra.loc.y + ra.size.h + rb.loc.y) / 2.0)
        };
        let (start, end) = if *horizontal { (area.loc.y, area.loc.y + area.size.h) } else { (area.loc.x, area.loc.x + area.size.w) };
        let real = !matches!(**a, Node::Gap) && !matches!(**b, Node::Gap);
        if real && along >= start - reach && along <= end + reach && (across - line).abs() <= reach {
            out.retain(|h| h.horizontal != *horizontal);
            out.push(SplitHandle { path: path.clone(), horizontal: *horizontal, rect: area });
        }
        path.push(true);
        a.splits_at(ra, gap, point, grab, path, out);
        path.pop();
        path.push(false);
        b.splits_at(rb, gap, point, grab, path, out);
        path.pop();
    }

    /// The least a subtree can get each way: side by side the widths add up (with the gap),
    /// stacked the heights do.
    fn minimum(&self, gap: f64, mins: &dyn Fn(TileId) -> (f64, f64)) -> (f64, f64) {
        match self {
            Node::Leaf(id) => mins(*id),
            Node::Gap => (0.0, 0.0),
            Node::Split { horizontal, a, b, .. } => {
                let (aw, ah) = a.minimum(gap, mins);
                let (bw, bh) = b.minimum(gap, mins);
                if *horizontal { (aw + bw + gap, ah.max(bh)) } else { (aw.max(bw), ah + bh + gap) }
            }
        }
    }

    fn fit_minimums(&mut self, area: Rect, gap: f64, mins: &dyn Fn(TileId) -> (f64, f64)) {
        let Node::Split { horizontal, ratio, a, b } = self else { return };
        let (need_a, need_b) = {
            let (ma, mb) = (a.minimum(gap, mins), b.minimum(gap, mins));
            if *horizontal { (ma.0, mb.0) } else { (ma.1, mb.1) }
        };
        let usable = (if *horizontal { area.size.w } else { area.size.h } - gap).max(1.0);
        if need_a > 0.0 || need_b > 0.0 {
            *ratio = if need_a + need_b <= usable {
                let (lo, hi) = (need_a / usable, 1.0 - need_b / usable);
                ratio.clamp(lo.min(hi), hi.max(lo))
            } else {
                need_a / (need_a + need_b)
            };
        }
        let (ra, rb) = split_rect(area, *horizontal, *ratio, gap);
        a.fit_minimums(ra, gap, mins);
        b.fit_minimums(rb, gap, mins);
    }

    /// See `Tiling::fit_tile`.
    fn fit_tile(&mut self, tile: TileId, size: (f64, f64), area: Rect, gap: f64) -> bool {
        let Node::Split { horizontal, ratio, a, b } = self else { return false };
        let (in_a, in_b) = (matches!(**a, Node::Leaf(t) if t == tile), matches!(**b, Node::Leaf(t) if t == tile));
        if in_a || in_b {
            let usable = (if *horizontal { area.size.w } else { area.size.h } - gap).max(1.0);
            let share = (if *horizontal { size.0 } else { size.1 }) / usable;
            *ratio = (if in_a { share } else { 1.0 - share }).clamp(0.1, 0.9);
            return true;
        }
        let (ra, rb) = split_rect(area, *horizontal, *ratio, gap);
        if a.contains(tile) {
            a.fit_tile(tile, size, ra, gap)
        } else {
            b.fit_tile(tile, size, rb, gap)
        }
    }

    /// See `Tiling::sibling`.
    fn sibling(&self, tile: TileId) -> Option<TileId> {
        let Node::Split { a, b, .. } = self else { return None };
        match (a.as_ref(), b.as_ref()) {
            (Node::Leaf(t), Node::Leaf(other)) | (Node::Leaf(other), Node::Leaf(t)) if *t == tile => Some(*other),
            (Node::Leaf(t), _) | (_, Node::Leaf(t)) if *t == tile => None,
            _ if a.contains(tile) => a.sibling(tile),
            _ => b.sibling(tile),
        }
    }

    /// Like `arrange` without gaps, with the empty spaces too.
    fn cells(&self, area: Rect, out: &mut Vec<(Cell, Rect)>) {
        match self {
            Node::Leaf(id) => out.push((Cell::Tile(*id), area)),
            Node::Gap => out.push((Cell::Space, area)),
            Node::Split { horizontal, ratio, a, b } => {
                let (ra, rb) = split_rect(area, *horizontal, *ratio, 0.0);
                a.cells(ra, out);
                b.cells(rb, out);
            }
        }
    }

    /// Replaces the leaf `target` with the result of `f`.
    fn replace_leaf(&mut self, target: TileId, f: &mut dyn FnMut(TileId) -> Node) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                *self = f(*id);
                true
            }
            Node::Leaf(_) | Node::Gap => false,
            Node::Split { a, b, .. } => a.replace_leaf(target, f) || b.replace_leaf(target, f),
        }
    }

    /// Puts `tile` into the gap beside the leaf `target`, if it has one.
    fn fill_gap_beside(&mut self, target: TileId, tile: TileId) -> bool {
        let Node::Split { a, b, .. } = self else { return false };
        match (a.as_mut(), b.as_mut()) {
            (Node::Leaf(id), gap @ Node::Gap) | (gap @ Node::Gap, Node::Leaf(id)) if *id == target => {
                *gap = Node::Leaf(tile);
                true
            }
            (a, b) => a.fill_gap_beside(target, tile) || b.fill_gap_beside(target, tile),
        }
    }

    /// Replaces each split whose gap has shrunk to nothing with the other side.
    fn close_gaps(&mut self) {
        if let Node::Split { a, b, .. } = self {
            a.close_gaps();
            b.close_gaps();
        }
        let closed = match self {
            Node::Split { ratio, a, b, .. } if matches!(**a, Node::Gap) && *ratio <= 0.0 => Some(std::mem::replace(b.as_mut(), Node::Gap)),
            Node::Split { ratio, a, b, .. } if matches!(**b, Node::Gap) && *ratio >= 1.0 => Some(std::mem::replace(a.as_mut(), Node::Gap)),
            _ => None,
        };
        if let Some(node) = closed {
            *self = node;
        }
    }

    /// The child choices (true: `a`) down to the innermost split on that axis that has
    /// `target` on side `side_a`: the line along that edge of the tile.
    fn edge_path(&self, target: TileId, horizontal: bool, side_a: bool) -> Option<Vec<bool>> {
        let Node::Split { horizontal: h, a, b, .. } = self else { return None };
        let in_a = if a.contains(target) {
            true
        } else if b.contains(target) {
            false
        } else {
            return None;
        };
        let child = if in_a { a } else { b };
        if let Some(mut path) = child.edge_path(target, horizontal, side_a) {
            path.insert(0, in_a);
            return Some(path);
        }
        (*h == horizontal && in_a == side_a).then(Vec::new)
    }

    /// The node at `path`, and its rect in `area` (no gaps).
    fn at(&mut self, path: &[bool], area: Rect) -> (&mut Node, Rect) {
        let mut node = self;
        let mut rect = area;
        for &in_a in path {
            let Node::Split { horizontal, ratio, a, b } = node else { break };
            let (ra, rb) = split_rect(rect, *horizontal, *ratio, 0.0);
            (node, rect) = if in_a { (a.as_mut(), ra) } else { (b.as_mut(), rb) };
        }
        (node, rect)
    }

    /// Which child of this split is a gap: `Some(true)` for `a`.
    fn gap_side(&self) -> Option<bool> {
        match self {
            Node::Split { a, .. } if matches!(**a, Node::Gap) => Some(true),
            Node::Split { b, .. } if matches!(**b, Node::Gap) => Some(false),
            _ => None,
        }
    }

    /// Removes a leaf, promoting its sibling. Returns the new subtree (None if this was it).
    fn remove(self, target: TileId) -> Option<Node> {
        match self {
            Node::Leaf(id) if id == target => None,
            Node::Leaf(id) => Some(Node::Leaf(id)),
            Node::Gap => Some(Node::Gap),
            Node::Split { horizontal, ratio, a, b } => match (a.remove(target), b.remove(target)) {
                (Some(a), Some(b)) => Some(Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) }),
                // The gap goes with what it was cut from.
                (None, Some(Node::Gap)) | (Some(Node::Gap), None) => None,
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    fn map_leaves(&mut self, f: &mut dyn FnMut(TileId) -> TileId) {
        match self {
            Node::Leaf(id) => *id = f(*id),
            Node::Gap => (),
            Node::Split { a, b, .. } => {
                a.map_leaves(f);
                b.map_leaves(f);
            }
        }
    }

    fn contains(&self, target: TileId) -> bool {
        match self {
            Node::Leaf(id) => *id == target,
            Node::Gap => false,
            Node::Split { a, b, .. } => a.contains(target) || b.contains(target),
        }
    }

    /// Walks from the leaf up, offering each enclosing split (innermost first) to `f` together
    /// with the split's own rect, whether the leaf is in its first child, and which child is a
    /// gap (`gap_side`). Stops when `f` returns true.
    fn with_ancestors(
        &mut self,
        target: TileId,
        area: Rect,
        f: &mut dyn FnMut(&mut bool, &mut f64, Rect, bool, Option<bool>) -> bool,
    ) -> Option<bool> {
        let gap = self.gap_side();
        match self {
            Node::Leaf(id) => (*id == target).then_some(false),
            Node::Gap => None,
            Node::Split { horizontal, ratio, a, b } => {
                let (ra, rb) = split_rect(area, *horizontal, *ratio, 0.0);
                let in_a = if a.contains(target) {
                    true
                } else if b.contains(target) {
                    false
                } else {
                    return None;
                };
                let child = if in_a { a.as_mut() } else { b.as_mut() };
                let done = child.with_ancestors(target, if in_a { ra } else { rb }, f)?;
                if done {
                    return Some(true);
                }
                Some(f(horizontal, ratio, area, in_a, gap))
            }
        }
    }
}

impl Tiling for Dwindle {
    fn splits_at(&self, area: Rect, gap: f64, point: smithay::utils::Point<f64, Logical>, grab: f64) -> Vec<SplitHandle> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.splits_at(area, gap, (point.x, point.y), grab, &mut Vec::new(), &mut out);
        }
        out
    }

    fn ratio_at(&self, path: &[bool]) -> Option<f64> {
        let mut node = self.root.as_ref()?;
        for &in_a in path {
            let Node::Split { a, b, .. } = node else { return None };
            node = if in_a { a } else { b };
        }
        match node {
            Node::Split { ratio, .. } => Some(*ratio),
            _ => None,
        }
    }

    fn fit_minimums(&mut self, area: Rect, gap: f64, mins: &dyn Fn(TileId) -> (f64, f64)) {
        if let Some(root) = self.root.as_mut() {
            root.fit_minimums(area, gap, mins);
        }
    }

    fn fit_tile(&mut self, tile: TileId, size: (f64, f64), area: Rect, gap: f64) -> bool {
        self.root.as_mut().is_some_and(|root| root.fit_tile(tile, size, area, gap))
    }

    fn sibling(&self, tile: TileId) -> Option<TileId> {
        self.root.as_ref().and_then(|root| root.sibling(tile))
    }

    fn set_ratio(&mut self, path: &[bool], ratio: f64) -> bool {
        let Some(root) = self.root.as_mut() else { return false };
        let (node, _) = root.at(path, Rectangle::default());
        match node {
            Node::Split { ratio: r, .. } => {
                *r = ratio.clamp(0.1, 0.9);
                true
            }
            _ => false,
        }
    }

    fn name(&self) -> &'static str {
        "dwindle"
    }

    fn tiles(&self) -> Vec<TileId> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.leaves(&mut out);
        }
        out
    }

    fn insert_at(&mut self, tile: TileId, near: Option<TileId>, area: Rect, place: Option<Placement>) {
        let Some(root) = &mut self.root else {
            self.root = Some(Node::Leaf(tile));
            return;
        };
        let target = near.filter(|n| root.contains(*n)).or_else(|| {
            let mut leaves = Vec::new();
            root.leaves(&mut leaves);
            leaves.last().copied()
        });
        let Some(target) = target else { return };
        match place {
            Some(Placement { side, reach: Reach::Share }) if share(root, target, tile, side, area) => return,
            Some(Placement { side, .. }) => {
                root.replace_leaf(target, &mut |old| half(old, tile, side));
                return;
            }
            None if root.fill_gap_beside(target, tile) => return,
            None => (),
        }
        let mut rects = Vec::new();
        root.arrange(area, 0.0, &mut rects);
        let rect = rects.iter().find(|(id, _)| *id == target).map(|(_, r)| *r).unwrap_or(area);
        let horizontal = rect.size.w >= rect.size.h;
        root.replace_leaf(target, &mut |old| Node::Split {
            horizontal,
            ratio: 0.5,
            a: Box::new(Node::Leaf(old)),
            b: Box::new(Node::Leaf(tile)),
        });
    }

    fn remove(&mut self, tile: TileId) {
        if let Some(root) = self.root.take() {
            self.root = root.remove(tile).filter(|n| !matches!(n, Node::Gap));
        }
    }

    fn arrange(&self, area: Rect, gap: f64) -> Vec<(TileId, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.arrange(area, gap, &mut out);
        }
        out
    }

    fn predict_at(&self, near: Option<TileId>, area: Rect, gap: f64, place: Option<Placement>) -> Rect {
        // Exactly what `insert_at` would do, on a copy.
        let mut probe = self.clone();
        probe.insert_at(PROBE, near, area, place);
        probe.arrange(area, gap).into_iter().find(|(id, _)| *id == PROBE).map_or(area, |(_, r)| r)
    }

    fn can_share(&self, tile: TileId, side: Direction) -> bool {
        let (horizontal, side_a) = line_of(side);
        self.root.as_ref().is_some_and(|root| root.edge_path(tile, horizontal, side_a).is_some())
    }

    fn swap(&mut self, a: TileId, b: TileId) {
        if let Some(root) = &mut self.root {
            root.map_leaves(&mut |id| {
                if id == a {
                    b
                } else if id == b {
                    a
                } else {
                    id
                }
            });
        }
    }

    fn resize(&mut self, tile: TileId, dir: Direction, delta: f64, area: Rect) -> bool {
        let Some(root) = &mut self.root else { return false };
        let want_horizontal = matches!(dir, Direction::Left | Direction::Right);
        let toward_b = matches!(dir, Direction::Right | Direction::Down);
        // Moves a split line `delta` px toward `dir`, picking the innermost split on that axis
        // where the tile sits on side `in_a` of the line.
        let push = |root: &mut Node, side_a: bool| {
            let mut changed = false;
            root.with_ancestors(tile, area, &mut |horizontal, ratio, rect, in_a, gap| {
                if *horizontal != want_horizontal || in_a != side_a {
                    return false;
                }
                let extent = if *horizontal { rect.size.w } else { rect.size.h };
                if extent <= 0.0 {
                    return true;
                }
                let step = delta / extent;
                let new = if toward_b { *ratio + step } else { *ratio - step };
                *ratio = match gap {
                    // A gap may close entirely (`close_gaps` then drops it); the tile keeps 10%.
                    Some(true) if new * extent < MIN_GAP => 0.0,
                    Some(false) if (1.0 - new) * extent < MIN_GAP => 1.0,
                    Some(true) => new.clamp(0.0, 0.9),
                    Some(false) => new.clamp(0.1, 1.0),
                    None => new.clamp(0.1, 0.9),
                };
                changed = true;
                true
            });
            changed
        };
        // The edge toward `dir` grows the tile; at the outer edge, the line on the other side
        // moves the same way instead and the tile shrinks.
        let changed = push(root, toward_b) || push(root, !toward_b);
        root.close_gaps();
        changed
    }

    fn open_gap(&mut self, tile: TileId, dir: Direction, delta: f64, area: Rect) -> bool {
        let Some(root) = &mut self.root else { return false };
        let horizontal = matches!(dir, Direction::Left | Direction::Right);
        let mut shares_row = false;
        root.with_ancestors(tile, area, &mut |h, _, _, _, _| {
            shares_row |= *h == horizontal;
            false
        });
        if shares_row || delta <= 0.0 {
            return false;
        }
        let mut rects = Vec::new();
        root.arrange(area, 0.0, &mut rects);
        let Some((_, rect)) = rects.iter().find(|(id, _)| *id == tile) else { return false };
        let extent = if horizontal { rect.size.w } else { rect.size.h };
        if extent <= 0.0 {
            return false;
        }
        let cut = (delta / extent).min(0.9);
        // Toward the end (right, down) the start edge follows and the gap opens before the
        // tile; toward the start, after it.
        let toward_end = matches!(dir, Direction::Right | Direction::Down);
        root.replace_leaf(tile, &mut |old| {
            let (a, b, ratio) =
                if toward_end { (Node::Gap, Node::Leaf(old), cut) } else { (Node::Leaf(old), Node::Gap, 1.0 - cut) };
            Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) }
        })
    }

    fn toggle_split(&mut self, tile: TileId) -> bool {
        let Some(root) = &mut self.root else { return false };
        let mut changed = false;
        root.with_ancestors(tile, Rectangle::from_size((1.0, 1.0).into()), &mut |horizontal, _, _, _, _| {
            *horizontal = !*horizontal;
            changed = true;
            true
        });
        changed
    }

    fn cells(&self, area: Rect) -> Vec<(Cell, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.cells(area, &mut out);
        }
        out
    }

    fn rebuild(&mut self, cells: &[(Cell, Rect)], area: Rect) -> bool {
        let mut had = self.tiles();
        let mut has: Vec<TileId> = cells.iter().filter_map(|(c, _)| if let Cell::Tile(t) = c { Some(*t) } else { None }).collect();
        had.sort();
        has.sort();
        if had != has {
            return false;
        }
        match build(cells, area) {
            Some(root) => {
                self.root = Some(root);
                true
            }
            None => false,
        }
    }
}

/// How close two edges have to be to count as one (rects are whole pixels, give or take
/// rounding).
const EDGE: f64 = 1.0;

/// A tree laying out `cells`, a partition of `region`: cut by a line all the way across that no
/// cell straddles (across the longer side first, the one nearest the middle), and so on in
/// each half. Empty space alone becomes one gap. None when no such line is left (a pinwheel).
fn build(cells: &[(Cell, Rect)], region: Rect) -> Option<Node> {
    if cells.is_empty() || cells.iter().all(|(c, _)| *c == Cell::Space) {
        return Some(Node::Gap);
    }
    if let [(Cell::Tile(id), _)] = cells {
        return Some(Node::Leaf(*id));
    }
    // (start, end) of a rect along an axis; `horizontal`: side by side, so along x.
    let along = |r: &Rect, horizontal: bool| if horizontal { (r.loc.x, r.loc.x + r.size.w) } else { (r.loc.y, r.loc.y + r.size.h) };
    let wide = region.size.w >= region.size.h;
    for horizontal in [wide, !wide] {
        let (start, end) = along(&region, horizontal);
        let mut lines: Vec<f64> =
            cells.iter().map(|(_, r)| along(r, horizontal).0).filter(|x| *x > start + EDGE && *x < end - EDGE).collect();
        lines.retain(|&x| cells.iter().all(|(_, r)| {
            let (a, b) = along(r, horizontal);
            b <= x + EDGE || a >= x - EDGE
        }));
        let middle = (start + end) / 2.0;
        let Some(&x) = lines.iter().min_by(|a, b| (*a - middle).abs().total_cmp(&(*b - middle).abs())) else { continue };
        let (first, second): (Vec<_>, Vec<_>) = cells.iter().partition(|(_, r)| along(r, horizontal).1 <= x + EDGE);
        let (ra, rb) = if horizontal {
            (
                Rectangle::new(region.loc, (x - start, region.size.h).into()),
                Rectangle::new((x, region.loc.y).into(), (end - x, region.size.h).into()),
            )
        } else {
            (
                Rectangle::new(region.loc, (region.size.w, x - start).into()),
                Rectangle::new((region.loc.x, x).into(), (region.size.w, end - x).into()),
            )
        };
        let a = build(&first, ra)?;
        let b = build(&second, rb)?;
        return Some(Node::Split { horizontal, ratio: (x - start) / (end - start), a: Box::new(a), b: Box::new(b) });
    }
    None
}

/// Whether `cells` can be laid out as a tree (see `build`).
pub fn buildable(cells: &[(Cell, Rect)], area: Rect) -> bool {
    build(cells, area).is_some()
}

/// The tiles of `cells` laid out in `area` with `gap` between them, as a tree built for them
/// would (None when it can't be built).
pub fn arrange_cells(cells: &[(Cell, Rect)], area: Rect, gap: f64) -> Option<Vec<(TileId, Rect)>> {
    let root = build(cells, area)?;
    let mut out = Vec::new();
    root.arrange(area, gap, &mut out);
    Some(out)
}

/// The axis of a split line on `side` of a tile, and whether the tile is in the split's first
/// child (it is for a line on its right or bottom).
fn line_of(side: Direction) -> (bool, bool) {
    (matches!(side, Direction::Left | Direction::Right), matches!(side, Direction::Right | Direction::Down))
}

/// `old` halved, with `tile` on `side` of it.
fn half(old: TileId, tile: TileId, side: Direction) -> Node {
    let (horizontal, old_first) = line_of(side);
    let (a, b) = if old_first { (old, tile) } else { (tile, old) };
    Node::Split { horizontal, ratio: 0.5, a: Box::new(Node::Leaf(a)), b: Box::new(Node::Leaf(b)) }
}

/// Puts `tile` on the line along `side` of `target`, the three of them (with the neighbour
/// across the line) sharing their combined extent equally. False when there's no such line.
fn share(root: &mut Node, target: TileId, tile: TileId, side: Direction, area: Rect) -> bool {
    let (horizontal, target_in_a) = line_of(side);
    let Some(path) = root.edge_path(target, horizontal, target_in_a) else { return false };
    let mut rects = Vec::new();
    root.arrange(area, 0.0, &mut rects);
    let Some(&(_, t_rect)) = rects.iter().find(|(id, _)| *id == target) else { return false };
    let extent = |r: &Rect| if horizontal { r.size.w } else { r.size.h };
    let (node, rect) = root.at(&path, area);
    let Node::Split { ratio, a, b, .. } = node else { return false };
    let (ra, rb) = split_rect(rect, horizontal, *ratio, 0.0);
    // The neighbour: the tile across the line among the other side's (a gap counts whole).
    let (other, other_rect) = if target_in_a { (b.as_ref(), rb) } else { (a.as_ref(), ra) };
    let mut across = Vec::new();
    other.arrange(other_rect, 0.0, &mut across);
    across.push((target, t_rect));
    let n_w = neighbor(&across, target, side)
        .and_then(|n| across.iter().find(|(id, _)| *id == n))
        .map_or(extent(&other_rect), |(_, r)| extent(r));
    let t_w = extent(&t_rect);
    let third = (n_w + t_w) / 3.0;
    let e = extent(&rect);
    if e <= 0.0 {
        return false;
    }
    // Each side changes by what its tile at the line changes by (exactly, when that side is one
    // column; spread over its columns otherwise).
    let (line_a, line_b) = if target_in_a { (t_w, n_w) } else { (n_w, t_w) };
    let wa = extent(&ra) - line_a + third;
    let wb = extent(&rb) - line_b + third;
    let (a_old, b_old) = (std::mem::replace(a.as_mut(), Node::Gap), std::mem::replace(b.as_mut(), Node::Gap));
    let new = Box::new(Node::Leaf(tile));
    *node = if target_in_a {
        // [A | new] | B
        let inner = Node::Split { horizontal, ratio: wa / (wa + third), a: Box::new(a_old), b: new };
        Node::Split { horizontal, ratio: (wa + third) / e, a: Box::new(inner), b: Box::new(b_old) }
    } else {
        // A | [new | B]
        let inner = Node::Split { horizontal, ratio: third / (third + wb), a: new, b: Box::new(b_old) };
        Node::Split { horizontal, ratio: wa / e, a: Box::new(a_old), b: Box::new(inner) }
    };
    true
}

/// The tile one enters a set at, coming from above (`from_top`) or below: among those at the top
/// (or bottom) edge, the one nearest to `near_x` horizontally (or the leftmost).
pub fn edge_tile<T: Copy>(rects: &[(T, Rect)], from_top: bool, near_x: Option<f64>) -> Option<T> {
    let edge = |r: &Rect| if from_top { r.loc.y } else { -(r.loc.y + r.size.h) };
    let best = rects.iter().map(|(_, r)| edge(r)).min_by(f64::total_cmp)?;
    let distance = |r: &Rect| match near_x {
        Some(x) => (r.loc.x + r.size.w / 2.0 - x).abs(),
        None => r.loc.x,
    };
    rects
        .iter()
        .filter(|(_, r)| edge(r) <= best + 1.0)
        .min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1)))
        .map(|(id, _)| *id)
}

/// The tile (or window) in direction `dir` from `from`: the nearest one past that edge,
/// preferring ones that overlap on the other axis.
/// How far `to` lies from `from` going `dir`, by their centres: the distance that way plus twice
/// the distance sideways; `None` unless its centre is that way within 60° (`cone`) — or just
/// that way at all without it.
pub fn toward_score(from: Rect, to: Rect, dir: Direction, cone: bool) -> Option<f64> {
    let center = |r: Rect| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
    let ((fx, fy), (tx, ty)) = (center(from), center(to));
    let (ahead, aside) = match dir {
        Direction::Left => (fx - tx, (ty - fy).abs()),
        Direction::Right => (tx - fx, (ty - fy).abs()),
        Direction::Up => (fy - ty, (tx - fx).abs()),
        Direction::Down => (ty - fy, (tx - fx).abs()),
    };
    if ahead <= 0.5 || (cone && aside > ahead * 3f64.sqrt()) {
        return None;
    }
    Some(ahead + 2.0 * aside)
}

/// The window that way of `from` with the best `toward_score` (within the cone): for windows
/// that overlap, as floating ones do.
pub fn toward<T: Copy + PartialEq>(rects: &[(T, Rect)], from: T, dir: Direction) -> Option<T> {
    let (_, f) = rects.iter().find(|(id, _)| *id == from)?;
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, r)| toward_score(*f, *r, dir, true).map(|s| (*id, s)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

pub fn neighbor<T: Copy + PartialEq>(rects: &[(T, Rect)], from: T, dir: Direction) -> Option<T> {
    let (_, f) = rects.iter().find(|(id, _)| *id == from)?;
    let eps = 1.0;
    let center = |r: &Rect| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
    let (fx, fy) = center(f);
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, r)| {
            let (cx, cy) = center(r);
            let (past, gap, overlap) = match dir {
                Direction::Left => (
                    r.loc.x + r.size.w <= f.loc.x + eps,
                    f.loc.x - (r.loc.x + r.size.w),
                    (r.loc.y + r.size.h).min(f.loc.y + f.size.h) - r.loc.y.max(f.loc.y),
                ),
                Direction::Right => (
                    r.loc.x >= f.loc.x + f.size.w - eps,
                    r.loc.x - (f.loc.x + f.size.w),
                    (r.loc.y + r.size.h).min(f.loc.y + f.size.h) - r.loc.y.max(f.loc.y),
                ),
                Direction::Up => (
                    r.loc.y + r.size.h <= f.loc.y + eps,
                    f.loc.y - (r.loc.y + r.size.h),
                    (r.loc.x + r.size.w).min(f.loc.x + f.size.w) - r.loc.x.max(f.loc.x),
                ),
                Direction::Down => (
                    r.loc.y >= f.loc.y + f.size.h - eps,
                    r.loc.y - (f.loc.y + f.size.h),
                    (r.loc.x + r.size.w).min(f.loc.x + f.size.w) - r.loc.x.max(f.loc.x),
                ),
            };
            if !past {
                return None;
            }
            let off_axis = match dir {
                Direction::Left | Direction::Right => (cy - fy).abs(),
                Direction::Up | Direction::Down => (cx - fx).abs(),
            };
            // Overlapping tiles always beat non-overlapping ones.
            let penalty = if overlap > 0.0 { 0.0 } else { 1e6 };
            Some((*id, penalty + gap.max(0.0) * 4.0 + off_axis))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rectangle::new((0.0, 0.0).into(), (1600.0, 1000.0).into())
    }

    /// Three tiles: one on the left, two stacked on the right.
    fn three() -> Dwindle {
        let mut d = Dwindle::default();
        d.insert(TileId(1), None, area());
        d.insert(TileId(2), Some(TileId(1)), area());
        d.insert(TileId(3), Some(TileId(2)), area());
        d
    }

    #[test]
    fn splits_are_found_between_tiles_with_or_without_a_gap() {
        let d = three();
        for gap in [8.0, 0.0] {
            let rects = d.arrange(area(), gap);
            let (left, top) = (rect_of(&rects, TileId(1)), rect_of(&rects, TileId(2)));
            let x = left.loc.x + left.size.w + gap / 2.0;
            let at = |px: f64, py: f64| d.splits_at(area(), gap, (px, py).into(), 10.0);
            let between = at(x, 300.0);
            assert_eq!(between.len(), 1, "gap {gap}: the line between left and right");
            assert!(between[0].horizontal && between[0].path.is_empty(), "the root split");
            assert_eq!(at(x - 3.0, 300.0).len(), 1, "gap {gap}: just inside the left tile's edge");
            assert_eq!(at(x + 3.0, 300.0).len(), 1, "gap {gap}: just inside the right tile's edge");
            assert!(at(x - 20.0, 300.0).is_empty(), "gap {gap}: well inside a window");
            let y = top.loc.y + top.size.h + gap / 2.0;
            let stacked = at(1200.0, y);
            assert_eq!(stacked.len(), 1);
            assert!(!stacked[0].horizontal && stacked[0].path == [false], "the right side's split");
            assert_eq!(at(x, y).len(), 2, "gap {gap}: where the lines meet, both");
        }
    }

    #[test]
    fn floating_windows_are_found_that_way() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rectangle::new((x, y).into(), (w, h).into());
        let rects = [(1, r(0.0, 0.0, 800.0, 1000.0)), (2, r(900.0, 100.0, 300.0, 200.0)), (3, r(900.0, 800.0, 300.0, 200.0)), (4, r(100.0, 900.0, 100.0, 100.0))];
        assert_eq!(toward(&rects, 1, Direction::Right), Some(2), "the nearer one that way, by its centre");
        assert_eq!(toward(&rects, 2, Direction::Down), Some(3));
        assert_eq!(toward(&rects, 3, Direction::Left), Some(4), "the small one at the bottom left, not the tile");
        assert_eq!(toward(&rects, 2, Direction::Up), None, "nothing above");
    }

    #[test]
    fn minimum_sizes_are_kept_where_they_fit() {
        let mut d = Dwindle::default();
        d.insert(TileId(1), None, area());
        d.insert(TileId(2), Some(TileId(1)), area());
        // The first won't get narrower than 1000 of 1600.
        let mins = |t: TileId| if t == TileId(1) { (1000.0, 300.0) } else { (0.0, 0.0) };
        d.fit_minimums(area(), 8.0, &mins);
        let rects = d.arrange(area(), 8.0);
        assert!(rect_of(&rects, TileId(1)).size.w >= 999.0, "{rects:?}");
        // Both wanting more than there is: shared by what they want.
        let both = |_: TileId| (1000.0, 300.0);
        d.fit_minimums(area(), 8.0, &both);
        let rects = d.arrange(area(), 8.0);
        assert!((rect_of(&rects, TileId(1)).size.w - rect_of(&rects, TileId(2)).size.w).abs() <= 1.0);
        // Nothing asked for: the split stays where it is.
        d.set_ratio(&[], 0.3);
        d.fit_minimums(area(), 8.0, &|_| (0.0, 0.0));
        assert_eq!(d.ratio_at(&[]), Some(0.3));
    }

    #[test]
    fn a_tile_fits_its_optimal_size() {
        let mut d = Dwindle::default();
        d.insert(TileId(1), None, area());
        d.insert(TileId(2), Some(TileId(1)), area());
        assert_eq!(d.sibling(TileId(2)), Some(TileId(1)));
        assert!(d.fit_tile(TileId(2), (400.0, 900.0), area(), 8.0));
        let rects = d.arrange(area(), 8.0);
        assert!((rect_of(&rects, TileId(2)).size.w - 400.0).abs() <= 1.0, "{rects:?}");
        assert!(d.fit_tile(TileId(1), (1200.0, 900.0), area(), 8.0));
        assert!((rect_of(&d.arrange(area(), 8.0), TileId(1)).size.w - 1200.0).abs() <= 1.0);
        let mut alone = Dwindle::default();
        alone.insert(TileId(1), None, area());
        assert!(!alone.fit_tile(TileId(1), (400.0, 400.0), area(), 8.0), "nothing to split");
    }

    #[test]
    fn a_dragged_line_sets_its_ratio() {
        let mut d = three();
        let handle = d.splits_at(area(), 8.0, (800.0, 300.0).into(), 10.0).remove(0);
        let ratio = handle.ratio_for(1200.0, 8.0);
        assert!(d.set_ratio(&handle.path, ratio));
        assert!((handle.line(d.ratio_at(&handle.path).unwrap(), 8.0) - 1200.0).abs() <= 1.0, "the line is where it was dragged");
        let rects = d.arrange(area(), 8.0);
        let left = rect_of(&rects, TileId(1));
        assert!((left.size.w - 1196.0).abs() <= 1.0, "the left tile grew: {left:?}");
        assert_eq!(handle.ratio_for(5000.0, 8.0), 0.9, "kept within bounds");
    }

    fn rect_of(rects: &[(TileId, Rect)], id: TileId) -> Rect {
        rects.iter().find(|(t, _)| *t == id).unwrap().1
    }

    #[test]
    fn first_tile_fills_the_area() {
        let mut d = Dwindle::default();
        let a = TileId(1);
        d.insert(a, None, area());
        assert_eq!(d.arrange(area(), 8.0), vec![(a, area())]);
    }

    #[test]
    fn splits_along_the_longer_side() {
        let mut d = Dwindle::default();
        let (a, b, c) = (TileId(1), TileId(2), TileId(3));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        let rects = d.arrange(area(), 0.0);
        // Wide area: side by side.
        assert_eq!(rect_of(&rects, a).size.w, 800.0);
        assert_eq!(rect_of(&rects, b).loc.x, 800.0);
        // b is 800x1000 (tall): the next split stacks vertically.
        d.insert(c, Some(b), area());
        let rects = d.arrange(area(), 0.0);
        assert_eq!(rect_of(&rects, b).size.h, 500.0);
        assert_eq!(rect_of(&rects, c).loc.y, 500.0);
        assert_eq!(rect_of(&rects, c).loc.x, 800.0);
        assert_eq!(d.tiles(), vec![a, b, c]);
    }

    #[test]
    fn gaps_go_between_tiles() {
        let mut d = Dwindle::default();
        let (a, b) = (TileId(1), TileId(2));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        let rects = d.arrange(area(), 10.0);
        let (ra, rb) = (rect_of(&rects, a), rect_of(&rects, b));
        assert_eq!(ra.size.w + 10.0 + rb.size.w, 1600.0);
        assert_eq!(rb.loc.x, ra.loc.x + ra.size.w + 10.0);
    }

    #[test]
    fn removal_promotes_the_sibling() {
        let mut d = Dwindle::default();
        let (a, b, c) = (TileId(1), TileId(2), TileId(3));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        d.insert(c, Some(b), area());
        d.remove(b);
        let rects = d.arrange(area(), 0.0);
        assert_eq!(rect_of(&rects, c), Rectangle::new((800.0, 0.0).into(), (800.0, 1000.0).into()));
        d.remove(a);
        assert_eq!(d.arrange(area(), 0.0), vec![(c, area())]);
        d.remove(c);
        assert!(d.tiles().is_empty());
    }

    #[test]
    fn predict_matches_insert() {
        let mut d = Dwindle::default();
        let (a, b) = (TileId(1), TileId(2));
        d.insert(a, None, area());
        let predicted = d.predict_at(Some(a), area(), 8.0, None);
        d.insert(b, Some(a), area());
        assert_eq!(rect_of(&d.arrange(area(), 8.0), b), predicted);
    }

    #[test]
    fn swap_and_toggle() {
        let mut d = Dwindle::default();
        let (a, b) = (TileId(1), TileId(2));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        d.swap(a, b);
        assert_eq!(rect_of(&d.arrange(area(), 0.0), b).loc.x, 0.0);
        assert!(d.toggle_split(a));
        let rects = d.arrange(area(), 0.0);
        assert_eq!(rect_of(&rects, a).loc.y, 500.0);
        assert_eq!(rect_of(&rects, b).size.w, 1600.0);
    }

    #[test]
    fn resize_moves_the_shared_edge() {
        let mut d = Dwindle::default();
        let (a, b) = (TileId(1), TileId(2));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        assert!(d.resize(a, Direction::Right, 160.0, area()));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 960.0);
        // b grows to the left: the same edge moves back.
        assert!(d.resize(b, Direction::Left, 160.0, area()));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 800.0);
        // At the outer edge the other line moves that way: a shrinks.
        assert!(d.resize(a, Direction::Left, 160.0, area()));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 640.0);
        assert!(d.resize(b, Direction::Right, 160.0, area()));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 800.0);
        // No split on the vertical axis.
        assert!(!d.resize(a, Direction::Up, 50.0, area()));
        // Clamped.
        d.resize(a, Direction::Right, 10_000.0, area());
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 1440.0);
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_lone_tile_leaves_a_gap_and_takes_it_back() {
        let mut d = Dwindle::default();
        let a = TileId(1);
        d.insert(a, None, area());
        // Left: the right edge comes in.
        assert!(d.open_gap(a, Direction::Left, 160.0, area()));
        assert_eq!(d.arrange(area(), 0.0), vec![(a, rect(0.0, 0.0, 1440.0, 1000.0))]);
        assert_eq!(d.tiles(), vec![a]);
        // The gap now shares the row: resizing moves its edge like any split.
        assert!(!d.open_gap(a, Direction::Left, 160.0, area()));
        assert!(d.resize(a, Direction::Left, 160.0, area()));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), a).size.w, 1280.0);
        // Growing over the gap closes it.
        assert!(d.resize(a, Direction::Right, 400.0, area()));
        assert_eq!(d.arrange(area(), 0.0), vec![(a, area())]);
        assert!(d.open_gap(a, Direction::Left, 160.0, area()), "no split left behind");
        // Right on a lone tile: the gap opens on the left.
        let mut d = Dwindle::default();
        d.insert(a, None, area());
        assert!(d.open_gap(a, Direction::Right, 160.0, area()));
        assert_eq!(d.arrange(area(), 0.0), vec![(a, rect(160.0, 0.0, 1440.0, 1000.0))]);
        assert!(d.resize(a, Direction::Left, 160.0, area()));
        assert_eq!(d.arrange(area(), 0.0), vec![(a, area())]);
        // The tile keeps a tenth.
        assert!(d.open_gap(a, Direction::Up, 10_000.0, area()));
        assert!(d.resize(a, Direction::Up, 10_000.0, area()));
        assert_eq!(d.arrange(area(), 0.0), vec![(a, rect(0.0, 0.0, 1600.0, 100.0))]);
    }

    #[test]
    fn a_gap_is_only_beside_its_tile_and_goes_with_it() {
        let mut d = Dwindle::default();
        let (a, b) = (TileId(1), TileId(2));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        assert!(d.toggle_split(a)); // a on top, b below, both full width
        assert!(!d.open_gap(a, Direction::Up, 100.0, area()), "b shares the column");
        assert!(d.open_gap(a, Direction::Left, 400.0, area()));
        let rects = d.arrange(area(), 0.0);
        assert_eq!(rect_of(&rects, a), rect(0.0, 0.0, 1200.0, 500.0));
        assert_eq!(rect_of(&rects, b), rect(0.0, 500.0, 1600.0, 500.0));
        d.remove(a);
        assert_eq!(d.arrange(area(), 0.0), vec![(b, area())]);
        d.remove(b);
        assert!(d.tiles().is_empty());
        assert_eq!(d.predict_at(None, area(), 8.0, None), area());
    }

    #[test]
    fn the_next_tile_fills_the_gap() {
        let mut d = Dwindle::default();
        let (a, c) = (TileId(1), TileId(3));
        d.insert(a, None, area());
        assert!(d.open_gap(a, Direction::Left, 600.0, area()));
        let predicted = d.predict_at(Some(a), area(), 8.0, None);
        d.insert(c, Some(a), area());
        let rects = d.arrange(area(), 8.0);
        assert_eq!(rect_of(&rects, c), predicted);
        assert_eq!(rect_of(&d.arrange(area(), 0.0), c), rect(1000.0, 0.0, 600.0, 1000.0));
        assert_eq!(rect_of(&rects, a).size.w, 1000.0 - 8.0 * 1000.0 / 1600.0);
    }

    #[test]
    fn predict_matches_insert_everywhere() {
        // Near-square tiles: the orientation must not flip between predict and insert.
        let square = rect(0.0, 0.0, 1000.0, 1004.0);
        let mut d = Dwindle::default();
        let ids: Vec<TileId> = (1..=5).map(TileId).collect();
        d.insert(ids[0], None, square);
        for w in ids.windows(2) {
            let predicted = d.predict_at(Some(w[0]), square, 10.0, None);
            d.insert(w[1], Some(w[0]), square);
            assert_eq!(rect_of(&d.arrange(square, 10.0), w[1]), predicted);
        }
    }

    fn place(side: Direction, reach: Reach) -> Option<Placement> {
        Some(Placement { side, reach })
    }

    #[test]
    fn half_goes_on_the_chosen_side() {
        for (side, expect) in [
            (Direction::Left, rect(0.0, 0.0, 800.0, 1000.0)),
            (Direction::Right, rect(800.0, 0.0, 800.0, 1000.0)),
            (Direction::Up, rect(0.0, 0.0, 1600.0, 500.0)),
            (Direction::Down, rect(0.0, 500.0, 1600.0, 500.0)),
        ] {
            let mut d = Dwindle::default();
            let (a, b) = (TileId(1), TileId(2));
            d.insert(a, None, area());
            let p = place(side, Reach::Half);
            assert_eq!(d.predict_at(Some(a), area(), 0.0, p), expect, "{side:?}");
            d.insert_at(b, Some(a), area(), p);
            assert_eq!(rect_of(&d.arrange(area(), 0.0), b), expect, "{side:?}");
        }
    }

    #[test]
    fn share_takes_an_equal_third_with_the_neighbour() {
        let (a, b, n) = (TileId(1), TileId(2), TileId(3));
        let two = || {
            let mut d = Dwindle::default();
            d.insert(a, None, area());
            d.insert(b, Some(a), area());
            d
        };
        // A | B, B focused, to its left: A | new | B in thirds.
        let mut d = two();
        assert!(d.can_share(b, Direction::Left));
        assert!(!d.can_share(b, Direction::Right), "B is at the edge");
        assert!(!d.can_share(b, Direction::Up));
        let p = place(Direction::Left, Reach::Share);
        let predicted = d.predict_at(Some(b), area(), 8.0, p);
        d.insert_at(n, Some(b), area(), p);
        let rects = d.arrange(area(), 0.0);
        let third = 1600.0 / 3.0;
        assert!((rect_of(&rects, a).size.w - third).abs() < 1.0);
        assert!((rect_of(&rects, n).loc.x - third).abs() < 1.0);
        assert!((rect_of(&rects, n).size.w - third).abs() < 1.0);
        assert!((rect_of(&rects, b).size.w - third).abs() < 1.0);
        assert_eq!(rect_of(&d.arrange(area(), 8.0), n), predicted);
        // Mirrored: A focused, to its right.
        let mut d = two();
        d.insert_at(n, Some(a), area(), place(Direction::Right, Reach::Share));
        let rects = d.arrange(area(), 0.0);
        assert!((rect_of(&rects, n).loc.x - third).abs() < 1.0);
        assert!((rect_of(&rects, b).loc.x - 2.0 * third).abs() < 1.0);
        // Unequal: 1200 | 400 shares 1600 as thirds too.
        let mut d = two();
        d.resize(a, Direction::Right, 400.0, area());
        d.insert_at(n, Some(b), area(), place(Direction::Left, Reach::Share));
        let rects = d.arrange(area(), 0.0);
        for id in [a, n, b] {
            assert!((rect_of(&rects, id).size.w - third).abs() < 1.0, "{id:?}");
        }
        // Nothing to share with: halves instead.
        let mut d = Dwindle::default();
        d.insert(a, None, area());
        assert!(!d.can_share(a, Direction::Left));
        d.insert_at(n, Some(a), area(), place(Direction::Left, Reach::Share));
        assert_eq!(rect_of(&d.arrange(area(), 0.0), n), rect(0.0, 0.0, 800.0, 1000.0));
    }

    #[test]
    fn share_spans_the_line_and_keeps_far_columns() {
        // A | B | C (C split from B): sharing left of C only changes B and C.
        let (a, b, c, n) = (TileId(1), TileId(2), TileId(3), TileId(4));
        let mut d = Dwindle::default();
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        // b is 800x1000: force a side-by-side split of it.
        d.insert_at(c, Some(b), area(), place(Direction::Right, Reach::Half));
        d.insert_at(n, Some(c), area(), place(Direction::Left, Reach::Share));
        let rects = d.arrange(area(), 0.0);
        assert_eq!(rect_of(&rects, a).size.w, 800.0);
        for id in [b, n, c] {
            assert!((rect_of(&rects, id).size.w - 800.0 / 3.0).abs() < 1.0, "{id:?}");
        }
    }

    #[test]
    fn sets_are_entered_at_the_edge_nearest_where_focus_was() {
        // a | b over c (full width): a and b at the top, c at the bottom.
        let rects = [
            (1, rect(0.0, 0.0, 800.0, 500.0)),
            (2, rect(800.0, 0.0, 800.0, 500.0)),
            (3, rect(0.0, 500.0, 1600.0, 500.0)),
        ];
        assert_eq!(edge_tile(&rects, true, Some(1200.0)), Some(2));
        assert_eq!(edge_tile(&rects, true, Some(100.0)), Some(1));
        assert_eq!(edge_tile(&rects, true, None), Some(1));
        assert_eq!(edge_tile(&rects, false, Some(1200.0)), Some(3));
        assert_eq!(edge_tile::<u8>(&[], true, None), None);
    }

    /// A few trees made by inserting, resizing and leaving gaps, the way layouts come about.
    fn sample_trees() -> Vec<Dwindle> {
        let a = area();
        let mut out = Vec::new();
        for n in 1..=6u64 {
            let mut d = Dwindle::default();
            let ids: Vec<TileId> = (0..n).map(|i| TileId(1000 + i)).collect();
            for (i, id) in ids.iter().enumerate() {
                let near = if i % 2 == 0 { ids.get(i.saturating_sub(1)).copied() } else { ids.first().copied() };
                d.insert(*id, near, a);
            }
            d.resize(ids[0], Direction::Right, 37.0, a);
            out.push(d.clone());
            if n == 1 {
                d.open_gap(ids[0], Direction::Left, 200.0, a);
                out.push(d);
            }
        }
        out
    }

    #[test]
    fn rebuilding_gives_back_the_same_layout() {
        let a = area();
        for tree in sample_trees() {
            let cells = tree.cells(a);
            let mut copy = Dwindle::default();
            for (cell, _) in &cells {
                if let Cell::Tile(id) = cell {
                    copy.insert(*id, None, a);
                }
            }
            assert!(copy.rebuild(&cells, a), "{cells:?}");
            let mut again = copy.cells(a);
            let mut cells = cells;
            let key = |c: &(Cell, Rect)| (c.1.loc.x as i64, c.1.loc.y as i64);
            again.sort_by_key(key);
            cells.sort_by_key(key);
            assert_eq!(again, cells);
        }
    }

    #[test]
    fn a_pinwheel_cant_be_built() {
        // Four tiles around a fifth in the middle, none spanning the area.
        let cells = [
            (Cell::Tile(TileId(1)), rect(0.0, 0.0, 600.0, 400.0)),
            (Cell::Tile(TileId(2)), rect(600.0, 0.0, 400.0, 600.0)),
            (Cell::Tile(TileId(3)), rect(400.0, 600.0, 600.0, 400.0)),
            (Cell::Tile(TileId(4)), rect(0.0, 400.0, 400.0, 600.0)),
            (Cell::Tile(TileId(5)), rect(400.0, 400.0, 200.0, 200.0)),
        ];
        let a = rect(0.0, 0.0, 1000.0, 1000.0);
        assert!(!buildable(&cells, a));
        let mut d = Dwindle::default();
        for i in 1..=5 {
            d.insert(TileId(i), None, a);
        }
        assert!(!d.rebuild(&cells, a));
        // Nor with a tile missing or extra.
        assert!(!d.rebuild(&cells[..2], a));
    }

    #[test]
    fn neighbors_follow_geometry() {
        let mut d = Dwindle::default();
        let (a, b, c) = (TileId(1), TileId(2), TileId(3));
        d.insert(a, None, area());
        d.insert(b, Some(a), area());
        d.insert(c, Some(b), area());
        let rects = d.arrange(area(), 8.0);
        assert_eq!(neighbor(&rects, a, Direction::Right), Some(b));
        assert_eq!(neighbor(&rects, c, Direction::Up), Some(b));
        assert_eq!(neighbor(&rects, b, Direction::Down), Some(c));
        assert_eq!(neighbor(&rects, c, Direction::Left), Some(a));
        assert_eq!(neighbor(&rects, a, Direction::Left), None);
    }
}
