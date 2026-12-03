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
use crate::config::Action;
use crate::layout::stage::thumbnail_box;
use crate::layout::tilt::Tilt;
use crate::state::{Oppas, State};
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
    /// oppmenu.
    Menu,
    /// The launcher panel.
    Launcher,
    /// The control center (or a slider in it being dragged).
    Panel,
    /// The dimmed area around a shown special workspace.
    Blocked,
    Nothing,
}

#[derive(Debug, Clone)]
pub enum HitOwner {
    Window(WindowId),
    Layer(WlrLayerSurface),
    Lock,
}

impl Oppas {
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
        if self.panel_hit(pos) || self.oppmenu.panel.dragging() {
            return PointerHit::Panel;
        }

        let workspaces: Vec<_> = os.special.into_iter().chain(std::iter::once(os.workspace)).collect();
        // Pinned windows (picture-in-picture) are above everything but the overlay layer.
        for &ws in &workspaces {
            let Some(workspace) = self.workspace(ws) else { continue };
            for &id in workspace.pinned_floating.iter().rev() {
                if let Some(hit) = self.window_hit(id, pos) {
                    return hit;
                }
            }
        }
        let on_menu = self.menu_visible(&output) && self.menu_card_rect(&output).is_some_and(|r| r.contains(pos));
        // Fullscreen windows cover the top layer (oppmenu shows over them for critical
        // notifications only).
        if on_menu && self.critical_popup() {
            return PointerHit::Menu;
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
        // oppmenu is drawn above the workspaces, floating windows and specials included.
        if on_menu {
            return PointerHit::Menu;
        }
        // So is a rail peeking out over the canvas.
        if let Some(hit) = self.peek_hit(&output, pos) {
            return hit;
        }

        for (i, &ws) in workspaces.iter().enumerate() {
            let Some(workspace) = self.workspace(ws) else { continue };
            let set = workspace.set();
            for &id in set.floating.iter().rev() {
                if let Some(hit) = self.window_hit(id, pos) {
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
        if pos.x > full.column.loc.x + full.column.size.w || pos.x < geo.loc.x {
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
            let set = workspace.strip.sets.get(index)?.id;
            let window = workspace
                .placements
                .iter()
                .rev()
                .find(|p| p.strip().is_some_and(|view| view.set == set && view.sub.contains((u, v))))
                .map(|p| p.id);
            return Some(PointerHit::Slot { workspace: ws, index, window });
        }
        Some(PointerHit::Blocked)
    }

    fn slot_at(&self, ws: WorkspaceId, pos: Point<f64, Logical>) -> Option<PointerHit> {
        let workspace = self.workspace(ws)?;
        let f = self.config.layout.stage.perspective;
        // Compact tiles are plain squares: a click stages the board.
        if self.workspace_output(ws).is_some_and(|o| self.rail_mode(&o) == crate::config::RailMode::Compact) {
            let slot = workspace.slots.iter().find(|s| s.slot.contains(pos))?;
            return Some(PointerHit::Slot { workspace: ws, index: slot.index, window: None });
        }
        for slot in &workspace.slots {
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
        self.oppas.show_cursor();
        let pointer = self.oppas.seat.get_pointer().unwrap();
        let mut pos = pointer.current_location();
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.oppas.pointer_focus(pos);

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
        pos = self.oppas.clamp_to_outputs(pos, pointer.current_location());
        let new_under = self.oppas.pointer_focus(pos);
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
        self.oppas.show_cursor();
        let Some(output) = self.oppas.outputs.first().map(|o| o.output.clone()) else { return };
        let geo = output_geometry(&output);
        let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.oppas.pointer_focus(pos);
        self.pointer_moved_to(pos, under, serial, event.time());
    }

    pub(super) fn pointer_moved_to(
        &mut self,
        pos: Point<f64, Logical>,
        under: Option<(WlSurface, Point<f64, Logical>)>,
        serial: smithay::utils::Serial,
        time: smithay::backend::input::InputTime,
    ) {
        let pointer = self.oppas.seat.get_pointer().unwrap();
        let old_output = self.oppas.output_under(pointer.current_location());
        if self.oppas.launcher.output.is_some() {
            self.oppas.launcher_hover(pos);
        }
        if self.oppas.tray_menu_open() {
            self.oppas.tray_menu_motion(pos);
        }
        if self.oppas.overlay_open() {
            self.oppas.overlay_hover(pos);
        } else if self.oppas.oppmenu.panel.is_open() {
            self.oppas.panel_motion(pos);
            self.run_effects();
        } else if self.oppas.launcher.output.is_none() && !pointer.is_grabbed() {
            self.oppas.rail_motion(pos);
            self.oppas.menu_motion(pos);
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

        let new_output = self.oppas.output_under(pos);
        if let Some(output) = &new_output {
            if old_output.as_ref() != Some(output) {
                self.oppas.focused_output = Some(output.clone());
                if let Some(old) = old_output {
                    self.oppas.queue_redraw(&old);
                }
            }
            self.oppas.queue_redraw(output);
        }

        if self.oppas.config.general.focus_follows_mouse && !pointer.is_grabbed() {
            // Only going into another window moves the focus.
            let under = self.oppas.hover_target(pos);
            let entered = under != self.oppas.hover_window;
            self.oppas.hover_window = under;
            if entered
                && let Some(id) = under
                && self.oppas.focused_window() != Some(id)
            {
                self.oppas.focus_by_pointer = true;
                self.oppas.focus_window(id);
            }
        }
    }

    pub(super) fn on_pointer_button<B: InputBackend>(&mut self, event: B::PointerButtonEvent) {
        self.oppas.show_cursor();
        self.pointer_button(event.button_code(), event.state(), event.time());
    }

    /// A button pressed or released at the pointer (from a device, or `pointer click`).
    pub(super) fn pointer_button(&mut self, button: u32, state: ButtonState, time: smithay::backend::input::InputTime) {
        let pointer = self.oppas.seat.get_pointer().unwrap();
        let serial = SERIAL_COUNTER.next_serial();
        let pos = pointer.current_location();

        if state == ButtonState::Released && self.oppas.oppmenu.panel.is_open() {
            self.oppas.panel_release(pos);
            self.run_effects();
        }
        if state == ButtonState::Released && self.oppas.swallowed_button == Some(button) {
            self.oppas.swallowed_button = None;
            return;
        }

        if state == ButtonState::Pressed && !pointer.is_grabbed() {
            // Whatever this click focuses, the pointer is already where it should be.
            self.oppas.focus_by_pointer = true;
            // A click on the overlay layer (slurp) goes to it, past anything modal.
            let overlay = self.oppas.overlay_at(pos);
            // Alt+Tab's and Super+Tab's overlay: a click picks what's under it, or outside
            // closes it.
            if self.oppas.overlay_open() && !overlay {
                self.oppas.overlay_click(pos);
                self.oppas.swallowed_button = Some(button);
                self.apply_pending_focus();
                self.apply_pending_warp();
                return;
            }
            // The control center is modal too: a click outside closes it.
            if self.oppas.oppmenu.panel.is_open() && !overlay {
                self.oppas.panel_press(pos);
                self.oppas.swallowed_button = Some(button);
                self.run_effects();
                self.apply_pending_focus();
                return;
            }
            // So is a tray icon's menu.
            if self.oppas.tray_menu_open() && !overlay {
                self.oppas.tray_menu_click(pos);
                self.oppas.swallowed_button = Some(button);
                return;
            }
            // The launcher is modal: a click picks a result or, outside, closes it.
            if self.oppas.launcher.output.is_some() && !overlay {
                self.oppas.launcher_click(pos);
                self.oppas.swallowed_button = Some(button);
                self.apply_pending_focus();
                return;
            }
            // The workspace list: a click on it goes to a workspace; anywhere else closes it
            // and goes on.
            if self.oppas.ws_menu_open() && !overlay && self.oppas.ws_menu_click(pos) {
                self.oppas.swallowed_button = Some(button);
                self.apply_pending_focus();
                return;
            }
            let hit = self.oppas.hit_test(pos);
            // The clipboard list (Mod+B) closes on a click anywhere but its card (a click on a
            // copy there closes it once it's done).
            if self.oppas.clipboard.picker.is_some() && !matches!(hit, PointerHit::Menu) && !overlay {
                self.oppas.close_picker();
                self.oppas.refresh_menu();
            }

            // Mouse binds (Mod+drag).
            let mods = self
                .oppas
                .seat
                .get_keyboard()
                .map(|k| Mods::from_state(&k.modifier_state()))
                .unwrap_or_default();
            let bind = self
                .oppas
                .config
                .compiled
                .mouse_binds
                .iter()
                .find(|b| b.combo.button == button && b.combo.mods == mods)
                .map(|b| b.action.clone());
            if let Some(action) = bind
                && !self.oppas.is_locked()
                && let PointerHit::Surface { owner: HitOwner::Window(id), .. } = hit
            {
                match action {
                    Action::MoveWindow => {
                        super::grabs::start_move_with_button(self, id, button, serial);
                        self.oppas.swallowed_button = Some(button);
                        return;
                    }
                    Action::ResizeWindow => {
                        super::grabs::start_resize_with_button(self, id, button, serial, pos);
                        self.oppas.swallowed_button = Some(button);
                        return;
                    }
                    other => {
                        self.oppas.swallowed_button = Some(button);
                        self.do_action(other, time);
                        return;
                    }
                }
            }

            match hit {
                PointerHit::Slot { workspace, index, window } => {
                    // A window of the board that's up gets the focus; another board comes up
                    // with the window it had focused, and the pointer goes along into it (so
                    // hovering on the way back doesn't take the focus elsewhere).
                    match window {
                        Some(id) if self.oppas.rail_entry_is_up(workspace, index) => self.oppas.focus_window(id),
                        _ => {
                            self.oppas.select_set(workspace, index, None);
                            self.oppas.focus_by_pointer = false;
                        }
                    }
                    self.oppas.swallowed_button = Some(button);
                    self.apply_pending_focus();
                    return;
                }
                PointerHit::Menu => {
                    if let Some(output) = self.oppas.output_under(pos) {
                        self.oppas.menu_click(&output, pos, button);
                        self.run_effects();
                    }
                    self.oppas.swallowed_button = Some(button);
                    return;
                }
                PointerHit::Tab(id) => {
                    if button == BTN_MIDDLE {
                        self.oppas.close_window(id);
                    } else {
                        self.oppas.activate_tab(id);
                    }
                    self.oppas.swallowed_button = Some(button);
                    self.apply_pending_focus();
                    return;
                }
                PointerHit::Surface { owner, .. } => self.oppas.focus_owner(&owner),
                _ => (),
            }
            if let Some(output) = self.oppas.output_under(pos) {
                self.oppas.focused_output = Some(output);
            }
            self.apply_pending_focus();
        }

        // A press that reaches a window (or one of its popup menus) is using it on purpose.
        if state == ButtonState::Pressed
            && let Some(surface) = pointer.current_focus()
        {
            self.oppas.note_surface_interaction(&surface);
        }
        pointer.button(self, &ButtonEvent { button, state, serial, time });
        pointer.frame(self);
    }

    pub(super) fn on_pointer_axis<B: InputBackend>(&mut self, event: B::PointerAxisEvent) {
        self.oppas.show_cursor();
        let source = event.source();
        let input = &self.oppas.config.input;
        let factor = match source {
            AxisSource::Finger => input.touchpad.scroll_factor,
            _ => input.pointer.scroll_factor,
        }
        .unwrap_or(1.0);

        let amount = |axis| {
            event
                .amount(axis)
                .or_else(|| event.amount_v120(axis).map(|v| v * 15.0 / 120.0))
                .unwrap_or(0.0)
        };
        let horizontal = amount(Axis::Horizontal);
        let vertical = amount(Axis::Vertical);

        let pos = self.oppas.pointer_location();
        if self.oppas.launcher_hit(pos).is_some() {
            self.oppas.launcher_axis(vertical * factor);
            return;
        }
        if self.oppas.panel_hit(pos) {
            self.oppas.panel_axis(pos, horizontal * factor, vertical * factor, source == AxisSource::Wheel);
            self.run_effects();
            return;
        }

        let mut frame = AxisFrame::new(event.time()).source(source);
        if horizontal != 0.0 {
            frame = frame
                .relative_direction(Axis::Horizontal, event.relative_direction(Axis::Horizontal))
                .value(Axis::Horizontal, horizontal * factor);
            if let Some(v120) = event.amount_v120(Axis::Horizontal) {
                frame = frame.v120(Axis::Horizontal, (v120 * factor) as i32);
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
        let pointer = self.oppas.seat.get_pointer().unwrap();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Moves the pointer after a keyboard-driven output switch.
    pub fn apply_pending_warp(&mut self) {
        let Some(pos) = self.oppas.pending_warp.take() else { return };
        let under = self.oppas.pointer_focus(pos);
        self.pointer_moved_to(pos, under, SERIAL_COUNTER.next_serial(), smithay::backend::input::InputTime::now());
    }
}
