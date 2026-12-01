//! Super+Tab: every workspace as a column of its boards (in rail order), side by side, each
//! column's current board in the middle row. Up and down slide the selected column under the
//! selection, which stays in the middle row; left and right move it to another column. Letting
//! go of Super brings up the board picked.

use super::WorkspaceId;
use crate::layout::set::SetId;
use crate::state::Oppas;

/// A workspace's boards as the overview shows them.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub ws: WorkspaceId,
    /// Its rail's boards, top to bottom (pinned ones first, the empty one last).
    pub sets: Vec<SetId>,
    /// The board in the middle row.
    pub row: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub columns: Vec<Column>,
    /// The selected column.
    pub col: usize,
}

impl Overview {
    pub fn new(columns: Vec<Column>, col: usize) -> Overview {
        let col = col.min(columns.len().saturating_sub(1));
        Overview { columns, col }
    }

    /// The selected column's board above (`up`) or below, stopping at its ends.
    pub fn shift(&mut self, up: bool) {
        let Some(column) = self.columns.get_mut(self.col) else { return };
        column.row = if up { column.row.saturating_sub(1) } else { (column.row + 1).min(column.sets.len().saturating_sub(1)) };
    }

    /// The next column to the right (`right`) or left; `wrap` goes round at the ends (Tab).
    pub fn move_col(&mut self, right: bool, wrap: bool) {
        let n = self.columns.len();
        if n == 0 {
            return;
        }
        self.col = match (right, wrap) {
            (true, true) => (self.col + 1) % n,
            (false, true) => (self.col + n - 1) % n,
            (true, false) => (self.col + 1).min(n - 1),
            (false, false) => self.col.saturating_sub(1),
        };
    }

    /// The workspace and board picked.
    pub fn selected(&self) -> Option<(WorkspaceId, SetId)> {
        let column = self.columns.get(self.col)?;
        Some((column.ws, *column.sets.get(column.row)?))
    }
}

impl Oppas {
    /// The overview's columns: every regular workspace (in number order) with its rail's boards,
    /// and where the active output's workspace is among them.
    pub(super) fn overview_columns(&self) -> (Vec<Column>, usize) {
        let current = self.active_output().and_then(|o| self.output_state(&o)).map(|o| o.workspace);
        let mut col = 0;
        let columns = self
            .workspaces
            .iter()
            .filter(|w| !w.is_special())
            .enumerate()
            .map(|(i, w)| {
                if Some(w.id) == current {
                    col = i;
                }
                let entries = self.rail_entries(w.id);
                let row = self.rail_current(w.id, &entries);
                Column { ws: w.id, sets: entries.iter().map(|e| e.set).collect(), row }
            })
            .collect();
        (columns, col)
    }

    /// Brings up board `set` of workspace `ws` the way the overview does: the workspace comes up
    /// (sliding over), then the board, with the window it last had focused.
    pub(super) fn bring_up_board(&mut self, ws: WorkspaceId, set: SetId) {
        let Some(home) = self.workspace(ws).map(|w| w.output.clone()) else { return };
        self.focus_by_pointer = false;
        let output = self.showing_output(ws).or(home).or_else(|| self.active_output());
        // A special workspace shown there steps aside.
        if let Some(output) = &output
            && self.output_state(output).is_some_and(|o| o.special.is_some())
        {
            self.hide_special(output);
        }
        let was_visible = self.is_visible(ws);
        self.switch_to_workspace(ws);
        let entries = self.rail_entries(ws);
        // Boards may have moved since the overview opened: found again by id (or the empty one).
        let position = entries.iter().position(|e| e.set == set).unwrap_or(entries.len().saturating_sub(1));
        self.select_rail_entry(ws, position);
        // The workspace slides in already showing that board: no morphs inside the slide.
        if !was_visible && let Some(workspace) = self.workspace(ws) {
            let windows: Vec<_> = workspace.strip.windows().collect();
            self.animations.forget_moves(windows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(ws: u64, sets: &[u64], row: usize) -> Column {
        Column { ws: WorkspaceId(ws), sets: sets.iter().map(|&n| SetId(n)).collect(), row }
    }

    #[test]
    fn rows_stop_at_the_ends() {
        let mut o = Overview::new(vec![column(1, &[10, 11, 12], 1)], 0);
        o.shift(true);
        o.shift(true);
        assert_eq!(o.selected(), Some((WorkspaceId(1), SetId(10))));
        o.shift(false);
        o.shift(false);
        o.shift(false);
        assert_eq!(o.selected(), Some((WorkspaceId(1), SetId(12))));
    }

    #[test]
    fn columns_keep_their_rows() {
        let mut o = Overview::new(vec![column(1, &[10, 11], 0), column(2, &[20, 21, 22], 2)], 0);
        o.move_col(true, false);
        assert_eq!(o.selected(), Some((WorkspaceId(2), SetId(22))));
        o.shift(true);
        o.move_col(true, false);
        assert_eq!(o.col, 1);
        o.move_col(false, false);
        assert_eq!(o.selected(), Some((WorkspaceId(1), SetId(10))));
        o.move_col(false, false);
        assert_eq!(o.col, 0);
        o.move_col(true, true);
        assert_eq!(o.selected(), Some((WorkspaceId(2), SetId(21))));
        o.move_col(true, true);
        assert_eq!(o.col, 0);
        o.move_col(false, true);
        assert_eq!(o.col, 1);
    }

    #[test]
    fn empty_is_harmless() {
        let mut o = Overview::new(Vec::new(), 3);
        o.shift(true);
        o.move_col(true, true);
        assert_eq!(o.selected(), None);
    }
}
