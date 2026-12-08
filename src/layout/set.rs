//! Sets: the units of the command-center strip. A set is a group of windows tiled together on
//! the stage; each tile of its tiling can hold several windows as tabs.

use std::sync::atomic::{AtomicU64, Ordering};

use super::tiling::{Placement, Reach, Rect, TileId, Tiling, new_tiling, neighbor};
use crate::config::action::Direction;
use crate::wm::WindowId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SetId(pub u64);

impl SetId {
    pub fn new() -> SetId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        SetId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A tiling slot. With more than one window (or when `grouped`) it shows a tab bar.
#[derive(Debug, Clone)]
pub struct Tile {
    pub id: TileId,
    pub windows: Vec<WindowId>,
    pub active: usize,
    pub grouped: bool,
    /// Where the next window added next to this tile goes (`place`); used up by it.
    pub place: Option<Placement>,
}

impl Tile {
    pub fn new(id: TileId, window: WindowId) -> Tile {
        Tile { id, windows: vec![window], active: 0, grouped: false, place: None }
    }

    pub fn active_window(&self) -> Option<WindowId> {
        self.windows.get(self.active).copied()
    }

    pub fn has_tabs(&self) -> bool {
        self.grouped || self.windows.len() > 1
    }
}

#[derive(Debug)]
pub struct Set {
    pub id: SetId,
    pub tiling: Box<dyn Tiling>,
    pub tiles: Vec<Tile>,
    /// Bottom to top.
    pub floating: Vec<WindowId>,
    pub fullscreen: Option<WindowId>,
    pub maximized: Option<WindowId>,
    /// The window that had focus last in this set.
    pub focus: Option<WindowId>,
    /// The windows that had focus in this set, the latest last: when the focused one goes, the
    /// one before it gets the focus back.
    pub history: Vec<WindowId>,
    /// Pinned to every workspace's rail (at the top, in the order they were pinned): when it was
    /// pinned (`next_pin`).
    pub pinned: Option<u64>,
}

/// The next pin's place in the order pinned boards show in.
pub fn next_pin() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Set {
    pub fn new(tiling: &str) -> Set {
        Set {
            id: SetId::new(),
            tiling: new_tiling(tiling),
            tiles: Vec::new(),
            floating: Vec::new(),
            fullscreen: None,
            maximized: None,
            focus: None,
            history: Vec::new(),
            pinned: None,
        }
    }

    /// Notes that `window` has the focus (for `history`).
    pub fn note_focus(&mut self, window: WindowId) {
        if self.history.last() == Some(&window) {
            return;
        }
        self.history.retain(|w| *w != window);
        self.history.push(window);
        // A short memory is plenty.
        if self.history.len() > 16 {
            self.history.remove(0);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty() && self.floating.is_empty()
    }

    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.tiles.iter().flat_map(|t| t.windows.iter().copied()).chain(self.floating.iter().copied())
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.windows().any(|w| w == id)
    }

    pub fn tile(&self, id: TileId) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }

    pub fn tile_mut(&mut self, id: TileId) -> Option<&mut Tile> {
        self.tiles.iter_mut().find(|t| t.id == id)
    }

    pub fn tile_of(&self, window: WindowId) -> Option<TileId> {
        self.tiles.iter().find(|t| t.windows.contains(&window)).map(|t| t.id)
    }

    /// The tile holding the focused window, falling back to the first tile.
    pub fn focused_tile(&self) -> Option<TileId> {
        self.focus.and_then(|f| self.tile_of(f)).or_else(|| self.tiling.tiles().first().copied())
    }

    /// Tiles in tiling order.
    pub fn ordered_tiles(&self) -> Vec<&Tile> {
        self.tiling.tiles().into_iter().filter_map(|id| self.tile(id)).collect()
    }

    /// Adds a window as a new tile next to the focused one (where its `place` says, using it
    /// up), or as a tab of the focused tile when that tile is a group, `join_groups` is set and
    /// no place was chosen.
    pub fn add_tiled(&mut self, window: WindowId, area: Rect, join_groups: bool) -> TileId {
        let focused = self.focused_tile();
        let place = focused.and_then(|id| self.tile_mut(id)).and_then(|t| t.place.take());
        if place.is_none()
            && join_groups
            && let Some(tile) = focused.and_then(|id| self.tile_mut(id))
            && tile.grouped
        {
            tile.windows.insert(tile.active + 1, window);
            tile.active += 1;
            return tile.id;
        }
        let id = TileId::new();
        self.tiling.insert_at(id, focused, area, place);
        self.tiles.push(Tile::new(id, window));
        id
    }

    /// The rect a window added with `add_tiled` would get (for a tab: its tile's).
    pub fn predict_new(&self, area: Rect, gap: f64, join_groups: bool) -> Rect {
        let focused = self.focused_tile();
        let tile = focused.and_then(|id| self.tile(id));
        let place = tile.and_then(|t| t.place);
        if place.is_none()
            && join_groups
            && tile.is_some_and(|t| t.grouped)
            && let Some((_, rect)) = self.tiling.arrange(area, gap).into_iter().find(|(id, _)| Some(*id) == focused)
        {
            return rect;
        }
        self.tiling.predict_at(focused, area, gap, place)
    }

    pub fn add_floating(&mut self, window: WindowId) {
        if !self.floating.contains(&window) {
            self.floating.push(window);
        }
    }

    /// Takes a window out of the set. Returns the window that should be focused instead: the next
    /// tab where it was in a group, else the one focused before it, else the tile that takes over
    /// its space.
    pub fn remove(&mut self, window: WindowId) -> Option<WindowId> {
        let mut next = None;
        let mut tab_left = false;
        self.history.retain(|w| *w != window);
        self.floating.retain(|w| *w != window);
        if let Some(pos) = self.tiles.iter().position(|t| t.windows.contains(&window)) {
            let tile = &mut self.tiles[pos];
            let idx = tile.windows.iter().position(|w| *w == window).unwrap();
            tile.windows.remove(idx);
            if tile.windows.is_empty() {
                let id = tile.id;
                // Focus moves to the tile that takes over the space, if we can tell.
                let order = self.tiling.tiles();
                let at = order.iter().position(|t| *t == id).unwrap_or(0);
                self.tiling.remove(id);
                self.tiles.remove(pos);
                let order = self.tiling.tiles();
                next = order
                    .get(at.min(order.len().saturating_sub(1)))
                    .and_then(|t| self.tile(*t))
                    .and_then(Tile::active_window);
            } else {
                if tile.active >= idx && tile.active > 0 {
                    tile.active -= 1;
                }
                tile.active = tile.active.min(tile.windows.len() - 1);
                next = tile.active_window();
                tab_left = true;
            }
        }
        // Back to the window focused before, unless a tab of the group shows where it was.
        let shown = |set: &Set, w: WindowId| set.floating.contains(&w) || set.tiles.iter().any(|t| t.active_window() == Some(w));
        if !tab_left && let Some(before) = self.history.iter().rev().copied().find(|w| shown(self, *w)) {
            next = Some(before);
        }
        if self.fullscreen == Some(window) {
            self.fullscreen = None;
        }
        if self.maximized == Some(window) {
            self.maximized = None;
        }
        if self.focus == Some(window) || self.focus.is_none() {
            self.focus = next.or_else(|| self.floating.last().copied());
        }
        next.or_else(|| self.floating.last().copied())
    }

    /// Makes `window` the active tab of its tile and the set's focus.
    pub fn activate(&mut self, window: WindowId) {
        for tile in &mut self.tiles {
            if let Some(idx) = tile.windows.iter().position(|w| *w == window) {
                tile.active = idx;
            }
        }
        if let Some(pos) = self.floating.iter().position(|w| *w == window) {
            self.floating.remove(pos);
            self.floating.push(window);
        }
        self.focus = Some(window);
    }

    pub fn neighbor_tile(&self, from: TileId, dir: Direction, area: Rect, gap: f64) -> Option<TileId> {
        neighbor(&self.tiling.arrange(area, gap), from, dir)
    }

    /// Cycles the tabs of the focused tile; returns the newly active window.
    pub fn cycle_tab(&mut self, forward: bool) -> Option<WindowId> {
        let tile = self.focused_tile().and_then(|id| self.tile_mut(id))?;
        let n = tile.windows.len();
        if n < 2 {
            return None;
        }
        tile.active = if forward { (tile.active + 1) % n } else { (tile.active + n - 1) % n };
        let w = tile.active_window();
        self.focus = w;
        w
    }

    /// `group toggle`: a window alone in its tile makes it a group (new windows join it) or, a
    /// group of one already, a plain tile again; a window in a group with others leaves it for a
    /// tile of its own, the others staying grouped.
    pub fn toggle_group(&mut self, area: Rect) -> bool {
        let Some(id) = self.focused_tile() else { return false };
        let tile = self.tile_mut(id).unwrap();
        if tile.windows.len() <= 1 {
            tile.grouped = !tile.grouped;
            return true;
        }
        self.pop_from_group(area, None)
    }

    /// `group dissolve`: splits the focused tile's group into one tile per window (a group of
    /// one becomes a plain tile).
    pub fn dissolve_group(&mut self, area: Rect) -> bool {
        let Some(id) = self.focused_tile() else { return false };
        let tile = self.tile_mut(id).unwrap();
        if tile.windows.len() <= 1 {
            let was = tile.grouped;
            tile.grouped = false;
            return was;
        }
        let active = tile.active_window();
        let rest: Vec<WindowId> = tile.windows.iter().copied().filter(|w| Some(*w) != active).collect();
        tile.windows.retain(|w| Some(*w) == active);
        tile.active = 0;
        tile.grouped = false;
        let mut near = id;
        for w in rest {
            let new = TileId::new();
            self.tiling.insert(new, Some(near), area);
            self.tiles.push(Tile::new(new, w));
            near = new;
        }
        true
    }

    /// Moves the focused window into the group of the neighbouring tile in `dir`.
    pub fn join_neighbor(&mut self, dir: Direction, area: Rect, gap: f64) -> bool {
        let Some(window) = self.focus else { return false };
        let Some(from) = self.tile_of(window) else { return false };
        let Some(to) = self.neighbor_tile(from, dir, area, gap) else { return false };
        self.remove(window);
        if let Some(tile) = self.tile_mut(to) {
            tile.windows.push(window);
            tile.active = tile.windows.len() - 1;
            tile.grouped = true;
        }
        self.focus = Some(window);
        true
    }

    /// `group <dir>`: the focused window out of its group to that side of it, or (when it isn't
    /// in a group) into the group of the neighbour that way.
    pub fn group_side(&mut self, dir: Direction, area: Rect, gap: f64) -> bool {
        let grouped = self.focus.and_then(|w| self.tile_of(w)).and_then(|t| self.tile(t)).is_some_and(|t| t.windows.len() > 1);
        if grouped { self.pop_from_group(area, Some(dir)) } else { self.join_neighbor(dir, area, gap) }
    }

    /// Takes the focused window out of its group into a tile of its own (on `side` of the
    /// group's, else where a new window would go).
    pub fn pop_from_group(&mut self, area: Rect, side: Option<Direction>) -> bool {
        let Some(window) = self.focus else { return false };
        let Some(from) = self.tile_of(window) else { return false };
        let tile = self.tile_mut(from).unwrap();
        if tile.windows.len() < 2 {
            return false;
        }
        let idx = tile.windows.iter().position(|w| *w == window).unwrap();
        tile.windows.remove(idx);
        tile.active = tile.active.min(tile.windows.len() - 1);
        let new = TileId::new();
        self.tiling.insert_at(new, Some(from), area, side.map(|side| Placement { side, reach: Reach::Half }));
        self.tiles.push(Tile::new(new, window));
        self.focus = Some(window);
        true
    }
}

/// The strip of sets of one workspace. Always ends with exactly one empty set.
#[derive(Debug)]
pub struct Strip {
    pub sets: Vec<Set>,
    pub current: usize,
    pub last: Option<SetId>,
    tiling: String,
}

impl Strip {
    pub fn new(tiling: &str) -> Strip {
        Strip { sets: vec![Set::new(tiling)], current: 0, last: None, tiling: tiling.to_string() }
    }

    pub fn current(&self) -> &Set {
        &self.sets[self.current]
    }

    pub fn current_mut(&mut self) -> &mut Set {
        &mut self.sets[self.current]
    }

    pub fn index_of(&self, set: SetId) -> Option<usize> {
        self.sets.iter().position(|s| s.id == set)
    }

    pub fn set_of_window(&self, window: WindowId) -> Option<usize> {
        self.sets.iter().position(|s| s.contains(window))
    }

    pub fn is_empty(&self) -> bool {
        self.sets.iter().all(Set::is_empty)
    }

    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.sets.iter().flat_map(|s| s.windows())
    }

    /// Restores the invariants: pinned sets first (in pin order), one trailing empty set, and no
    /// empty sets elsewhere except the current one (which disappears once it's left). A pinned
    /// set that empties is unpinned.
    pub fn normalize(&mut self) {
        let current_id = self.sets[self.current].id;
        for set in &mut self.sets {
            if set.is_empty() {
                set.pinned = None;
            }
        }
        self.sets.sort_by_key(|s| s.pinned.map_or((1, 0), |order| (0, order)));
        let last = self.sets.len() - 1;
        let mut i = 0;
        self.sets.retain(|s| {
            let keep = !s.is_empty() || s.id == current_id || i == last;
            i += 1;
            keep
        });
        if self.sets.last().is_none_or(|s| !s.is_empty()) {
            self.sets.push(Set::new(&self.tiling));
        }
        // Two trailing empty sets: drop the one that isn't current.
        let n = self.sets.len();
        if n >= 2 && self.sets[n - 1].is_empty() && self.sets[n - 2].is_empty() {
            if self.sets[n - 1].id == current_id {
                self.sets.remove(n - 2);
            } else {
                self.sets.remove(n - 1);
            }
        }
        self.current = self.index_of(current_id).unwrap_or(0);
    }

    /// Stages the set at `idx`. Returns whether anything changed.
    pub fn select(&mut self, idx: usize) -> bool {
        let idx = idx.min(self.sets.len() - 1);
        if idx == self.current {
            return false;
        }
        self.last = Some(self.sets[self.current].id);
        let target = self.sets[idx].id;
        self.current = idx;
        self.normalize();
        self.current = self.index_of(target).unwrap_or(0);
        true
    }

    pub fn cycle(&mut self, forward: bool) -> bool {
        let n = self.sets.len();
        if n < 2 {
            return false;
        }
        let next = if forward { (self.current + 1) % n } else { (self.current + n - 1) % n };
        self.select(next)
    }

    pub fn toggle_last(&mut self) -> bool {
        match self.last.and_then(|id| self.index_of(id)) {
            Some(idx) => self.select(idx),
            None => false,
        }
    }

    /// Moves the current set one place up or down in the strip (the empty tail stays last, and
    /// pinned sets stay above the others).
    pub fn move_current(&mut self, up: bool) -> bool {
        let n = self.sets.len();
        let i = self.current;
        let pinned = self.sets.iter().filter(|s| s.pinned.is_some()).count();
        if self.sets[i].pinned.is_some() || (up && i == pinned) {
            return false;
        }
        let j = if up {
            if i == 0 {
                return false;
            }
            i - 1
        } else {
            i + 1
        };
        if j >= n - 1 || i >= n - 1 {
            return false;
        }
        self.sets.swap(i, j);
        self.current = j;
        true
    }

    /// A new empty board at `index` (at most before the empty tail). Returns its index.
    pub fn insert_board(&mut self, index: usize) -> usize {
        let index = index.min(self.sets.len() - 1);
        self.sets.insert(index, Set::new(&self.tiling));
        if self.current >= index {
            self.current += 1;
        }
        index
    }

    pub fn set_tiling(&mut self, name: &str) {
        self.tiling = name.to_string();
    }
}

#[cfg(test)]
mod tests {
    use smithay::utils::Rectangle;

    use super::*;

    fn area() -> Rect {
        Rectangle::new((0.0, 0.0).into(), (1600.0, 1000.0).into())
    }

    #[test]
    fn a_new_board_goes_in_after_the_current_one() {
        let mut strip = Strip::new("dwindle");
        for w in 1..=2 {
            strip.current_mut().add_tiled(WindowId(w), area(), false);
            strip.normalize();
            strip.current = strip.sets.len() - 1;
        }
        strip.select(0);
        let first = strip.sets[0].id;
        let at = strip.insert_board(1);
        assert_eq!(at, 1);
        assert!(strip.sets[1].is_empty());
        assert_eq!(strip.current().id, first, "still on the same board");
        assert_eq!(strip.sets.len(), 4);
        // Never after the empty tail.
        assert_eq!(strip.insert_board(99), strip.sets.len() - 2);
    }

    #[test]
    fn pinned_sets_lead_and_unpin_when_empty() {
        let mut strip = Strip::new("dwindle");
        for w in 1..=3 {
            strip.current_mut().add_tiled(WindowId(w), area(), false);
            strip.normalize();
            strip.current = strip.sets.len() - 1;
        }
        let ids: Vec<SetId> = strip.sets.iter().map(|s| s.id).collect();
        // Pin the third, then the first: they lead in that order.
        strip.sets[2].pinned = Some(next_pin());
        strip.sets[0].pinned = Some(next_pin());
        strip.normalize();
        assert_eq!(strip.sets.iter().map(|s| s.id).collect::<Vec<_>>()[..3], [ids[2], ids[0], ids[1]]);
        assert!(strip.sets.last().unwrap().is_empty(), "the empty tail stays last");
        // The current set keeps being current through the reorder.
        strip.select(1);
        assert_eq!(strip.current().id, ids[0]);
        // Pinned sets don't move among the others.
        assert!(!strip.move_current(false));
        // Emptied, it's unpinned (and dropped once left).
        strip.current_mut().remove(WindowId(1));
        strip.select(2);
        assert!(strip.sets.iter().all(|s| s.pinned.is_none() || !s.is_empty()));
        assert!(strip.sets.iter().all(|s| s.id != ids[0]));
    }

    #[test]
    fn strip_keeps_one_trailing_empty_set() {
        let mut strip = Strip::new("dwindle");
        assert_eq!(strip.sets.len(), 1);
        strip.current_mut().add_tiled(WindowId(1), area(), true);
        strip.normalize();
        assert_eq!(strip.sets.len(), 2);
        assert!(strip.sets[1].is_empty());
        // Stage the empty set, fill it: a new empty one appears.
        assert!(strip.select(1));
        strip.current_mut().add_tiled(WindowId(2), area(), true);
        strip.normalize();
        assert_eq!(strip.sets.len(), 3);
        assert!(strip.sets[2].is_empty());
    }

    #[test]
    fn empty_sets_vanish_when_left() {
        let mut strip = Strip::new("dwindle");
        strip.current_mut().add_tiled(WindowId(1), area(), true);
        strip.normalize();
        strip.select(1);
        strip.current_mut().add_tiled(WindowId(2), area(), true);
        strip.normalize();
        // Emptying the staged set next to the tail merges the two empty slots.
        strip.current_mut().remove(WindowId(2));
        strip.normalize();
        assert_eq!(strip.sets.len(), 2);
        assert_eq!(strip.current, 1);
        strip.select(0);
        assert_eq!(strip.sets.len(), 2);
        assert_eq!(strip.current, 0);
        assert!(strip.sets[1].is_empty());
    }

    #[test]
    fn an_emptied_middle_set_stays_until_left() {
        let mut strip = Strip::new("dwindle");
        for w in 1..=3 {
            strip.current_mut().add_tiled(WindowId(w), area(), true);
            strip.normalize();
            strip.select(strip.sets.len() - 1);
        }
        // Sets: [1], [2], [3], [] — empty the middle one while it is staged.
        strip.select(1);
        strip.current_mut().remove(WindowId(2));
        strip.normalize();
        assert_eq!(strip.sets.len(), 4);
        strip.select(0);
        assert_eq!(strip.sets.len(), 3);
        assert!(strip.sets[1].contains(WindowId(3)));
        assert!(strip.sets[2].is_empty());
    }

    #[test]
    fn select_past_the_end_picks_the_tail() {
        let mut strip = Strip::new("dwindle");
        strip.current_mut().add_tiled(WindowId(1), area(), true);
        strip.normalize();
        assert!(strip.select(9));
        assert_eq!(strip.current, 1);
        assert!(strip.current().is_empty());
    }

    #[test]
    fn toggle_last_and_cycle() {
        let mut strip = Strip::new("dwindle");
        for w in 1..=2 {
            strip.current_mut().add_tiled(WindowId(w), area(), true);
            strip.normalize();
            strip.select(strip.sets.len() - 1);
        }
        strip.current_mut().add_tiled(WindowId(3), area(), true);
        strip.normalize();
        // Sets: [1], [2], [3], [] with [3] current.
        assert_eq!(strip.current, 2);
        strip.select(0);
        assert!(strip.toggle_last());
        assert_eq!(strip.current, 2);
        assert!(strip.cycle(true));
        assert_eq!(strip.current, 3);
        assert!(strip.cycle(true));
        assert_eq!(strip.current, 0);
    }

    #[test]
    fn moving_sets_keeps_the_tail_last() {
        let mut strip = Strip::new("dwindle");
        strip.current_mut().add_tiled(WindowId(1), area(), true);
        strip.normalize();
        strip.select(1);
        strip.current_mut().add_tiled(WindowId(2), area(), true);
        strip.normalize();
        assert!(strip.move_current(true));
        assert_eq!(strip.current, 0);
        assert!(strip.sets[0].contains(WindowId(2)));
        assert!(!strip.move_current(true));
        assert!(strip.move_current(false));
        assert!(!strip.move_current(false), "the empty tail stays last");
    }

    #[test]
    fn removing_windows_moves_focus_sensibly() {
        let mut set = Set::new("dwindle");
        set.add_tiled(WindowId(1), area(), true);
        set.focus = Some(WindowId(1));
        set.add_tiled(WindowId(2), area(), true);
        set.focus = Some(WindowId(2));
        assert_eq!(set.remove(WindowId(2)), Some(WindowId(1)));
        assert_eq!(set.focus, Some(WindowId(1)));
        assert_eq!(set.remove(WindowId(1)), None);
        assert!(set.is_empty());
    }

    #[test]
    fn groups_take_new_windows_and_split_back() {
        let mut set = Set::new("dwindle");
        let t = set.add_tiled(WindowId(1), area(), true);
        set.focus = Some(WindowId(1));
        assert!(set.toggle_group(area()));
        assert!(set.tile(t).unwrap().grouped);
        // A new window joins the focused group as the active tab.
        assert_eq!(set.add_tiled(WindowId(2), area(), true), t);
        assert_eq!(set.tile(t).unwrap().active_window(), Some(WindowId(2)));
        assert_eq!(set.tiling.tiles().len(), 1);
        set.focus = Some(WindowId(2));
        assert_eq!(set.cycle_tab(true), Some(WindowId(1)));
        // Again: the focused window leaves for a tile of its own.
        assert!(set.toggle_group(area()));
        assert_eq!(set.tiling.tiles().len(), 2);
        assert_ne!(set.tile_of(WindowId(1)), Some(t));
    }

    #[test]
    fn toggling_in_a_group_takes_only_the_focused_window_out() {
        let mut set = Set::new("dwindle");
        let t = set.add_tiled(WindowId(1), area(), true);
        set.focus = Some(WindowId(1));
        assert!(set.toggle_group(area()));
        set.add_tiled(WindowId(2), area(), true);
        set.add_tiled(WindowId(3), area(), true);
        assert_eq!(set.tile(t).unwrap().windows.len(), 3);
        set.focus = Some(WindowId(2));
        assert!(set.toggle_group(area()));
        // Window 2 has a tile of its own; 1 and 3 are still a group.
        assert_eq!(set.tiles.len(), 2);
        assert_eq!(set.focus, Some(WindowId(2)));
        assert_ne!(set.tile_of(WindowId(2)), Some(t));
        assert_eq!(set.tile(t).unwrap().windows, vec![WindowId(1), WindowId(3)]);
        assert!(set.tile(t).unwrap().grouped);
        // A window alone in its tile: grouped, then plain again.
        assert!(set.toggle_group(area()));
        assert!(set.tile(set.tile_of(WindowId(2)).unwrap()).unwrap().grouped);
        assert!(set.toggle_group(area()));
        assert!(!set.tile(set.tile_of(WindowId(2)).unwrap()).unwrap().grouped);
    }

    #[test]
    fn dissolving_splits_the_whole_group() {
        let mut set = Set::new("dwindle");
        set.add_tiled(WindowId(1), area(), true);
        set.focus = Some(WindowId(1));
        assert!(set.toggle_group(area()));
        set.add_tiled(WindowId(2), area(), true);
        set.add_tiled(WindowId(3), area(), true);
        assert!(set.dissolve_group(area()));
        assert_eq!(set.tiles.len(), 3);
        assert!(set.tiles.iter().all(|tile| !tile.grouped && tile.windows.len() == 1));
        // Nothing grouped any more: nothing to do.
        assert!(!set.dissolve_group(area()));
    }

    #[test]
    fn join_and_pop() {
        let mut set = Set::new("dwindle");
        let a = set.add_tiled(WindowId(1), area(), false);
        set.focus = Some(WindowId(1));
        set.add_tiled(WindowId(2), area(), false);
        set.focus = Some(WindowId(2));
        // Window 2 (right) joins window 1's tile on the left.
        assert!(set.join_neighbor(Direction::Left, area(), 8.0));
        assert_eq!(set.tiles.len(), 1);
        assert_eq!(set.tile(a).unwrap().windows, vec![WindowId(1), WindowId(2)]);
        assert!(set.pop_from_group(area(), None));
        assert_eq!(set.tiles.len(), 2);
        assert_eq!(set.tile_of(WindowId(2)).map(|t| t != a), Some(true));
    }

    #[test]
    fn group_side_joins_or_leaves_that_way() {
        let mut set = Set::new("dwindle");
        let a = set.add_tiled(WindowId(1), area(), false);
        set.focus = Some(WindowId(1));
        set.add_tiled(WindowId(2), area(), false);
        set.focus = Some(WindowId(2));
        // Not in a group: into the neighbour's on the left.
        assert!(set.group_side(Direction::Left, area(), 8.0));
        assert_eq!(set.tile(a).unwrap().windows, vec![WindowId(1), WindowId(2)]);
        // In one: out of it, to the side asked (below the group's tile).
        assert!(set.group_side(Direction::Down, area(), 8.0));
        let rects = set.tiling.arrange(area(), 0.0);
        let rect = |w: u64| rects.iter().find(|(t, _)| Some(*t) == set.tile_of(WindowId(w))).map(|(_, r)| *r).unwrap();
        assert!(rect(2).loc.y > rect(1).loc.y && rect(2).loc.x == rect(1).loc.x, "{rects:?}");
        // Alone again, with no neighbour that way: nothing.
        assert!(!set.group_side(Direction::Down, area(), 8.0));
    }

    #[test]
    fn focus_goes_back_to_the_window_before() {
        let mut set = Set::new("dwindle");
        for id in 1..=3 {
            set.add_tiled(WindowId(id), area(), true);
        }
        // 2, then 1, then the new 4 had the focus.
        for id in [2, 1] {
            set.activate(WindowId(id));
            set.note_focus(WindowId(id));
        }
        set.add_tiled(WindowId(4), area(), true);
        set.activate(WindowId(4));
        set.note_focus(WindowId(4));
        assert_eq!(set.remove(WindowId(4)), Some(WindowId(1)));
        assert_eq!(set.focus, Some(WindowId(1)));
        assert_eq!(set.remove(WindowId(1)), Some(WindowId(2)));
        assert_eq!(set.focus, Some(WindowId(2)));
        // A window that wasn't focused leaves the focus where it is.
        assert_eq!(set.focus, Some(WindowId(2)));
        set.remove(WindowId(3));
        assert_eq!(set.focus, Some(WindowId(2)));
        assert_eq!(set.history, vec![WindowId(2)]);
    }

    #[test]
    fn closing_a_tab_activates_its_neighbour() {
        let mut set = Set::new("dwindle");
        let t = set.add_tiled(WindowId(1), area(), true);
        set.focus = Some(WindowId(1));
        set.toggle_group(area());
        set.add_tiled(WindowId(2), area(), true);
        set.add_tiled(WindowId(3), area(), true);
        set.activate(WindowId(3));
        assert_eq!(set.remove(WindowId(3)), Some(WindowId(2)));
        assert_eq!(set.tile(t).unwrap().active_window(), Some(WindowId(2)));
    }
}
