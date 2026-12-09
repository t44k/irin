use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, PointerAxisEvent,
    PointerButtonEvent, PointerMotionEvent,
};
use smithay::desktop::{WindowSurfaceType, layer_map_for_output};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface};

use crate::config::keys::Mods;

const BTN_MIDDLE: u32 = 0x112;
const BTN_LEFT: u32 = 0x110;
use crate::config::Action;
use crate::layout::stage::thumbnail_box;
use crate::layout::tilt::Tilt;
use crate::state::{Rini, State};
use crate::wm::ops::window_surface_under;
use crate::wm::{WindowId, WorkspaceId, output_geometry};

/// What is under a point, topmost first.
#[derive(Debug, Clone)]
pub enum PointerHit {
    Surface { surface: WlSurface, origin: Point<f64, Logical>, owner: HitOwner },
    /// A strip slot: clicking it stages the set, and focuses the window clicked in its preview.
    Slot { workspace: WorkspaceId, index: usize, window: Option<WindowId> },
    /// A tab in a group's tab bar.
    Tab(WindowId),
    /// rinimenu.
    Menu,
    /// The launcher panel.
    Launcher,
    /// The control center (or a slider in it being dragged).
    Panel,
    /// The dimmed area around a shown special workspace.
    Blocked,
    /// Just outside a floating window's edges: dragging resizes it from there.
    Edge { window: WindowId, edges: super::grabs::Edges },
    /// The line between tiles: dragging it resizes the tiles on both sides.
    Gap { workspace: WorkspaceId, handles: Vec<crate::layout::tiling::SplitHandle> },
    Nothing,
}

/// How far outside a floating window its edges can be grabbed, and how long its corners are.
const EDGE_BAND: f64 = 8.0;
const EDGE_CORNER: f64 = 16.0;

/// Which edges of `rect` a point just outside it grabs (none inside it or farther out): an edge,
/// or two near a corner.
pub fn edge_at(rect: crate::layout::tiling::Rect, pos: Point<f64, Logical>) -> Option<super::grabs::Edges> {
    let (x0, y0) = (rect.loc.x, rect.loc.y);
    let (x1, y1) = (x0 + rect.size.w, y0 + rect.size.h);
    let outer = pos.x >= x0 - EDGE_BAND && pos.x < x1 + EDGE_BAND && pos.y >= y0 - EDGE_BAND && pos.y < y1 + EDGE_BAND;
    if !outer || rect.contains(pos) {
        return None;
    }
    let (l, r, t, b) = (pos.x < x0, pos.x >= x1, pos.y < y0, pos.y >= y1);
    let (near_l, near_r) = (pos.x < x0 + EDGE_CORNER, pos.x >= x1 - EDGE_CORNER);
    let (near_t, near_b) = (pos.y < y0 + EDGE_CORNER, pos.y >= y1 - EDGE_CORNER);
    Some(super::grabs::Edges {
        left: l || ((t || b) && near_l),
        right: r || ((t || b) && near_r),
        top: t || ((l || r) && near_t),
        bottom: b || ((l || r) && near_b),
    })
}

/// The cursor over a gap's lines: across the one line, or every way where two cross.
pub fn gap_cursor(handles: &[crate::layout::tiling::SplitHandle]) -> smithay::input::pointer::CursorIcon {
    use smithay::input::pointer::CursorIcon;
    match handles {
        [one] if one.horizontal => CursorIcon::EwResize,
        [_] => CursorIcon::NsResize,
        _ => CursorIcon::AllScroll,
    }
}

#[derive(Debug, Clone)]
pub enum HitOwner {
    Window(WindowId),
    Layer(WlrLayerSurface),
    Lock,
}

impl Rini {
    /// Whether an overlay-layer surface has the keyboard to itself (slurp picking a region):
    /// it shows over the launcher, the hub and the island's lists, and gets their input.
    pub fn overlay_grab(&self) -> bool {
        self.outputs.iter().any(|os| {
            layer_map_for_output(&os.output)
                .layers_on(Layer::Overlay)
                .any(|l| l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive)
        })
    }

    /// Whether an overlay-layer surface is under `pos`.
    pub fn overlay_at(&self, pos: Point<f64, Logical>) -> bool {
        let Some(output) = self.output_under(pos) else { return false };
        let local = pos - output_geometry(&output).loc.to_f64();
        layer_map_for_output(&output).layer_under(Layer::Overlay, local).is_some()
    }

    /// The window `focus_follows_mouse` would focus at `pos`: one drawn live there, in its tile
    /// (not a buffer that hasn't shrunk to a new layout yet: a window that just opened beside it
    /// would lose the focus to it as the pointer moves in).
    pub fn hover_target(&self, pos: Point<f64, Logical>) -> Option<WindowId> {
        match self.hit_test(pos) {
            PointerHit::Surface { owner: HitOwner::Window(id), .. }
                if !self.is_thumbnail_only(id) && self.placement(id).is_some_and(|p| p.rect.contains(pos)) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    pub fn hit_test(&self, pos: Point<f64, Logical>) -> PointerHit {
        let Some(output) = self.output_under(pos) else {
            return PointerHit::Nothing;
        };
        let output_loc = output_geometry(&output).loc.to_f64();
        let Some(os) = self.output_state(&output) else {
            return PointerHit::Nothing;
        };

        if self.is_locked() {
            return match &os.lock_surface {
                Some(lock) => smithay::desktop::utils::under_from_surface_tree(
                    lock.wl_surface(),
                    pos - output_loc,
                    (0, 0),
                    WindowSurfaceType::ALL,
                )
                .map(|(surface, loc)| PointerHit::Surface {
                    surface,
                    origin: output_loc + loc.to_f64(),
                    owner: HitOwner::Lock,
                })
                .unwrap_or(PointerHit::Nothing),
                None => PointerHit::Nothing,
            };
        }

        let layers = layer_map_for_output(&output);
        let layer_hit = |layer: Layer| -> Option<PointerHit> {
            let local = pos - output_loc;
            let surface = layers.layer_under(layer, local)?;
            let geo = layers.layer_geometry(surface)?;
            let (s, loc) = surface.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)?;
            Some(PointerHit::Surface {
                surface: s,
                origin: output_loc + (geo.loc + loc).to_f64(),
                owner: HitOwner::Layer(surface.layer_surface().clone()),
            })
        };

        // The overlay layer (slurp picking a region) is over the launcher and the hub too.
        if let Some(hit) = layer_hit(Layer::Overlay) {
            return hit;
        }
        // Alt+Tab's and Super+Tab's overlay takes the pointer (for itself) everywhere.
        if self.overlay_open() {
            return PointerHit::Blocked;
        }
        if self.launcher_hit(pos).is_some() {
            return PointerHit::Launcher;
        }
        if self.tray_menu_contains(pos) || self.ws_menu_contains(pos) {
            return PointerHit::Blocked;
        }
        if self.panel_hit(pos) || self.rinimenu.panel.dragging() {
            return PointerHit::Panel;
        }

        let workspaces: Vec<_> = os.special.into_iter().chain(std::iter::once(os.workspace)).collect();
        // Pinned windows (picture-in-picture) are above everything but the overlay layer.
        for &ws in &workspaces {
            let Some(workspace) = self.workspace(ws) else { continue };
            for &id in workspace.pinned_floating.iter().rev() {
                if let Some(hit) = self.window_hit(id, pos).or_else(|| self.edge_hit(id, pos)) {
                    return hit;
                }
            }
        }
        let on_menu = self.menu_visible(&output) && self.menu_card_rect(&output).is_some_and(|r| r.contains(pos));
        // The island's pinned boards are drawn over it: a click there is on a board.
        let pinned = if on_menu { self.island_pinned_hit(&output, pos) } else { None };
        // Fullscreen windows cover the top layer (rinimenu shows over them for critical
        // notifications only).
        if on_menu && self.critical_popup() {
            return pinned.unwrap_or(PointerHit::Menu);
        }
        for &ws in &workspaces {
            let Some(workspace) = self.workspace(ws) else { continue };
            if let Some(id) = workspace.set().fullscreen {
                return self.window_hit(id, pos).unwrap_or(PointerHit::Nothing);
            }
        }

        if let Some(hit) = layer_hit(Layer::Top) {
            return hit;
        }
        // rinimenu is drawn above the workspaces, floating windows and specials included.
        if on_menu {
            return pinned.unwrap_or(PointerHit::Menu);
        }
        // So is a rail peeking out over the canvas.
        if let Some(hit) = self.peek_hit(&output, pos) {
            return hit;
        }
        // And a hidden rail's strip on the screen's edge.
        if let Some(hit) = self.strip_hit(&output, pos) {
            return hit;
        }

        for (i, &ws) in workspaces.iter().enumerate() {
            let Some(workspace) = self.workspace(ws) else { continue };
            let set = workspace.set();
            for &id in set.floating.iter().rev() {
                if let Some(hit) = self.window_hit(id, pos).or_else(|| self.edge_hit(id, pos)) {
                    return hit;
                }
            }
            // Pinned tiles sit beside a maximized window as well as beside the tiles.
            for pin in &workspace.pinned_tiles {
                if let Some(hit) = self.window_hit(pin.id, pos) {
                    return hit;
                }
            }
            if let Some(id) = set.maximized {
                if let Some(hit) = self.window_hit(id, pos) {
                    return hit;
                }
            } else {
                for titlebar in workspace.titlebars.iter().filter(|t| t.set == set.id) {
                    if titlebar.rect.contains(pos) {
                        let n = titlebar.tabs.len().max(1);
                        let x = (pos.x - titlebar.rect.loc.x) / titlebar.rect.size.w.max(1.0);
                        let tab = ((x * n as f64) as usize).min(n - 1);
                        return PointerHit::Tab(titlebar.tabs[tab]);
                    }
                }
                // The lines between tiles, over the tiles' own edges (so touching tiles resize too).
                if let Some(hit) = self.gap_hit(ws, pos) {
                    return hit;
                }
                for p in &workspace.placements {
                    if p.is_live()
                        && !set.floating.contains(&p.id)
                        && let Some(hit) = self.window_hit(p.id, pos)
                    {
                        return hit;
                    }
                }
                if let Some(hit) = self.slot_at(ws, pos) {
                    return hit;
                }
            }
            // A special workspace blocks what's beneath it.
            if i == 0 && os.special.is_some() {
                let area = self.workspace_area(ws, &output);
                if area.contains(pos) {
                    return PointerHit::Blocked;
                }
            }
        }

        layer_hit(Layer::Bottom)
            .or_else(|| layer_hit(Layer::Background))
            .unwrap_or(PointerHit::Nothing)
    }

    /// Just outside a floating window's edges (not a fullscreen or maximized one).
    fn edge_hit(&self, id: WindowId, pos: Point<f64, Logical>) -> Option<PointerHit> {
        let mapped = self.window(id)?;
        if !mapped.floating || mapped.fullscreen {
            return None;
        }
        let rect = self.placement(id)?.rect;
        edge_at(rect, pos).map(|edges| PointerHit::Edge { window: id, edges })
    }

    /// The lines between the tiles of `ws`'s staged board under `pos`: not while a tile is
    /// being expanded over the others (they aren't where the splits say).
    pub fn gap_hit(&self, ws: WorkspaceId, pos: Point<f64, Logical>) -> Option<PointerHit> {
        if self.expanding.as_ref().is_some_and(|e| e.ws == ws) {
            return None;
        }
        let workspace = self.workspace(ws)?;
        let area = workspace.tiling_area;
        let grab = self.config.layout.resize_grab.max(0.0);
        let handles = workspace.set().tiling.splits_at(area, self.config.layout.gaps_in, pos, grab);
        (!handles.is_empty()).then_some(PointerHit::Gap { workspace: ws, handles })
    }

    /// Where the pointer is now, for the pointer focus, noting the cursor rini shows there
    /// itself (over a floating window's edge, the line between tiles).
    pub(crate) fn pointer_focus_hover(&mut self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let hit = self.hit_test(pos);
        let cursor = match &hit {
            PointerHit::Edge { edges, .. } => Some(edges.cursor()),
            PointerHit::Gap { handles, .. } => Some(gap_cursor(handles)),
            _ => None,
        };
        if cursor != self.hover_cursor {
            self.hover_cursor = cursor;
            self.queue_redraw_all();
        }
        match hit {
            PointerHit::Surface { surface, origin, .. } => Some((surface, origin)),
            _ => None,
        }
    }

    fn window_hit(&self, id: WindowId, pos: Point<f64, Logical>) -> Option<PointerHit> {
        let mapped = self.window(id)?;
        let placement = self.placement(id)?;
        // A tile drawn past its edge (an app that won't get that small) is cut off there.
        let bounds = (!mapped.floating).then_some(placement.rect);
        let (surface, origin) = window_surface_under(&mapped.window, placement.rect.loc, pos, bounds)?;
        Some(PointerHit::Surface { surface, origin, owner: HitOwner::Window(id) })
    }

    /// The strip slot under `pos` on a workspace (its exact projected shape), with the window of
    /// its preview under the point.
    /// What's under `pos` on a hidden rail's strip on `output` (while the peek over it is less
    /// than half out): a board's icon brings the board up; the rest of the boards' island keeps
    /// clicks off the windows under it. The clock island is the menu island's.
    fn strip_hit(&self, output: &smithay::output::Output, pos: Point<f64, Logical>) -> Option<PointerHit> {
        if self.peek_progress(output) >= 0.5 {
            return None;
        }
        let strip = self.edge_strip(output)?;
        let ws = self.rail_workspace(output)?;
        if let Some(index) = strip.tiles.iter().position(|t| t.contains(pos)) {
            return Some(PointerHit::Slot { workspace: ws, index, window: None });
        }
        strip.boards.filter(|b| b.contains(pos)).map(|_| PointerHit::Blocked)
    }

    /// What's under `pos` in a rail peeking out on `output` (once it's mostly out): a board's
    /// slot (and the window there), or the column itself, which keeps clicks off the canvas.
    fn peek_hit(&self, output: &smithay::output::Output, pos: Point<f64, Logical>) -> Option<PointerHit> {
        if self.peek_progress(output) < 0.5 {
            return None;
        }
        let ws = self.rail_workspace(output)?;
        let workspace = self.workspace(ws)?;
        let full = self.full_strip_layout(ws, output);
        let geo = output_geometry(output).to_f64();
        // Between the screen's edge on the rail's side and the column's far edge.
        let outside = match self.rail_side(output) {
            crate::config::RailSide::Left => pos.x > full.column.loc.x + full.column.size.w || pos.x < geo.loc.x,
            crate::config::RailSide::Right => pos.x < full.column.loc.x || pos.x > geo.loc.x + geo.size.w,
        };
        if outside {
            return None;
        }
        let f = self.config.layout.stage.perspective;
        for (index, slot) in full.slots.iter().enumerate() {
            let plane = if slot.bar { slot.rect } else { thumbnail_box(slot.rect, slot.tilt, workspace.stage.size) };
            if !plane.contains(pos) {
                continue;
            }
            let (nx, ny) = ((pos.x - plane.loc.x) / plane.size.w, (pos.y - plane.loc.y) / plane.size.h);
            let Some((u, v)) = Tilt::new(slot.tilt, f).inverse(nx, ny) else { continue };
            // Slots go in rail order (pinned boards from other workspaces among them).
            let entry = self.rail_entries(ws).get(index).copied()?;
            let window = (entry.owner == ws)
                .then(|| {
                    workspace
                        .placements
                        .iter()
                        .rev()
                        .find(|p| p.strip().is_some_and(|view| view.set == entry.set && view.sub.contains((u, v))))
                        .map(|p| p.id)
                })
                .flatten();
            return Some(PointerHit::Slot { workspace: ws, index, window });
        }
        Some(PointerHit::Blocked)
    }

    /// A pinned board under `pos` in `output`'s island (drawn over the card): its rail slot,
    /// and its window there (one living in this workspace). Between the boards in their band,
    /// nothing (the card's own click would open the hub).
    fn island_pinned_hit(&self, output: &smithay::output::Output, pos: Point<f64, Logical>) -> Option<PointerHit> {
        let frames = self.island_pinned_frames(output);
        if frames.is_empty() {
            return None;
        }
        let ws = self.rail_workspace(output)?;
        let workspace = self.workspace(ws)?;
        for (slot, frame) in &frames {
            let plane = thumbnail_box(frame.rect, 0.0, workspace.stage.size);
            if !plane.contains(pos) {
                continue;
            }
            let (u, v) = ((pos.x - plane.loc.x) / plane.size.w, (pos.y - plane.loc.y) / plane.size.h);
            let window = slot
                .ghost
                .is_none()
                .then(|| {
                    workspace
                        .placements
                        .iter()
                        .rev()
                        .find(|p| p.strip().is_some_and(|view| view.set == slot.set && view.sub.contains((u, v))))
                        .map(|p| p.id)
                })
                .flatten();
            return Some(PointerHit::Slot { workspace: ws, index: slot.index, window });
        }
        let card = self.menu_card_rect(output)?;
        let band = self.island_band_now(output);
        (pos.y >= card.loc.y + card.size.h - band).then_some(PointerHit::Blocked)
    }

    fn slot_at(&self, ws: WorkspaceId, pos: Point<f64, Logical>) -> Option<PointerHit> {
        let workspace = self.workspace(ws)?;
        let f = self.config.layout.stage.perspective;
        // Compact tiles are plain squares: a click stages the board.
        if self.workspace_output(ws).is_some_and(|o| self.rail_mode(&o) == crate::config::RailMode::Compact) {
            let slot = workspace.slots.iter().find(|s| s.slot.contains(pos))?;
            return Some(PointerHit::Slot { workspace: ws, index: slot.index, window: None });
        }
        // With the island there, its pinned boards are hit in it.
        let island = self.config.menu.enabled;
        for slot in workspace.slots.iter().filter(|s| !(island && s.pinned)) {
            let plane = if slot.bar { slot.slot } else { thumbnail_box(slot.slot, slot.tilt, workspace.stage.size) };
            if !plane.contains(pos) {
                continue;
            }
            let nx = (pos.x - plane.loc.x) / plane.size.w;
            let ny = (pos.y - plane.loc.y) / plane.size.h;
            let Some((u, v)) = Tilt::new(slot.tilt, f).inverse(nx, ny) else { continue };
            let window = workspace
                .placements
                .iter()
                .rev()
                .find(|p| p.strip().is_some_and(|view| view.set == slot.set && view.sub.contains((u, v))))
                .map(|p| p.id);
            return Some(PointerHit::Slot { workspace: ws, index: slot.index, window });
        }
        None
    }

    /// Gives the keyboard to what was clicked or touched: a window, or a layer surface that
    /// takes it on demand.
    pub(super) fn focus_owner(&mut self, owner: &HitOwner) {
        match owner {
            HitOwner::Window(id) => {
                if self.focused_window() != Some(*id) {
                    self.focus_window(*id);
                }
            }
            HitOwner::Layer(layer) => {
                let interactivity = with_states(layer.wl_surface(), |states| {
                    states
                        .cached_state
                        .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceCachedState>()
                        .current()
                        .keyboard_interactivity
                });
                if interactivity == KeyboardInteractivity::OnDemand {
                    self.focus_layer(layer.clone());
                }
            }
            HitOwner::Lock => {}
        }
    }

    pub(super) fn pointer_focus(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        match self.hit_test(pos) {
            PointerHit::Surface { surface, origin, .. } => Some((surface, origin)),
            _ => None,
        }
    }

    /// Keeps the pointer inside the union of outputs.
    fn clamp_to_outputs(&self, pos: Point<f64, Logical>, fallback: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.output_under(pos).is_some() {
            return pos;
        }
        let mut best: Option<(Point<f64, Logical>, f64)> = None;
        for os in &self.outputs {
            let geo = output_geometry(&os.output).to_f64();
            let clamped = Point::from((
                pos.x.clamp(geo.loc.x, geo.loc.x + geo.size.w - 1.0),
                pos.y.clamp(geo.loc.y, geo.loc.y + geo.size.h - 1.0),
            ));
            let d = (clamped.x - pos.x).powi(2) + (clamped.y - pos.y).powi(2);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((clamped, d));
            }
        }
        best.map(|(p, _)| p).unwrap_or(fallback)
    }
}

impl State {
    pub(super) fn on_pointer_motion<B: InputBackend>(&mut self, event: B::PointerMotionEvent) {
        self.rini.show_cursor();
        let pointer = self.rini.seat.get_pointer().unwrap();
        let mut pos = pointer.current_location();
        let serial = SERIAL_COUNTER.next_serial();
        // Our own drag (moving a window, a gap) gives the pointer to nobody: no hit test per
        // motion. (An app's click-drag keeps them: its pointer constraints need them.)
        let grabbed = self.rini.dragging.is_some();
        let under = if grabbed { None } else { self.rini.pointer_focus(pos) };

        let mut locked = false;
        let mut confine = None;
        if let Some((surface, origin)) = &under
            && pointer.current_focus().as_ref() == Some(surface)
        {
            with_pointer_constraint(surface, &pointer, |constraint| {
                let Some(constraint) = constraint else { return };
                if !constraint.is_active() {
                    return;
                }
                let local = (pos - *origin).to_i32_round();
                if constraint.region().is_some_and(|r| !r.contains(local)) {
                    return;
                }
                match &*constraint {
                    PointerConstraint::Locked(_) => locked = true,
                    PointerConstraint::Confined(c) => confine = Some((surface.clone(), *origin, c.region().cloned())),
                }
            });
        }

        pointer.relative_motion(
            self,
            under.clone(),
            &RelativeMotionEvent {
                delta: event.delta(),
                delta_unaccel: event.delta_unaccel(),
                time: event.time(),
            },
        );
        if locked {
            pointer.frame(self);
            return;
        }

        pos += event.delta();
        pos = self.rini.clamp_to_outputs(pos, pointer.current_location());
        let new_under = if grabbed { None } else { self.rini.pointer_focus_hover(pos) };
        if let Some((surface, origin, region)) = confine {
            let inside = new_under.as_ref().is_some_and(|(s, _)| *s == surface)
                && region.as_ref().is_none_or(|r| r.contains((pos - origin).to_i32_round()));
            if !inside {
                pointer.frame(self);
                return;
            }
        }
        self.pointer_moved_to(pos, new_under, serial, event.time());
    }

    pub(super) fn on_pointer_motion_absolute<B: InputBackend>(&mut self, event: B::PointerMotionAbsoluteEvent) {
        self.rini.show_cursor();
        let Some(output) = self.rini.outputs.first().map(|o| o.output.clone()) else { return };
        let geo = output_geometry(&output);
        let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.rini.pointer_focus_hover(pos);
        self.pointer_moved_to(pos, under, serial, event.time());
    }

    pub(super) fn pointer_moved_to(
        &mut self,
        pos: Point<f64, Logical>,
        under: Option<(WlSurface, Point<f64, Logical>)>,
        serial: smithay::utils::Serial,
        time: smithay::backend::input::InputTime,
    ) {
        let pointer = self.rini.seat.get_pointer().unwrap();
        let old_output = self.rini.output_under(pointer.current_location());
        if self.rini.launcher.output.is_some() {
            self.rini.launcher_hover(pos);
        }
        if self.rini.tray_menu_open() {
            self.rini.tray_menu_motion(pos);
        }
        if self.rini.overlay_open() {
            self.rini.overlay_hover(pos);
        } else if self.rini.rinimenu.panel.is_open() {
            self.rini.panel_motion(pos);
            self.run_effects();
        } else if self.rini.launcher.output.is_none() && !pointer.is_grabbed() {
            self.rini.rail_motion(pos);
            self.rini.menu_motion(pos);
        }
        pointer.motion(self, under.clone(), &MotionEvent { location: pos, serial, time });
        pointer.frame(self);

        // Activate a constraint on the newly focused surface, if any.
        if let Some((surface, _)) = &under {
            with_pointer_constraint(surface, &pointer, |constraint| {
                if let Some(constraint) = constraint
                    && !constraint.is_active()
                {
                    constraint.activate();
                }
            });
        }

        let new_output = self.rini.output_under(pos);
        if let Some(output) = &new_output {
            if old_output.as_ref() != Some(output) {
                self.rini.focused_output = Some(output.clone());
                if let Some(old) = old_output {
                    self.rini.queue_redraw(&old);
                }
            }
            self.rini.queue_redraw(output);
        }

        if self.rini.config.general.focus_follows_mouse && !pointer.is_grabbed() {
            // Only going into another window moves the focus.
            let under = self.rini.hover_target(pos);
            let entered = under != self.rini.hover_window;
            self.rini.hover_window = under;
            if entered
                && let Some(id) = under
                && self.rini.focused_window() != Some(id)
            {
                self.rini.focus_by_pointer = true;
                self.rini.focus_window(id);
            }
        }
    }

    pub(super) fn on_pointer_button<B: InputBackend>(&mut self, event: B::PointerButtonEvent) {
        self.rini.show_cursor();
        self.pointer_button(event.button_code(), event.state(), event.time());
    }

    /// A button pressed or released at the pointer (from a device, or `pointer click`).
    pub(super) fn pointer_button(&mut self, button: u32, state: ButtonState, time: smithay::backend::input::InputTime) {
        let pointer = self.rini.seat.get_pointer().unwrap();
        let serial = SERIAL_COUNTER.next_serial();
        let pos = pointer.current_location();

        if state == ButtonState::Released && self.rini.rinimenu.panel.is_open() {
            self.rini.panel_release(pos);
            self.run_effects();
        }
        if state == ButtonState::Released && self.rini.swallowed_button == Some(button) {
            self.rini.swallowed_button = None;
            // Letting go ends our own drag (moving or resizing a window, a gap): the grab sees
            // the release (the app never saw the press).
            if self.rini.dragging.is_some() {
                pointer.button(self, &ButtonEvent { button, state, serial, time });
                pointer.frame(self);
            }
            return;
        }

        if state == ButtonState::Pressed && !pointer.is_grabbed() {
            // Whatever this click focuses, the pointer is already where it should be.
            self.rini.focus_by_pointer = true;
            // A click on the overlay layer (slurp) goes to it, past anything modal.
            let overlay = self.rini.overlay_at(pos);
            // Alt+Tab's and Super+Tab's overlay: a click picks what's under it, or outside
            // closes it.
            if self.rini.overlay_open() && !overlay {
                self.rini.overlay_click(pos);
                self.rini.swallowed_button = Some(button);
                self.apply_pending_focus();
                self.apply_pending_warp();
                return;
            }
            // The control center is modal too: a click outside closes it.
            if self.rini.rinimenu.panel.is_open() && !overlay {
                self.rini.panel_press(pos);
                self.rini.swallowed_button = Some(button);
                self.run_effects();
                self.apply_pending_focus();
                return;
            }
            // So is a tray icon's menu.
            if self.rini.tray_menu_open() && !overlay {
                self.rini.tray_menu_click(pos);
                self.rini.swallowed_button = Some(button);
                return;
            }
            // The launcher is modal: a click picks a result or, outside, closes it.
            if self.rini.launcher.output.is_some() && !overlay {
                self.rini.launcher_click(pos);
                self.rini.swallowed_button = Some(button);
                self.apply_pending_focus();
                return;
            }
            // The workspace list: a click on it goes to a workspace; anywhere else closes it
            // and goes on.
            if self.rini.ws_menu_open() && !overlay && self.rini.ws_menu_click(pos) {
                self.rini.swallowed_button = Some(button);
                self.apply_pending_focus();
                return;
            }
            let hit = self.rini.hit_test(pos);
            // The lists under the island (Mod+B, Mod+N) close on a click anywhere but its card (a
            // click on a copy there closes it once it's done).
            let listing = self.rini.clipboard.picker.is_some() || self.rini.notify_popups.pick.is_some();
            if listing && !matches!(hit, PointerHit::Menu) && !overlay {
                self.rini.close_pickers();
                self.rini.refresh_menu();
            }

            // Mouse binds (Mod+drag).
            let mods = self
                .rini
                .seat
                .get_keyboard()
                .map(|k| Mods::from_state(&k.modifier_state()))
                .unwrap_or_default();
            let bind = self
                .rini
                .config
                .compiled
                .mouse_binds
                .iter()
                .find(|b| b.combo.button == button && b.combo.mods == mods)
                .map(|b| b.action.clone());
            if let Some(action) = bind
                && !self.rini.is_locked()
                && let PointerHit::Surface { owner: HitOwner::Window(id), .. } = hit
            {
                match action {
                    Action::MoveWindow => {
                        super::grabs::start_move_with_button(self, id, button, serial);
                        self.rini.swallowed_button = Some(button);
                        return;
                    }
                    Action::ResizeWindow => {
                        // A floating window from its nearest corner; a tile by the lines beside it.
                        if self.rini.window(id).is_some_and(|w| w.floating) {
                            super::grabs::start_resize_with_button(self, id, button, serial, pos);
                        } else {
                            super::grabs::start_tile_resize(self, id, button, serial, pos);
                        }
                        self.rini.swallowed_button = Some(button);
                        return;
                    }
                    other => {
                        self.rini.swallowed_button = Some(button);
                        self.do_action(other, time);
                        return;
                    }
                }
            }

            match hit {
                PointerHit::Slot { workspace, index, window } => {
                    // A window of the board that's up gets the focus; another board comes up
                    // with the window it had focused. The pointer stays where it was clicked:
                    // the press counts as the pointer's doing (no warp into the window).
                    match window {
                        Some(id) if self.rini.rail_entry_is_up(workspace, index) => self.rini.focus_window(id),
                        _ => self.rini.select_set(workspace, index, None),
                    }
                    self.rini.swallowed_button = Some(button);
                    self.apply_pending_focus();
                    return;
                }
                PointerHit::Menu => {
                    if let Some(output) = self.rini.output_under(pos) {
                        self.rini.menu_click(&output, pos, button);
                        self.run_effects();
                    }
                    self.rini.swallowed_button = Some(button);
                    return;
                }
                PointerHit::Tab(id) => {
                    if button == BTN_MIDDLE {
                        self.rini.close_window(id);
                    } else {
                        self.rini.activate_tab(id);
                    }
                    self.rini.swallowed_button = Some(button);
                    self.apply_pending_focus();
                    return;
                }
                // Just outside a floating window: resizing it from that edge.
                PointerHit::Edge { window, edges } if button == BTN_LEFT => {
                    self.rini.focus_window(window);
                    super::grabs::start_resize_edges(self, window, button, serial, edges);
                    self.rini.swallowed_button = Some(button);
                    return;
                }
                // The line between tiles: the tiles on both sides resize as it's dragged.
                PointerHit::Gap { workspace, handles } if button == BTN_LEFT => {
                    super::grabs::start_split(self, workspace, handles, button, serial, pos);
                    self.rini.swallowed_button = Some(button);
                    return;
                }
                PointerHit::Surface { owner, .. } => self.rini.focus_owner(&owner),
                _ => (),
            }
            if let Some(output) = self.rini.output_under(pos) {
                self.rini.focused_output = Some(output);
            }
            self.apply_pending_focus();
        }

        // A press that reaches a window (or one of its popup menus) is using it on purpose.
        if state == ButtonState::Pressed
            && let Some(surface) = pointer.current_focus()
        {
            self.rini.note_surface_interaction(&surface);
        }
        pointer.button(self, &ButtonEvent { button, state, serial, time });
        pointer.frame(self);
    }

    pub(super) fn on_pointer_axis<B: InputBackend>(&mut self, event: B::PointerAxisEvent) {
        self.rini.show_cursor();
        let source = event.source();
        let input = &self.rini.config.input;
        // How far each way goes and whether sideways is turned round, for the touchpad or the
        // mouse, and this device's own settings.
        let device = self.rini.config.device_config(&smithay::backend::input::Device::name(&event.device()));
        let tuning = match source {
            AxisSource::Finger => {
                let t = &input.touchpad;
                axis_tuning(t.scroll_factor, t.scroll_factor_horizontal, t.natural_scroll, t.natural_scroll_horizontal, device)
            }
            _ => {
                let p = &input.pointer;
                axis_tuning(p.scroll_factor, p.scroll_factor_horizontal, p.natural_scroll, p.natural_scroll_horizontal, device)
            }
        };
        let factor = tuning.vertical;
        let h_factor = tuning.horizontal * if tuning.invert_horizontal { -1.0 } else { 1.0 };

        let amount = |axis| {
            event
                .amount(axis)
                .or_else(|| event.amount_v120(axis).map(|v| v * 15.0 / 120.0))
                .unwrap_or(0.0)
        };
        let horizontal = amount(Axis::Horizontal);
        let vertical = amount(Axis::Vertical);

        let pos = self.rini.pointer_location();
        if self.rini.launcher_hit(pos).is_some() {
            self.rini.launcher_axis(vertical * factor);
            return;
        }
        if self.rini.panel_hit(pos) {
            self.rini.panel_axis(pos, horizontal * h_factor, vertical * factor, source == AxisSource::Wheel);
            self.run_effects();
            return;
        }

        let mut frame = AxisFrame::new(event.time()).source(source);
        if horizontal != 0.0 {
            // Turned round sideways only: its direction says so too.
            let direction = match (event.relative_direction(Axis::Horizontal), tuning.invert_horizontal) {
                (d, false) => d,
                (smithay::backend::input::AxisRelativeDirection::Identical, true) => smithay::backend::input::AxisRelativeDirection::Inverted,
                (smithay::backend::input::AxisRelativeDirection::Inverted, true) => smithay::backend::input::AxisRelativeDirection::Identical,
            };
            frame = frame.relative_direction(Axis::Horizontal, direction).value(Axis::Horizontal, horizontal * h_factor);
            if let Some(v120) = event.amount_v120(Axis::Horizontal) {
                frame = frame.v120(Axis::Horizontal, (v120 * h_factor) as i32);
            }
        }
        if vertical != 0.0 {
            frame = frame
                .relative_direction(Axis::Vertical, event.relative_direction(Axis::Vertical))
                .value(Axis::Vertical, vertical * factor);
            if let Some(v120) = event.amount_v120(Axis::Vertical) {
                frame = frame.v120(Axis::Vertical, (v120 * factor) as i32);
            }
        }
        if source == AxisSource::Finger {
            if event.amount(Axis::Horizontal) == Some(0.0) {
                frame = frame.stop(Axis::Horizontal);
            }
            if event.amount(Axis::Vertical) == Some(0.0) {
                frame = frame.stop(Axis::Vertical);
            }
        }
        let pointer = self.rini.seat.get_pointer().unwrap();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Moves the pointer after a keyboard-driven output switch.
    pub fn apply_pending_warp(&mut self) {
        let Some(pos) = self.rini.pending_warp.take() else { return };
        let under = self.rini.pointer_focus(pos);
        self.pointer_moved_to(pos, under, SERIAL_COUNTER.next_serial(), smithay::backend::input::InputTime::now());
    }
}

/// How a scroll goes: how far up and down, how far sideways, and whether sideways turns round
/// against the way libinput turned both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisTuning {
    pub vertical: f64,
    pub horizontal: f64,
    pub invert_horizontal: bool,
}

/// The touchpad's or the mouse's scroll settings, with a device's own over them. libinput's
/// natural scrolling (the device's, else the section's) turns both ways round; a sideways setting
/// that differs turns sideways back here.
pub fn axis_tuning(
    factor: Option<f64>,
    factor_horizontal: Option<f64>,
    natural: Option<bool>,
    natural_horizontal: Option<bool>,
    device: Option<&crate::config::DeviceConfig>,
) -> AxisTuning {
    let vertical = device.and_then(|d| d.scroll_factor).or(factor).unwrap_or(1.0);
    let horizontal = factor_horizontal.unwrap_or(vertical);
    let applied = device.and_then(|d| d.natural_scroll).or(natural).unwrap_or(false);
    let wanted = natural_horizontal.unwrap_or(applied);
    AxisTuning { vertical, horizontal, invert_horizontal: wanted != applied }
}

#[cfg(test)]
mod axis_tests {
    use super::*;

    #[test]
    fn floating_edges_are_grabbed_just_outside() {
        let rect = crate::layout::tiling::Rect::new((100.0, 100.0).into(), (400.0, 300.0).into());
        let at = |x: f64, y: f64| edge_at(rect, (x, y).into());
        assert_eq!(at(300.0, 200.0), None, "inside: the window's own");
        assert_eq!(at(300.0, 80.0), None, "too far out");
        let right = at(504.0, 250.0).unwrap();
        assert!(right.right && !right.top && !right.bottom && !right.left);
        let corner = at(495.0, 404.0).unwrap();
        assert!(corner.right && corner.bottom, "near the corner, both: {corner:?}");
        assert_eq!(corner.cursor(), smithay::input::pointer::CursorIcon::NwseResize);
        assert_eq!(at(96.0, 250.0).unwrap().cursor(), smithay::input::pointer::CursorIcon::EwResize);
    }

    #[test]
    fn gap_cursors() {
        use crate::layout::tiling::SplitHandle;
        use smithay::input::pointer::CursorIcon;
        let h = |horizontal| SplitHandle { path: Vec::new(), horizontal, rect: Default::default() };
        assert_eq!(gap_cursor(&[h(true)]), CursorIcon::EwResize);
        assert_eq!(gap_cursor(&[h(false)]), CursorIcon::NsResize);
        assert_eq!(gap_cursor(&[h(true), h(false)]), CursorIcon::AllScroll);
    }

    #[test]
    fn scrolling_is_tuned_each_way() {
        // Nothing set: as libinput sends it.
        assert_eq!(axis_tuning(None, None, None, None, None), AxisTuning { vertical: 1.0, horizontal: 1.0, invert_horizontal: false });
        // One speed for both, or sideways its own.
        assert_eq!(axis_tuning(Some(1.5), None, None, None, None).horizontal, 1.5);
        assert_eq!(axis_tuning(Some(1.5), Some(0.5), None, None, None).horizontal, 0.5);
        // Natural both ways (libinput's), or sideways the other way round.
        assert!(!axis_tuning(None, None, Some(true), None, None).invert_horizontal);
        assert!(axis_tuning(None, None, Some(true), Some(false), None).invert_horizontal);
        assert!(axis_tuning(None, None, Some(false), Some(true), None).invert_horizontal);
        // A device's own natural scrolling and speed (libinput turned it by the device's).
        let mouse = crate::config::DeviceConfig { natural_scroll: Some(true), scroll_factor: Some(2.0), ..Default::default() };
        let t = axis_tuning(Some(1.0), None, Some(false), None, Some(&mouse));
        assert_eq!((t.vertical, t.horizontal, t.invert_horizontal), (2.0, 2.0, false));
        assert!(axis_tuning(Some(1.0), None, Some(false), Some(false), Some(&mouse)).invert_horizontal, "sideways set on its own wins");
    }
}
