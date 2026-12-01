//! The windows in the order they were last used on purpose: clicked, touched or typed into.
//! Focus that only passed by (moved with the keys, or following the pointer) doesn't count.
//! Alt+Tab lists the windows in this order.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::get_parent;

use super::WindowId;
use crate::state::Oppas;

impl Oppas {
    /// `id` was just used on purpose: it goes first.
    pub fn note_interaction(&mut self, id: WindowId) {
        if self.interactions.first() == Some(&id) {
            return;
        }
        self.interactions.retain(|w| *w != id);
        self.interactions.insert(0, id);
    }

    /// Input went to `surface`: its window (if it's a window's) was used on purpose.
    pub fn note_surface_interaction(&mut self, surface: &WlSurface) {
        if let Some(id) = self.window_owning_surface(surface) {
            self.note_interaction(id);
        }
    }

    /// The window a surface belongs to: its toplevel, a subsurface of it, or one of its popups.
    pub fn window_owning_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        let root = root_of(surface);
        if let Some(id) = self.window_for_surface(&root) {
            return Some(id);
        }
        let popup = self.popups.find_popup(&root)?;
        let root = smithay::desktop::find_popup_root_surface(&popup).ok()?;
        self.window_for_surface(&root_of(&root))
    }

    /// Every window in Alt+Tab order: the focused one, then the others by when they were last
    /// used on purpose, then the ones never used, newest first.
    pub fn recent_windows(&self) -> Vec<WindowId> {
        let all: Vec<WindowId> = self.windows.iter().map(|w| w.id).collect();
        ordered(self.focused_window(), &self.interactions, &all)
    }
}

fn root_of(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

/// `all` in Alt+Tab order: `focused` first, then the rest of `interactions` (newest first), then
/// the windows never interacted with, the newest (highest id) first.
pub fn ordered(focused: Option<WindowId>, interactions: &[WindowId], all: &[WindowId]) -> Vec<WindowId> {
    let mut out: Vec<WindowId> = Vec::with_capacity(all.len());
    if let Some(focused) = focused.filter(|f| all.contains(f)) {
        out.push(focused);
    }
    for id in interactions {
        if all.contains(id) && !out.contains(id) {
            out.push(*id);
        }
    }
    let mut rest: Vec<WindowId> = all.iter().copied().filter(|id| !out.contains(id)).collect();
    rest.sort_by(|a, b| b.cmp(a));
    out.extend(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[u64]) -> Vec<WindowId> {
        v.iter().map(|&n| WindowId(n)).collect()
    }

    #[test]
    fn focused_first_then_interactions_then_newest() {
        let all = ids(&[1, 2, 3, 4, 5]);
        assert_eq!(ordered(Some(WindowId(3)), &ids(&[2, 3, 1]), &all), ids(&[3, 2, 1, 5, 4]));
    }

    #[test]
    fn focused_never_interacted_still_leads() {
        // A window opened (focused) but not used yet: Alt+Tab goes back to the last one used.
        let all = ids(&[1, 2, 7]);
        assert_eq!(ordered(Some(WindowId(7)), &ids(&[2, 1]), &all), ids(&[7, 2, 1]));
    }

    #[test]
    fn gone_windows_are_skipped() {
        let all = ids(&[1, 2]);
        assert_eq!(ordered(Some(WindowId(9)), &ids(&[8, 2, 1]), &all), ids(&[2, 1]));
        assert_eq!(ordered(None, &[], &all), ids(&[2, 1]));
    }
}
