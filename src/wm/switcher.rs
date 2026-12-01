//! Alt+Tab: every window in a row, the most recently used on the left. Tab walks right to older
//! ones; letting go of Alt goes to the chosen one, wherever it is.

use super::WindowId;
use crate::state::Oppas;

/// The windows the switcher shows and the one picked.
#[derive(Debug, Clone, PartialEq)]
pub struct Switcher {
    /// Most recent first: the first is drawn leftmost.
    pub entries: Vec<WindowId>,
    pub selected: usize,
}

impl Switcher {
    /// Opened forwards on the window used before the focused one (the focused one leads
    /// `entries` when `focused`), or backwards on the oldest.
    pub fn new(entries: Vec<WindowId>, focused: bool, backwards: bool) -> Switcher {
        let selected = if backwards {
            entries.len().saturating_sub(1)
        } else if focused && entries.len() > 1 {
            1
        } else {
            0
        };
        Switcher { entries, selected }
    }

    /// One older (`true`, to the right) or newer, going round at the ends.
    pub fn step(&mut self, older: bool) {
        let n = self.entries.len();
        if n == 0 {
            return;
        }
        self.selected = if older { (self.selected + 1) % n } else { (self.selected + n - 1) % n };
    }

    pub fn selected_window(&self) -> Option<WindowId> {
        self.entries.get(self.selected).copied()
    }

    /// A window went away: the selection stays on the window it was on, or the next older one.
    pub fn remove(&mut self, id: WindowId) {
        let Some(index) = self.entries.iter().position(|w| *w == id) else { return };
        self.entries.remove(index);
        if index < self.selected {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }
}

impl Oppas {
    /// Goes to `id` the way Alt+Tab does: its workspace comes up (sliding over), or its special
    /// workspace, then its board and its tab, and it gets the focus.
    pub(super) fn switch_to_window(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        // The pointer goes into it (`mouse_follows_focus`): the keys chose it.
        self.focus_by_pointer = false;
        // A special workspace shown over its workspace steps aside.
        if let Some(output) = self.showing_output(ws)
            && self.output_state(&output).and_then(|o| o.special).is_some_and(|s| s != ws)
        {
            self.hide_special(&output);
        }
        // A pinned board living in a workspace out of sight comes over to the one up, as from the
        // rail.
        if !self.is_visible(ws)
            && let Some(set) = self.workspace(ws).and_then(|w| w.set_of(id)).filter(|s| s.pinned.is_some()).map(|s| s.id)
            && let Some(current) = self.active_output().and_then(|o| self.output_state(&o)).map(|o| o.workspace)
            && let Some(position) = self.rail_entries(current).iter().position(|e| e.set == set)
        {
            self.select_rail_entry(current, position);
        }
        self.focus_window(id);
        self.note_interaction(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[u64]) -> Vec<WindowId> {
        v.iter().map(|&n| WindowId(n)).collect()
    }

    #[test]
    fn opens_on_the_previous_window() {
        assert_eq!(Switcher::new(ids(&[3, 2, 1]), true, false).selected, 1);
        // Nothing focused: the most recent one.
        assert_eq!(Switcher::new(ids(&[3, 2, 1]), false, false).selected, 0);
        // Only the focused window.
        assert_eq!(Switcher::new(ids(&[3]), true, false).selected, 0);
        // Backwards: the oldest.
        assert_eq!(Switcher::new(ids(&[3, 2, 1]), true, true).selected, 2);
        assert_eq!(Switcher::new(Vec::new(), true, true).selected, 0);
    }

    #[test]
    fn steps_go_round() {
        let mut s = Switcher::new(ids(&[3, 2, 1]), true, false);
        s.step(true);
        assert_eq!(s.selected_window(), Some(WindowId(1)));
        s.step(true);
        assert_eq!(s.selected_window(), Some(WindowId(3)));
        s.step(false);
        assert_eq!(s.selected_window(), Some(WindowId(1)));
        let mut empty = Switcher::new(Vec::new(), false, false);
        empty.step(true);
        assert_eq!(empty.selected_window(), None);
    }

    #[test]
    fn removing_keeps_the_selection() {
        let mut s = Switcher::new(ids(&[4, 3, 2, 1]), true, false);
        s.step(true); // on 2
        s.remove(WindowId(4));
        assert_eq!(s.selected_window(), Some(WindowId(2)));
        // The selected one goes: the next older one.
        s.remove(WindowId(2));
        assert_eq!(s.selected_window(), Some(WindowId(1)));
        // The last one goes: the one before.
        s.remove(WindowId(1));
        assert_eq!(s.selected_window(), Some(WindowId(3)));
        s.remove(WindowId(3));
        assert_eq!(s.selected_window(), None);
    }
}
