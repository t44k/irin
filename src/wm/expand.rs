//! `expand <dir>` (Mod+Alt+Shift+arrows): the focused tile's cover grows over its neighbours,
//! a step per press (`layout::expand` has the rules), shown by the placement indicator while
//! the keys are held. Letting go of them applies it: the tile takes the cover's place, the
//! neighbours keep what's left of them. Escape (or `expand cancel`) drops it.

use smithay::output::Output;

use super::WorkspaceId;
use crate::config::action::ExpandCmd;
use crate::config::keys::Mods;
use crate::layout::expand::{carve, press};
use crate::layout::set::SetId;
use crate::layout::tiling::{Cell, Rect, TileId, arrange_cells};
use crate::state::Oppas;

/// A round of expanding: from the first arrow until the keys are let go.
#[derive(Debug, Clone)]
pub struct Expanding {
    pub ws: WorkspaceId,
    pub set: SetId,
    pub tile: TileId,
    /// The modifiers it was started with: letting go of any applies it (none: `expand commit`).
    pub hold: Mods,
    /// The layout it works on, as it was at the first arrow.
    pub area: Rect,
    pub cells: Vec<(Cell, Rect)>,
    pub start: Rect,
    pub dirs: Vec<crate::config::action::Direction>,
    pub cover: Rect,
}

impl Oppas {
    /// The tile expanding works on: the focused window's, when it's tiled on its board (not
    /// floating, pinned, maximized or fullscreen). Its workspace, board, tile and tiling area.
    fn expand_target(&self) -> Option<(WorkspaceId, SetId, TileId, Rect)> {
        let id = self.focused_window()?;
        let mapped = self.window(id)?;
        if mapped.floating {
            return None;
        }
        let workspace = self.workspace(mapped.workspace)?;
        let set = workspace.set();
        if workspace.is_pinned(id) || set.fullscreen.or(set.maximized).is_some() {
            return None;
        }
        Some((workspace.id, set.id, set.tile_of(id)?, workspace.tiling_area))
    }

    /// `expand <dir>|commit|cancel`.
    pub fn expand_cmd(&mut self, cmd: ExpandCmd) {
        let dir = match cmd {
            ExpandCmd::Dir(dir) => dir,
            ExpandCmd::Commit => return self.expand_commit(),
            ExpandCmd::Cancel => return self.expand_cancel(),
        };
        let Some((ws, set, tile, area)) = self.expand_target() else { return self.expand_cancel() };
        // A round goes on while it's about the same tile in the same place.
        let same = self.expanding.as_ref().is_some_and(|e| e.ws == ws && e.set == set && e.tile == tile && e.area == area);
        if !same {
            let Some(cells) = self.workspace(ws).map(|w| w.set().tiling.cells(area)) else { return };
            let Some(start) = cells.iter().find(|(c, _)| *c == Cell::Tile(tile)).map(|(_, r)| *r) else { return };
            let hold = self.seat.get_keyboard().map(|k| Mods::from_state(&k.modifier_state())).unwrap_or_default();
            self.expanding = Some(Expanding { ws, set, tile, hold, area, cells, start, dirs: Vec::new(), cover: start });
        }
        if let Some(e) = self.expanding.as_mut() {
            e.cover = press(&e.cells, e.tile, e.start, &mut e.dirs, dir, e.area);
        }
        self.placing_poke();
    }

    /// Applies the round: the tile takes its cover's place, the rest what's left of them. Not
    /// when the board changed meanwhile (a window came or went, the focus moved).
    pub fn expand_commit(&mut self) {
        let Some(e) = self.expanding.take() else { return };
        self.placing_poke();
        if e.dirs.is_empty() || self.expand_target() != Some((e.ws, e.set, e.tile, e.area)) {
            return;
        }
        let Some(carved) = carve(&e.cells, e.tile, e.cover, e.area) else { return };
        let Some(workspace) = self.workspace_mut(e.ws) else { return };
        let set = workspace.set_mut();
        if set.tiling.cells(e.area) != e.cells {
            return;
        }
        if set.tiling.rebuild(&carved, e.area) {
            self.arrange_workspace(e.ws);
        }
    }

    pub fn expand_cancel(&mut self) {
        if self.expanding.take().is_some() {
            self.placing_poke();
        }
    }

    /// After every key: letting go of a modifier the round was started with applies it.
    /// Returns whether it did.
    pub fn expand_mods(&mut self, mods: Mods) -> bool {
        let Some(e) = &self.expanding else { return false };
        let h = e.hold;
        if h == Mods::default() {
            return false;
        }
        let held = (!h.ctrl || mods.ctrl) && (!h.alt || mods.alt) && (!h.shift || mods.shift) && (!h.logo || mods.logo);
        if held {
            return false;
        }
        self.expand_commit();
        true
    }

    /// The cover as the indicator shows it: where the focused tile would be if the round were
    /// applied now (gaps and all), on the output showing it. Before any arrow, the tile itself.
    pub fn expansion_preview(&self) -> Option<(Output, Rect)> {
        let output = self.active_output()?;
        let (ws, set, tile, area) = self.expand_target()?;
        if self.focused_workspace_on(&output) != Some(ws) {
            return None;
        }
        let gap = self.config.layout.gaps_in;
        let laid = match &self.expanding {
            Some(e) if e.set == set && e.tile == tile && e.area == area && !e.dirs.is_empty() => {
                arrange_cells(&carve(&e.cells, e.tile, e.cover, e.area)?, area, gap)?
            }
            _ => self.workspace(ws)?.set().tiling.arrange(area, gap),
        };
        laid.into_iter().find(|(t, _)| *t == tile).map(|(_, rect)| (output, rect))
    }
}
