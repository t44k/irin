//! The share picker: what a screencast (through xdg-desktop-portal-wlr) shows, chosen in an
//! overlay like Alt+Tab's: every screen in a row on top, every window in a grid under them.
//! `oppas share-pick` opens it and prints the choice the way the portal reads it.

use std::os::unix::net::UnixStream;

use smithay::reexports::calloop::RegistrationToken;

use super::WindowId;
use crate::config::action::ShareCmd;

/// One choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareEntry {
    /// A screen, by its output name.
    Screen(String),
    Window(WindowId),
}

/// The choices and the selected one: screens (row 0) first, then windows in rows of `cols`.
#[derive(Debug, Clone, PartialEq)]
pub struct SharePicker {
    pub screens: Vec<String>,
    pub windows: Vec<WindowId>,
    pub selected: usize,
    /// Windows per row, as the overlay lays them out.
    pub cols: usize,
}

impl SharePicker {
    /// Opens on the screen named `active` (or the first choice).
    pub fn new(screens: Vec<String>, windows: Vec<WindowId>, active: Option<&str>) -> SharePicker {
        let selected = active.and_then(|a| screens.iter().position(|s| s == a)).unwrap_or(0);
        SharePicker { screens, windows, selected, cols: 1 }
    }

    pub fn len(&self) -> usize {
        self.screens.len() + self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn entry(&self, index: usize) -> Option<ShareEntry> {
        match index.checked_sub(self.screens.len()) {
            None => self.screens.get(index).cloned().map(ShareEntry::Screen),
            Some(w) => self.windows.get(w).copied().map(ShareEntry::Window),
        }
    }

    pub fn selected_entry(&self) -> Option<ShareEntry> {
        self.entry(self.selected)
    }

    /// The row and column of choice `index`.
    fn place(&self, index: usize) -> (usize, usize) {
        match index.checked_sub(self.screens.len()) {
            None => (0, index),
            Some(w) => (1 + w / self.cols.max(1), w % self.cols.max(1)),
        }
    }

    /// The choices of `row`: their first index and how many.
    fn row(&self, row: usize) -> Option<(usize, usize)> {
        if row == 0 {
            return (!self.screens.is_empty()).then_some((0, self.screens.len()));
        }
        let cols = self.cols.max(1);
        let first = (row - 1) * cols;
        (first < self.windows.len()).then(|| (self.screens.len() + first, cols.min(self.windows.len() - first)))
    }

    /// The window row the selection is in (fractional rows scroll), 0 on the screens.
    pub fn window_row(&self) -> usize {
        self.place(self.selected).0.saturating_sub(1)
    }

    pub fn set_cols(&mut self, cols: usize) {
        self.cols = cols.max(1);
    }

    /// One on, going round at the ends (Tab).
    pub fn step(&mut self, next: bool) {
        let n = self.len();
        if n == 0 {
            return;
        }
        self.selected = if next { (self.selected + 1) % n } else { (self.selected + n - 1) % n };
    }

    pub fn command(&mut self, cmd: ShareCmd) {
        match cmd {
            ShareCmd::Next => self.step(true),
            ShareCmd::Prev => self.step(false),
            ShareCmd::Left | ShareCmd::Right => {
                let (row, col) = self.place(self.selected);
                let Some((first, count)) = self.row(row) else { return };
                let col = if cmd == ShareCmd::Right { (col + 1).min(count - 1) } else { col.saturating_sub(1) };
                self.selected = first + col;
            }
            ShareCmd::Up | ShareCmd::Down => {
                let (row, col) = self.place(self.selected);
                let to = if cmd == ShareCmd::Down { Some(row + 1) } else { row.checked_sub(1) };
                // Nothing there (no row below, or no screens above): it stays.
                let Some((first, count)) = to.and_then(|r| self.row(r)) else { return };
                let (_, from_count) = self.row(row).unwrap_or((0, 1));
                // The same place across, as a fraction of the row.
                let frac = if from_count > 1 { col as f64 / (from_count - 1) as f64 } else { 0.5 };
                let col = if count > 1 { (frac * (count - 1) as f64).round() as usize } else { 0 };
                self.selected = first + col.min(count - 1);
            }
            ShareCmd::Commit | ShareCmd::Cancel => {}
        }
    }

    /// A window went away: the selection stays on what it was on (or the one after it).
    pub fn remove_window(&mut self, id: WindowId) {
        let Some(w) = self.windows.iter().position(|x| *x == id) else { return };
        self.windows.remove(w);
        let index = self.screens.len() + w;
        if index < self.selected {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.len().saturating_sub(1));
    }
}

/// What xdg-desktop-portal-wlr's chooser prints: `Monitor: <output>` or `Window: <ext
/// toplevel identifier>`.
pub fn xdpw_line(entry: &ShareEntry, identifier: Option<&str>) -> Option<String> {
    match entry {
        ShareEntry::Screen(name) => Some(format!("Monitor: {name}")),
        ShareEntry::Window(_) => identifier.map(|id| format!("Window: {id}")),
    }
}

/// An `oppas share-pick` waiting for its answer.
pub struct PendingSharePick {
    /// Where the answer goes.
    pub stream: UnixStream,
    /// Watches the connection: the caller going away closes the picker.
    pub watch: Option<RegistrationToken>,
    /// The choice once made (the line to print).
    pub answer: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker(screens: usize, windows: u64, cols: usize) -> SharePicker {
        let mut p = SharePicker::new(
            (0..screens).map(|i| format!("S{i}")).collect(),
            (1..=windows).map(WindowId).collect(),
            None,
        );
        p.set_cols(cols);
        p
    }

    #[test]
    fn opens_on_the_active_screen() {
        let p = SharePicker::new(vec!["DP-1".into(), "eDP-1".into()], vec![WindowId(7)], Some("eDP-1"));
        assert_eq!(p.selected_entry(), Some(ShareEntry::Screen("eDP-1".into())));
        let none = SharePicker::new(vec![], vec![WindowId(7)], Some("eDP-1"));
        assert_eq!(none.selected_entry(), Some(ShareEntry::Window(WindowId(7))));
    }

    #[test]
    fn tab_goes_round() {
        let mut p = picker(2, 2, 3);
        p.step(false);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(2))));
        p.step(true);
        assert_eq!(p.selected, 0);
    }

    #[test]
    fn arrows_move_in_the_grid() {
        // Two screens; seven windows in rows of three: [1 2 3] [4 5 6] [7].
        let mut p = picker(2, 7, 3);
        p.command(ShareCmd::Right);
        assert_eq!(p.selected, 1, "the second screen");
        p.command(ShareCmd::Right);
        assert_eq!(p.selected, 1, "not past the row's end");
        p.command(ShareCmd::Down);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(3))), "the same side across");
        p.command(ShareCmd::Down);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(6))));
        p.command(ShareCmd::Down);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(7))), "a short row: its only one");
        p.command(ShareCmd::Down);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(7))), "nothing below");
        p.command(ShareCmd::Up);
        p.command(ShareCmd::Left);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(4))));
        p.command(ShareCmd::Up);
        p.command(ShareCmd::Up);
        assert_eq!(p.selected, 0, "back on the first screen");
        p.command(ShareCmd::Up);
        assert_eq!(p.selected, 0, "nothing above");
    }

    #[test]
    fn no_screens_still_moves() {
        let mut p = picker(0, 4, 2);
        p.command(ShareCmd::Down);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(3))));
        p.command(ShareCmd::Up);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(1))));
        p.command(ShareCmd::Up);
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(1))));
    }

    #[test]
    fn removing_keeps_the_selection() {
        let mut p = picker(1, 3, 3);
        p.selected = 3; // window 3
        p.remove_window(WindowId(1));
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(3))));
        p.remove_window(WindowId(3));
        assert_eq!(p.selected_entry(), Some(ShareEntry::Window(WindowId(2))));
    }

    #[test]
    fn what_the_portal_reads() {
        assert_eq!(xdpw_line(&ShareEntry::Screen("eDP-1".into()), None).as_deref(), Some("Monitor: eDP-1"));
        assert_eq!(xdpw_line(&ShareEntry::Window(WindowId(4)), Some("abc")).as_deref(), Some("Window: abc"));
        assert_eq!(xdpw_line(&ShareEntry::Window(WindowId(4)), None), None);
    }
}
