//! Actions on the strip's sets and on the tiles and tabs of the staged set.

use super::ops::remembered_focus;
use super::{FocusTarget, WindowId, WorkspaceId};
use crate::config::action::{Direction, GroupCmd, SetTarget, StageCmd};
use crate::layout::set::Tile;
use crate::layout::tiling::new_tiling;
use crate::state::Lebedia;

impl Lebedia {
    /// The workspace keyboard actions apply to.
    fn action_workspace(&self) -> Option<WorkspaceId> {
        let output = self.active_output()?;
        self.focused_workspace_on(&output)
    }

    /// Re-arranges `ws` and focuses what its staged set remembers.
    fn after_set_change(&mut self, ws: WorkspaceId) {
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
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let changed = match cmd {
            StageCmd::CycleNext => workspace.strip.cycle(true),
            StageCmd::CyclePrev => workspace.strip.cycle(false),
            StageCmd::ToggleLast => workspace.strip.toggle_last(),
            StageCmd::Select(n) => workspace.strip.select(n - 1),
        };
        if changed {
            self.after_set_change(ws);
        }
    }

    /// Stages the set at `index` of a workspace's strip (a click on its slot).
    pub fn select_set(&mut self, ws: WorkspaceId, index: usize) {
        if let Some(output) = self.showing_output(ws) {
            self.focused_output = Some(output);
        }
        if self.workspace_mut(ws).is_some_and(|w| w.strip.select(index)) {
            self.after_set_change(ws);
        }
    }

    /// Focuses the tile next to the focused one in `dir`. Returns false when there is none.
    pub fn focus_dir(&mut self, dir: Direction) -> bool {
        let Some(ws) = self.action_workspace() else { return false };
        let Some(workspace) = self.workspace(ws) else { return false };
        let set = workspace.set();
        let from = self.focused_window().and_then(|id| set.tile_of(id)).or_else(|| set.focused_tile());
        let Some(from) = from else { return false };
        let to = set.neighbor_tile(from, dir, workspace.stage, self.config.layout.gaps_in);
        match to.and_then(|t| set.tile(t)).and_then(Tile::active_window) {
            Some(id) => {
                self.focus_window(id);
                true
            }
            None => false,
        }
    }

    /// Cycles focus through the staged set: tiles in order, then floating windows.
    pub fn focus_cycle(&mut self, forward: bool) {
        let Some(ws) = self.action_workspace() else { return };
        let Some(workspace) = self.workspace(ws) else { return };
        let set = workspace.set();
        let order: Vec<WindowId> = set
            .ordered_tiles()
            .into_iter()
            .filter_map(Tile::active_window)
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

    /// Swaps the focused tile with its neighbour in `dir`.
    pub fn move_dir(&mut self, dir: Direction) {
        let Some(id) = self.focused_window() else { return };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let gap = self.config.layout.gaps_in;
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.stage;
        let set = workspace.set_mut();
        let Some(from) = set.tile_of(id) else { return };
        let Some(to) = set.neighbor_tile(from, dir, stage, gap) else { return };
        set.tiling.swap(from, to);
        self.arrange_workspace(ws);
    }

    /// Moves the focused tile's edge in `dir` by `px` (negative shrinks).
    pub fn resize_dir(&mut self, dir: Direction, px: f64) {
        let Some(id) = self.focused_window() else { return };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.stage;
        let set = workspace.set_mut();
        let Some(tile) = set.tile_of(id) else { return };
        if set.tiling.resize(tile, dir, px, stage) {
            self.arrange_workspace(ws);
        }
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

    /// Switches the staged set to another tiling algorithm, keeping the tile order.
    pub fn set_layout(&mut self, name: &str) {
        let Some(ws) = self.action_workspace() else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.stage;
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
        let stage = workspace.stage;
        let set = workspace.set_mut();
        let changed = match cmd {
            GroupCmd::Toggle => set.toggle_group(stage),
            GroupCmd::Pop => set.pop_from_group(stage),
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
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let stage = workspace.stage;
        let strip = &mut workspace.strip;
        let Some(from) = strip.set_of_window(id) else { return };
        let last = strip.sets.len() - 1;
        let to = match target {
            SetTarget::Index(n) => (n - 1).min(last),
            SetTarget::Next => (from + 1).min(last),
            SetTarget::Prev if from > 0 => from - 1,
            SetTarget::Prev => return,
            SetTarget::New => last,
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

    /// Moves the staged set one place up or down the strip.
    pub fn set_move(&mut self, dir: Direction) {
        let Some(ws) = self.action_workspace() else { return };
        let up = dir == Direction::Up;
        if self.workspace_mut(ws).is_some_and(|w| w.strip.move_current(up)) {
            self.arrange_workspace(ws);
        }
    }
}
