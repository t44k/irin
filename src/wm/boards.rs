//! Boards pinned to every workspace: they lead every regular workspace's rail, upright. A pinned
//! board lives in one workspace at a time; another workspace's rail shows it as a ghost, and
//! bringing it up there brings it (and its windows) over.

use super::{WindowId, WorkspaceId};
use crate::layout::set::{Set, SetId, next_pin};
use crate::layout::tiling::Rect;
use crate::state::Oppas;

/// One board in a workspace's rail, in the order it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RailEntry {
    pub set: SetId,
    /// The workspace it lives in (another one for a ghost).
    pub owner: WorkspaceId,
    /// Its index in the owner's strip.
    pub index: usize,
    pub pinned: bool,
}

/// The rail position one on from `current` among `len` boards, round at the ends (as the
/// rail shows them: pinned boards first); None with fewer than two.
pub fn rail_step(len: usize, current: usize, forward: bool) -> Option<usize> {
    if len < 2 {
        return None;
    }
    let current = current.min(len - 1);
    Some(if forward { (current + 1) % len } else { (current + len - 1) % len })
}

/// Where `set` is in a rail, wherever it lives.
pub fn rail_position_of(entries: &[RailEntry], set: Option<SetId>) -> Option<usize> {
    let set = set?;
    entries.iter().position(|e| e.set == set)
}

/// What a ghost board looks like in a rail: its windows' parts of the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct GhostView {
    pub set: SetId,
    /// Each window and its rect normalised to the canvas.
    pub previews: Vec<(WindowId, Rect)>,
}

impl Oppas {
    /// The boards `ws`'s rail shows: every pinned board of a regular workspace (in pin order),
    /// then its own others. A special workspace shows only its own.
    pub fn rail_entries(&self, ws: WorkspaceId) -> Vec<RailEntry> {
        let Some(workspace) = self.workspace(ws) else { return Vec::new() };
        let own = |pinned: bool| {
            workspace.strip.sets.iter().enumerate().filter(move |(_, s)| s.pinned.is_some() == pinned).map(move |(index, s)| RailEntry {
                set: s.id,
                owner: ws,
                index,
                pinned,
            })
        };
        if workspace.is_special() {
            return workspace.strip.sets.iter().enumerate().map(|(index, s)| RailEntry { set: s.id, owner: ws, index, pinned: false }).collect();
        }
        let mut pinned: Vec<(u64, RailEntry)> = self
            .workspaces
            .iter()
            .filter(|w| !w.is_special())
            .flat_map(|w| {
                w.strip.sets.iter().enumerate().filter_map(move |(index, s)| {
                    s.pinned.map(|order| (order, RailEntry { set: s.id, owner: w.id, index, pinned: true }))
                })
            })
            .collect();
        pinned.sort_by_key(|(order, _)| *order);
        pinned.into_iter().map(|(_, e)| e).chain(own(false)).collect()
    }

    /// Whether a window is pinned: by itself (in every board) or with its board.
    pub fn window_pinned(&self, id: WindowId) -> bool {
        let Some(workspace) = self.window(id).and_then(|w| self.workspace(w.workspace)) else { return false };
        workspace.is_pinned(id) || workspace.strip.sets.iter().any(|s| s.pinned.is_some() && s.contains(id))
    }

    /// Whether the last board in the rail is `ws`'s empty one (which squeezes into a bar first).
    pub fn rail_tail_empty(&self, ws: WorkspaceId, entries: &[RailEntry]) -> bool {
        entries.last().is_some_and(|e| {
            e.owner == ws && self.workspace(ws).and_then(|w| w.strip.sets.get(e.index)).is_some_and(|s| s.is_empty())
        })
    }

    /// Where `ws`'s current board is in its rail.
    pub fn rail_current(&self, ws: WorkspaceId, entries: &[RailEntry]) -> usize {
        let current = self.workspace(ws).map(|w| w.set().id);
        entries.iter().position(|e| Some(e.set) == current).unwrap_or(0)
    }

    /// Brings the pinned board `set` from workspace `from` over to `to` (its windows along).
    /// Returns its index in `to`'s strip.
    pub fn bring_board(&mut self, set: SetId, from: WorkspaceId, to: WorkspaceId) -> Option<usize> {
        if from == to {
            return self.workspace(to)?.strip.index_of(set);
        }
        let source = self.workspace_mut(from)?;
        let index = source.strip.index_of(set)?;
        let strip = &mut source.strip;
        let board = strip.sets.remove(index);
        if strip.current > index || (strip.current == index && strip.current >= strip.sets.len()) {
            strip.current = strip.current.saturating_sub(1);
        }
        strip.normalize();
        let windows: Vec<WindowId> = board.windows().collect();
        let target = self.workspace_mut(to)?;
        target.strip.sets.push(board);
        target.strip.normalize();
        let index = target.strip.index_of(set);
        for id in windows {
            if let Some(w) = self.window_mut(id) {
                w.workspace = to;
            }
        }
        self.arrange_workspace(from);
        if let Some(output) = self.showing_output(from) {
            self.queue_redraw(&output);
        }
        index
    }

    /// Makes the board at `position` in `ws`'s rail (past the end: the empty one) the current
    /// one, bringing a pinned board over from where it lives; nothing re-arranged or focused yet.
    /// Returns whether anything changed.
    pub(crate) fn raise_rail_entry(&mut self, ws: WorkspaceId, position: usize) -> bool {
        let entries = self.rail_entries(ws);
        let Some(entry) = entries.get(position).or(entries.last()).copied() else { return false };
        let Some(index) = self.bring_board(entry.set, entry.owner, ws) else { return false };
        let changed = entry.owner != ws;
        let selected = self.workspace_mut(ws).is_some_and(|w| w.strip.select(index));
        changed || selected
    }

    /// Brings up the board at `position` in `ws`'s rail (past the end: the empty one), bringing a
    /// pinned board over from where it lives. Returns whether anything changed.
    pub fn select_rail_entry(&mut self, ws: WorkspaceId, position: usize) -> bool {
        let changed = self.raise_rail_entry(ws, position);
        if changed {
            self.after_set_change(ws);
        }
        changed
    }

    /// The board one on from the current one in `ws`'s rail (pinned boards included), round at
    /// the ends: `board cycle-next|prev`, `focus-or-board` past the edge, swipes.
    pub fn rail_neighbour(&self, ws: WorkspaceId, forward: bool) -> Option<usize> {
        let entries = self.rail_entries(ws);
        rail_step(entries.len(), self.rail_current(ws, &entries), forward)
    }

    /// Whether the board at `position` in `ws`'s rail is the one up on its canvas.
    pub fn rail_entry_is_up(&self, ws: WorkspaceId, position: usize) -> bool {
        let Some(workspace) = self.workspace(ws) else { return false };
        self.is_visible(ws)
            && self.rail_entries(ws).get(position).is_some_and(|e| e.owner == ws && e.index == workspace.strip.current)
    }

    /// The index in `ws`'s strip of the board at `position` in its rail, bringing a pinned one
    /// over first (`move-to-board N`).
    pub fn rail_entry_index(&mut self, ws: WorkspaceId, position: usize) -> Option<usize> {
        let entries = self.rail_entries(ws);
        let entry = entries.get(position).or(entries.last()).copied()?;
        self.bring_board(entry.set, entry.owner, ws)
    }

    /// `board pin|unpin|toggle-pin` on the board up on the active workspace (not the empty one,
    /// not on a special workspace).
    pub fn pin_board(&mut self, pin: Option<bool>) {
        let Some(output) = self.active_output() else { return };
        let Some(ws) = self.output_state(&output).map(|o| o.workspace) else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let set = workspace.set_mut();
        if set.is_empty() {
            return;
        }
        let pinned = pin.unwrap_or(set.pinned.is_none());
        if pinned == set.pinned.is_some() {
            return;
        }
        set.pinned = pinned.then(next_pin);
        tracing::info!("board {}pinned", if pinned { "" } else { "un" });
        workspace.strip.normalize();
        // Every regular workspace's rail shows it (or stops).
        self.arrange_all();
        self.queue_redraw_all();
    }

    /// The previews of the ghost boards in `ws`'s rail, laid out in its tiling `area`.
    pub fn ghost_views(&self, ws: WorkspaceId, area: Rect, stage: Rect) -> Vec<GhostView> {
        self.rail_entries(ws)
            .into_iter()
            .filter(|e| e.owner != ws)
            .filter_map(|e| {
                let set = self.workspace(e.owner)?.strip.sets.get(e.index)?;
                Some(GhostView { set: e.set, previews: self.board_view(set, area, stage) })
            })
            .collect()
    }

    /// A board's windows as a preview shows them, bottom to top: each one's part of the canvas
    /// `stage` when tiled in `area`, the floating ones where they float.
    pub fn board_view(&self, set: &Set, area: Rect, stage: Rect) -> Vec<(WindowId, Rect)> {
        let gap = self.config.layout.gaps_in;
        let normalize = |r: Rect| {
            Rect::new(
                ((r.loc.x - stage.loc.x) / stage.size.w.max(1.0), (r.loc.y - stage.loc.y) / stage.size.h.max(1.0)).into(),
                (r.size.w / stage.size.w.max(1.0), r.size.h / stage.size.h.max(1.0)).into(),
            )
        };
        let mut previews: Vec<(WindowId, Rect)> = set
            .tiling
            .arrange(area, gap)
            .into_iter()
            .filter_map(|(tile, rect)| set.tile(tile).and_then(|t| t.active_window()).map(|w| (w, normalize(rect))))
            .collect();
        previews.extend(set.floating.iter().filter_map(|id| {
            let rect = self.window(*id)?.float_rect?.to_f64();
            Some((*id, normalize(rect)))
        }));
        previews
    }

    /// The board with id `set`, wherever it lives, and its workspace.
    pub fn find_set(&self, set: SetId) -> Option<(WorkspaceId, &Set)> {
        self.workspaces.iter().find_map(|w| w.strip.sets.iter().find(|s| s.id == set).map(|s| (w.id, s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(set: u64, owner: u64, pinned: bool) -> RailEntry {
        RailEntry { set: SetId(set), owner: WorkspaceId(owner), index: 0, pinned }
    }

    #[test]
    fn the_rail_steps_round_with_pinned_boards_on_the_way() {
        assert_eq!(rail_step(3, 0, true), Some(1));
        assert_eq!(rail_step(3, 2, true), Some(0), "round at the end");
        assert_eq!(rail_step(3, 0, false), Some(2), "and at the start");
        assert_eq!(rail_step(1, 0, true), None, "nowhere to go");
        assert_eq!(rail_step(3, 9, true), Some(0), "a stale position counts as the last");
        // A pinned board living in workspace 2 leads workspace 1's rail.
        let entries = [entry(7, 2, true), entry(1, 1, false), entry(2, 1, false)];
        assert_eq!(rail_position_of(&entries, Some(SetId(7))), Some(0));
        assert_eq!(rail_position_of(&entries, Some(SetId(9))), None);
        assert_eq!(rail_position_of(&entries, None), None);
    }
}
