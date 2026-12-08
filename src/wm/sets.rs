//! Actions on the strip's sets and on the tiles and tabs of the staged set.

use super::ops::remembered_focus;
use super::{FocusTarget, WindowId, WorkspaceId};
use crate::config::action::{Direction, GroupCmd, PlaceCmd, SetTarget, StageCmd};
use crate::layout::pin;
use crate::layout::set::Tile;
use crate::layout::tiling::{Placement, Reach, Rect, edge_tile, neighbor, new_tiling};
use crate::state::Irin;

/// The pin order of the pinned board before (`up`) or after the one with `order`, among
/// `orders` (in any order).
fn pinned_neighbour(orders: &[u64], order: u64, up: bool) -> Option<u64> {
    let mut sorted = orders.to_vec();
    sorted.sort_unstable();
    let i = sorted.iter().position(|&o| o == order)?;
    if up { i.checked_sub(1).map(|j| sorted[j]) } else { sorted.get(i + 1).copied() }
}

impl Irin {
    /// The workspace keyboard actions apply to.
    fn action_workspace(&self) -> Option<WorkspaceId> {
        let output = self.active_output()?;
        self.focused_workspace_on(&output)
    }

    /// Re-arranges `ws` and focuses what its staged set remembers.
    pub(super) fn after_set_change(&mut self, ws: WorkspaceId) {
        self.arrange_workspace(ws);
        match self.workspace(ws).and_then(remembered_focus) {
            Some(id) => self.focus_window(id),
            None => {
                if self.focused_window().is_some_and(|id| self.window(id).is_some_and(|w| w.workspace == ws)) {
                    self.focus = FocusTarget::None;
                }
                self.refresh_focus();
            }
        }
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn stage_cmd(&mut self, cmd: StageCmd) {
        let Some(ws) = self.action_workspace() else { return };
        match cmd {
            StageCmd::Select(n) => {
                self.select_rail_entry(ws, n - 1);
            }
            StageCmd::Pin(pin) => self.pin_board(pin),
            // Through the rail as it shows: the pinned boards (which belong to every workspace)
            // are on the way, coming over when picked.
            StageCmd::CycleNext | StageCmd::CyclePrev => {
                if let Some(to) = self.rail_neighbour(ws, cmd == StageCmd::CycleNext) {
                    self.select_rail_entry(ws, to);
                }
            }
            StageCmd::ToggleLast => {
                let last = self.workspace(ws).and_then(|w| w.strip.last);
                if let Some(to) = super::boards::rail_position_of(&self.rail_entries(ws), last) {
                    self.select_rail_entry(ws, to);
                }
            }
            // A blank board right after this one (already on an empty one: that's it). Left
            // empty, it goes again once another board comes up.
            StageCmd::New => {
                let Some(strip) = self.workspace_mut(ws).map(|w| &mut w.strip) else { return };
                if strip.current().is_empty() {
                    return;
                }
                let index = strip.insert_board(strip.current + 1);
                strip.select(index);
                self.after_set_change(ws);
            }
        }
    }

    /// Stages the set at `index` of a workspace's strip (a click on its slot).
    /// A click on the board at `position` in `ws`'s rail (on its window `window`, if any): brings
    /// it up, bringing a pinned board over first.
    pub fn select_set(&mut self, ws: WorkspaceId, position: usize, window: Option<WindowId>) {
        if let Some(output) = self.showing_output(ws) {
            self.focused_output = Some(output);
        }
        self.select_rail_entry(ws, position);
        if let Some(id) = window.filter(|id| self.window(*id).is_some_and(|w| w.workspace == ws)) {
            self.focus_window(id);
        }
    }

    /// Focuses the tile next to the focused one in `dir`, a pinned tile included. Returns false
    /// when there is none.
    pub fn focus_dir(&mut self, dir: Direction) -> bool {
        let Some(ws) = self.action_workspace() else { return false };
        let Some(workspace) = self.workspace(ws) else { return false };
        let set = workspace.set();
        // From the focused tile (with nothing focused, the set's); a pinned tile isn't in the set.
        let from = match self.focused_window() {
            Some(id) => set.tile_of(id),
            None => set.focused_tile(),
        };
        let to = from.and_then(|from| set.neighbor_tile(from, dir, workspace.tiling_area, self.config.layout.gaps_in));
        let mut target = to.and_then(|t| set.tile(t)).and_then(Tile::active_window);
        // Into or out of a pinned tile: whatever tile on the stage lies that way.
        if target.is_none()
            && let Some(focused) = self.focused_window()
        {
            let shown = |id: WindowId| {
                workspace.pinned_tiles.iter().any(|p| p.id == id)
                    || set.tile_of(id).and_then(|t| set.tile(t)).is_some_and(|t| t.active_window() == Some(id))
            };
            let rects: Vec<(WindowId, Rect)> =
                workspace.placements.iter().filter(|p| p.is_live() && shown(p.id)).map(|p| (p.id, p.rect)).collect();
            target = neighbor(&rects, focused, dir);
        }
        // Floating windows are that way too: by their centres, as they overlap. From a floating
        // window every shown window counts; from a tile, the floats compete with its neighbour.
        if let Some(focused) = self.focused_window()
            && let Some(from) = workspace.placements.iter().find(|p| p.id == focused).map(|p| p.rect)
        {
            let floats: Vec<(WindowId, Rect)> = workspace
                .placements
                .iter()
                .filter(|p| p.is_live() && (set.floating.contains(&p.id) || workspace.pinned_floating.contains(&p.id)))
                .map(|p| (p.id, p.rect))
                .collect();
            let focused_floats = floats.iter().any(|(id, _)| *id == focused);
            if focused_floats {
                let shown = |id: WindowId| {
                    workspace.pinned_tiles.iter().any(|p| p.id == id)
                        || set.tile_of(id).and_then(|t| set.tile(t)).is_some_and(|t| t.active_window() == Some(id))
                        || floats.iter().any(|(f, _)| *f == id)
                };
                let rects: Vec<(WindowId, Rect)> =
                    workspace.placements.iter().filter(|p| p.is_live() && shown(p.id)).map(|p| (p.id, p.rect)).collect();
                target = crate::layout::tiling::toward(&rects, focused, dir);
            } else if !floats.is_empty() {
                let score = |id: WindowId, cone: bool| {
                    workspace
                        .placements
                        .iter()
                        .find(|p| p.id == id)
                        .and_then(|p| crate::layout::tiling::toward_score(from, p.rect, dir, cone))
                };
                let float = floats.iter().filter_map(|(id, _)| score(*id, true).map(|s| (*id, s))).min_by(|a, b| a.1.total_cmp(&b.1));
                let tile = target.map(|id| (id, score(id, false).unwrap_or(f64::MAX)));
                target = match (tile, float) {
                    (Some(t), Some(f)) if f.1 < t.1 => Some(f.0),
                    (Some(t), _) => Some(t.0),
                    (None, f) => f.map(|f| f.0),
                };
            }
        }
        match target {
            Some(id) => {
                self.focus_window(id);
                true
            }
            None => false,
        }
    }

    /// Focuses the tile above or below (`focus_dir`); past the set's edge, stages the set above or
    /// below (as `stage cycle-prev|next`) with the window it remembers focused; one that remembers
    /// none gets its tile at the edge it was entered from, nearest to where the focus was.
    pub fn focus_or_set(&mut self, dir: Direction) {
        if self.focus_dir(dir) {
            return;
        }
        let Some(ws) = self.action_workspace() else { return };
        let near_x = self.focused_window().and_then(|id| self.placement(id)).map(|p| p.rect.loc.x + p.rect.size.w / 2.0);
        let down = dir == Direction::Down;
        let gap = self.config.layout.gaps_in;
        // The rail's next board, a pinned one included (it comes over).
        let Some(to) = self.rail_neighbour(ws, down) else { return };
        if !self.raise_rail_entry(ws, to) {
            return;
        }
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let area = workspace.tiling_area;
        let set = workspace.set_mut();
        let remembers = set.focus.is_some_and(|id| set.contains(id));
        let rects = set.tiling.arrange(area, gap);
        if !remembers && let Some(id) = edge_tile(&rects, down, near_x).and_then(|t| set.tile(t)).and_then(Tile::active_window) {
            set.focus = Some(id);
        }
        self.after_set_change(ws);
    }

    /// Cycles focus through the staged set: tiles in order, pinned tiles, then floating windows.
    pub fn focus_cycle(&mut self, forward: bool) {
        let Some(ws) = self.action_workspace() else { return };
        let Some(workspace) = self.workspace(ws) else { return };
        let set = workspace.set();
        let order: Vec<WindowId> = set
            .ordered_tiles()
            .into_iter()
            .filter_map(Tile::active_window)
            .chain(workspace.pinned_tiles.iter().map(|p| p.id))
            .chain(set.floating.iter().copied())
            .collect();
        if order.is_empty() {
            return;
        }
        let current = self.focused_window().and_then(|f| order.iter().position(|w| *w == f));
        let next = match current {
            Some(i) if forward => (i + 1) % order.len(),
            Some(i) => (i + order.len() - 1) % order.len(),
            None => 0,
        };
        self.focus_window(order[next]);
    }

    /// Swaps the focused tile with its neighbour in `dir`; a pinned tile moves its band instead
    /// (see `pin::moved`).
    /// Returns whether it moved.
    pub fn move_dir(&mut self, dir: Direction) -> bool {
        let Some(id) = self.focused_window() else { return false };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return false };
        let gap = self.config.layout.gaps_in;
        if let Some((index, area)) = self.pinned_band(ws, id) {
            let window = self.placement(id).map(|p| p.rect).unwrap_or(area);
            let hints = self.size_hints(id);
            let Some(workspace) = self.workspace_mut(ws) else { return false };
            let Some(moved) = pin::moved(workspace.pinned_tiles[index], dir, window, area, hints) else { return false };
            workspace.pinned_tiles[index] = moved;
            self.arrange_workspace(ws);
            return true;
        }
        let Some(workspace) = self.workspace_mut(ws) else { return false };
        let stage = workspace.tiling_area;
        let set = workspace.set_mut();
        let Some(from) = set.tile_of(id) else { return false };
        let Some(to) = set.neighbor_tile(from, dir, stage, gap) else { return false };
        set.tiling.swap(from, to);
        self.arrange_workspace(ws);
        true
    }

    /// `move-or-board up|down`: swaps the focused tile with the one above or below; past the
    /// board's edge (or for a floating window), the window goes to the board above or below and
    /// the focus follows. A pinned window only moves within its band.
    pub fn move_or_board(&mut self, dir: Direction) {
        let Some(id) = self.focused_window() else { return };
        let pinned = self.window(id).and_then(|w| self.workspace(w.workspace)).is_some_and(|w| w.is_pinned(id));
        if self.move_dir(dir) || pinned {
            return;
        }
        let target = if dir == Direction::Up { SetTarget::Prev } else { SetTarget::Next };
        self.move_to_set(target, false);
    }

    /// Moves the focused tile's edge in `dir` by `px` (negative shrinks). A band's inner edge
    /// moves like any split line: from a pinned tile, or from a tile beside it; along its band a
    /// pinned tile resizes like a tile. A floating window's edges move within the work area.
    pub fn resize_dir(&mut self, dir: Direction, px: f64) {
        let Some(id) = self.focused_window() else { return };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if let Some((index, area)) = self.pinned_band(ws, id) {
            let hints = self.size_hints(id);
            let Some(workspace) = self.workspace_mut(ws) else { return };
            let pin = &mut workspace.pinned_tiles[index];
            let band = pin::band_length(pin.side, area);
            if pin::push_edge(pin, dir, px, area, hints) || pin::resize_along(pin, dir, px, band, hints) {
                self.arrange_workspace(ws);
            }
            return;
        }
        if self.window(id).is_some_and(|w| w.floating) {
            self.resize_floating(id, dir, px);
            return;
        }
        // Only a tile of the set borders a band (a floating window may just touch the edge).
        let tiled = self.workspace(ws).is_some_and(|w| w.set().tile_of(id).is_some());
        let rect = self.placement(id).map(|p| p.rect).filter(|_| tiled);
        // The tile's edge facing `dir` first, else the one behind it, as the tiling does.
        let facing = rect.and_then(|r| self.band_beside(ws, r, dir));
        let behind = rect.and_then(|r| self.band_beside(ws, r, pin::opposite(dir)));
        if let Some(index) = facing
            && self.push_band(ws, index, dir, px)
        {
            return;
        }
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.tiling_area;
        let set = workspace.set_mut();
        let Some(tile) = set.tile_of(id) else { return };
        // With no other tile in its row (or column), the tile shrinks and leaves empty space
        // instead: room a window pinned from here keeps in every other set.
        if set.tiling.resize(tile, dir, px, stage) || set.tiling.open_gap(tile, dir, px, stage) {
            self.arrange_workspace(ws);
        } else if let Some(index) = behind {
            self.push_band(ws, index, dir, px);
        }
    }

    /// Moves a floating window's edge in `dir` within its output's work area, or the opposite
    /// edge the same way when it's already at the work area's edge.
    fn resize_floating(&mut self, id: WindowId, dir: Direction, px: f64) {
        let Some(mapped) = self.window(id) else { return };
        let (ws, Some(rect)) = (mapped.workspace, mapped.float_rect) else { return };
        let bounds = self.workspace_output(ws).and_then(|o| self.output_state(&o)).map_or(rect, |o| o.work_area);
        let resized = crate::layout::resize_floating(rect, dir, px.round() as i32, bounds, self.size_hints(id));
        if resized == rect {
            return;
        }
        if let Some(w) = self.window_mut(id) {
            w.float_rect = Some(resized);
        }
        self.arrange_workspace(ws);
    }

    /// The index of a pinned tile in its workspace, and the area its band is taken from.
    fn pinned_band(&self, ws: WorkspaceId, id: WindowId) -> Option<(usize, Rect)> {
        let workspace = self.workspace(ws)?;
        let index = workspace.pinned_tiles.iter().position(|p| p.id == id)?;
        Some((index, pin::area_before(workspace.stage, &workspace.pinned_tiles, index, self.config.layout.gaps_in)))
    }

    /// The band whose inner edge is the edge of `rect` (a tile) on `side`, if any: the last band
    /// on that side borders the area the sets tile.
    fn band_beside(&self, ws: WorkspaceId, rect: Rect, side: Direction) -> Option<usize> {
        let workspace = self.workspace(ws)?;
        let area = workspace.tiling_area;
        let touches = match side {
            Direction::Left => (rect.loc.x - area.loc.x).abs() < 1.0,
            Direction::Right => (rect.loc.x + rect.size.w - (area.loc.x + area.size.w)).abs() < 1.0,
            Direction::Up => (rect.loc.y - area.loc.y).abs() < 1.0,
            Direction::Down => (rect.loc.y + rect.size.h - (area.loc.y + area.size.h)).abs() < 1.0,
        };
        if !touches {
            return None;
        }
        workspace.pinned_tiles.iter().rposition(|p| p.side == side)
    }

    /// Moves the inner edge of the band at `index` by `px` toward `dir`.
    fn push_band(&mut self, ws: WorkspaceId, index: usize, dir: Direction, px: f64) -> bool {
        let gap = self.config.layout.gaps_in;
        let Some(workspace) = self.workspace(ws) else { return false };
        let area = pin::area_before(workspace.stage, &workspace.pinned_tiles, index, gap);
        let hints = self.size_hints(workspace.pinned_tiles[index].id);
        let Some(workspace) = self.workspace_mut(ws) else { return false };
        let changed = pin::push_edge(&mut workspace.pinned_tiles[index], dir, px, area, hints);
        if changed {
            self.arrange_workspace(ws);
        }
        changed
    }

    pub fn toggle_split(&mut self) {
        let Some(id) = self.focused_window() else { return };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let Some(set) = self.workspace_mut(ws).map(|w| w.set_mut()) else { return };
        let Some(tile) = set.tile_of(id) else { return };
        if set.tiling.toggle_split(tile) {
            self.arrange_workspace(ws);
        }
    }

    /// `place`: where the next window opens next to the staged set's focused tile (the one it
    /// would split). Another side halves the tile on that side; the same side again toggles to
    /// sharing with the neighbour that way, when there is one, and back.
    pub fn place_cmd(&mut self, cmd: PlaceCmd) {
        if matches!(cmd, PlaceCmd::Show | PlaceCmd::Hide) {
            self.placing_force(cmd == PlaceCmd::Show);
            return;
        }
        let Some(ws) = self.action_workspace() else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let set = workspace.set_mut();
        // An empty set: the window fills the stage whatever the side.
        let Some(id) = set.focused_tile() else { return self.placement_changed(ws) };
        let place = match cmd {
            PlaceCmd::Show | PlaceCmd::Hide => return,
            PlaceCmd::Clear => None,
            PlaceCmd::Side(side) => {
                let current = set.tile(id).and_then(|t| t.place);
                let reach = match current {
                    Some(Placement { side: s, reach: Reach::Half }) if s == side && set.tiling.can_share(id, side) => {
                        Reach::Share
                    }
                    _ => Reach::Half,
                };
                Some(Placement { side, reach })
            }
        };
        if let Some(tile) = set.tile_mut(id) {
            tile.place = place;
        }
        self.placement_changed(ws);
    }

    /// A tile's `place` changed: the indicator shows the new spot at once.
    fn placement_changed(&mut self, ws: WorkspaceId) {
        self.placing_poke();
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    /// Switches the staged set to another tiling algorithm, keeping the tile order.
    pub fn set_layout(&mut self, name: &str) {
        let Some(ws) = self.action_workspace() else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.tiling_area;
        let set = workspace.set_mut();
        let mut tiling = new_tiling(name);
        let mut previous = None;
        for tile in set.tiling.tiles() {
            tiling.insert(tile, previous, stage);
            previous = Some(tile);
        }
        set.tiling = tiling;
        self.arrange_workspace(ws);
    }

    pub fn group_cmd(&mut self, cmd: GroupCmd) {
        let Some(ws) = self.action_workspace() else { return };
        let gap = self.config.layout.gaps_in;
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.tiling_area;
        let set = workspace.set_mut();
        let changed = match cmd {
            GroupCmd::Toggle => set.toggle_group(stage),
            GroupCmd::Dissolve => set.dissolve_group(stage),
            GroupCmd::Pop(side) => set.pop_from_group(stage, side),
            GroupCmd::Side(dir) => set.group_side(dir, stage, gap),
            GroupCmd::Next => set.cycle_tab(true).is_some(),
            GroupCmd::Prev => set.cycle_tab(false).is_some(),
            GroupCmd::Add(dir) => set.join_neighbor(dir, stage, gap),
        };
        if changed {
            self.after_set_change(ws);
        }
    }

    /// Activates a tab (a click on a titlebar).
    pub fn activate_tab(&mut self, id: WindowId) {
        self.focus_window(id);
    }

    /// Moves the focused window to another set of its workspace.
    pub fn move_to_set(&mut self, target: SetTarget, silent: bool) {
        let Some(id) = self.focused_window() else { return };
        self.unpin(id);
        let Some(mapped) = self.window(id) else { return };
        let (ws, floating) = (mapped.workspace, mapped.floating);
        // By its place in the rail; a pinned board elsewhere comes over first.
        let chosen = match target {
            SetTarget::Index(n) => match self.rail_entry_index(ws, n - 1) {
                Some(index) => Some(index),
                None => return,
            },
            _ => None,
        };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.tiling_area;
        let strip = &mut workspace.strip;
        let Some(from) = strip.set_of_window(id) else { return };
        let last = strip.sets.len() - 1;
        let to = match target {
            SetTarget::Index(_) => chosen.unwrap_or(last),
            SetTarget::Next => (from + 1).min(last),
            SetTarget::Prev if from > 0 => from - 1,
            SetTarget::Prev => return,
            // A new board right after this one.
            SetTarget::New => strip.insert_board(from + 1),
        };
        if to == from {
            return;
        }
        strip.sets[from].remove(id);
        let set = &mut strip.sets[to];
        let to_id = set.id;
        if floating {
            set.add_floating(id);
        } else {
            set.add_tiled(id, stage, false);
        }
        set.focus = Some(id);
        if silent {
            strip.normalize();
        } else if let Some(index) = strip.index_of(to_id) {
            strip.select(index);
        }
        if let Some(w) = self.window_mut(id) {
            w.fullscreen = false;
            w.maximized = false;
        }
        self.after_set_change(ws);
    }

    /// Moves the staged set one place up or down the rail. A pinned one changes places with the
    /// pinned one next to it (they lead every workspace's rail, in their own order).
    pub fn set_move(&mut self, dir: Direction) {
        let Some(ws) = self.action_workspace() else { return };
        let up = dir == Direction::Up;
        if let Some(order) = self.workspace(ws).and_then(|w| w.strip.current().pinned) {
            if self.move_pinned(order, up) {
                self.arrange_all();
            }
            return;
        }
        if self.workspace_mut(ws).is_some_and(|w| w.strip.move_current(up)) {
            self.arrange_workspace(ws);
        }
    }

    /// Swaps the pinned board with pin order `order` with the pinned one before (`up`) or after it.
    fn move_pinned(&mut self, order: u64, up: bool) -> bool {
        let orders: Vec<u64> =
            self.workspaces.iter().filter(|w| !w.is_special()).flat_map(|w| w.strip.sets.iter().filter_map(|s| s.pinned)).collect();
        let Some(other) = pinned_neighbour(&orders, order, up) else { return false };
        for workspace in self.workspaces.iter_mut().filter(|w| !w.is_special()) {
            for set in &mut workspace.strip.sets {
                set.pinned = match set.pinned {
                    Some(o) if o == order => Some(other),
                    Some(o) if o == other => Some(order),
                    keep => keep,
                };
            }
            workspace.strip.normalize();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_boards_change_places_with_their_neighbours() {
        let orders = [7, 2, 5];
        assert_eq!(pinned_neighbour(&orders, 5, true), Some(2));
        assert_eq!(pinned_neighbour(&orders, 5, false), Some(7));
        assert_eq!(pinned_neighbour(&orders, 2, true), None, "the first stays first");
        assert_eq!(pinned_neighbour(&orders, 7, false), None, "the last pinned one stays above the others");
        assert_eq!(pinned_neighbour(&orders, 9, true), None);
    }
}
