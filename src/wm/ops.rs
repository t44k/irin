//! Window-management operations on the model.

use smithay::desktop::{Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::Seat;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use tracing::debug;

use super::{
    FrameClock, MapTarget, Mapped, OutputState, RedrawState, WindowId, Workspace, WorkspaceId,
    WorkspaceKind, output_geometry,
};
use crate::config::{RuleLength, RuleWorkspace};
use crate::config::action::{Direction, OutputTarget, WorkspaceTarget};
use crate::layout::pin::{self, SizeHints};
use crate::layout::set::Strip;
use crate::layout::set::Tile;
use crate::layout::stage::{StripLayout, strip_layout, thumbnail_box};
use crate::layout::tiling::{Rect, TileId};
use std::collections::HashMap;
use crate::layout::{Placement, SlotView, StripView, TitlebarView, Visual};
use crate::state::{Irin, State};

#[derive(Debug, Clone, PartialEq)]
pub enum FocusTarget {
    None,
    Window(WindowId),
    /// A layer surface that asked for keyboard focus on demand and was clicked.
    Layer(WlrLayerSurface),
}

/// The number a workspace numbered `n` moves to, one place on (`next`) or back; none before 1.
fn swapped_number(n: u32, next: bool) -> Option<u32> {
    if next { n.checked_add(1) } else { n.checked_sub(1).filter(|&m| m >= 1) }
}

impl Irin {
    // ---------------------------------------------------------------- lookups

    pub fn window(&self, id: WindowId) -> Option<&Mapped> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Mapped> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|w| w.window.wl_surface().as_deref() == Some(surface))
            .map(|w| w.id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    /// The output a workspace is currently shown on, if any.
    pub fn showing_output(&self, ws: WorkspaceId) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| o.workspace == ws || o.special == Some(ws))
            .map(|o| o.output.clone())
    }

    /// The output a workspace belongs to (shown or not).
    pub fn workspace_output(&self, ws: WorkspaceId) -> Option<Output> {
        self.showing_output(ws).or_else(|| self.workspace(ws)?.output.clone())
    }

    pub fn is_visible(&self, ws: WorkspaceId) -> bool {
        self.showing_output(ws).is_some()
    }

    /// Regular workspace first, then the special one shown on top of it.
    pub fn visible_workspaces_on(&self, output: &Output) -> Vec<WorkspaceId> {
        self.output_state(output)
            .map(|o| std::iter::once(o.workspace).chain(o.special).collect())
            .unwrap_or_default()
    }

    pub fn window_ids_on_workspaces(&self, workspaces: &[WorkspaceId]) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|w| workspaces.contains(&w.workspace))
            .map(|w| w.id)
            .collect()
    }

    pub fn placement(&self, id: WindowId) -> Option<&Placement> {
        let ws = self.window(id)?.workspace;
        self.workspace(ws)?.placement(id)
    }

    /// Whether a window is currently drawn only inside a strip slot.
    pub fn is_thumbnail_only(&self, id: WindowId) -> bool {
        matches!(self.placement(id).map(|p| p.visual), Some(Visual::Strip(_)))
    }

    /// Whether a window is drawn live on its output's stage (visible workspace, staged set,
    /// active tab).
    pub fn is_on_stage(&self, id: WindowId) -> bool {
        let Some(mapped) = self.window(id) else { return false };
        self.is_visible(mapped.workspace) && self.placement(id).is_some_and(Placement::is_live)
    }

    pub fn active_output(&self) -> Option<Output> {
        self.focused_output.clone().or_else(|| self.outputs.first().map(|o| o.output.clone()))
    }

    pub fn output_under(&self, pos: Point<f64, Logical>) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| output_geometry(&o.output).to_f64().contains(pos))
            .map(|o| o.output.clone())
    }

    /// The workspace that has focus on an output: the special one when shown.
    pub fn focused_workspace_on(&self, output: &Output) -> Option<WorkspaceId> {
        let os = self.output_state(output)?;
        Some(os.special.unwrap_or(os.workspace))
    }

    pub fn focused_window(&self) -> Option<WindowId> {
        match self.focus {
            FocusTarget::Window(id) => Some(id),
            _ => None,
        }
    }

    // ---------------------------------------------------------------- outputs

    pub fn add_output(&mut self, output: Output, refresh: Option<std::time::Duration>) {
        // Prefer a workspace that lost its output, else the lowest free number.
        let orphan = self
            .workspaces
            .iter()
            .find(|w| !w.is_special() && w.output.is_none())
            .map(|w| w.id);
        let ws = match orphan {
            Some(ws) => ws,
            None => {
                let mut index = 1;
                while self.workspaces.iter().any(|w| w.kind == WorkspaceKind::Regular(index)) {
                    index += 1;
                }
                self.create_workspace(WorkspaceKind::Regular(index), Some(output.clone()))
            }
        };
        // Other orphans follow the first output that comes back.
        for w in &mut self.workspaces {
            if (w.id == ws || w.output.is_none()) && !w.is_special() {
                w.output = Some(output.clone());
            }
        }
        let geometry = output_geometry(&output);
        self.outputs.push(OutputState {
            output: output.clone(),
            workspace: ws,
            previous_workspace: None,
            special: None,
            work_area: geometry,
            redraw: RedrawState::Idle,
            frame_clock: FrameClock::new(refresh),
            frame_callback_sequence: 0,
            animations_running: false,
            lock_surface: None,
            lock_rendered: false,
            lid_off: false,
            submitted_locked: false,
            lock_presented: false,
        });
        if self.focused_output.is_none() {
            self.focused_output = Some(output.clone());
        }
        self.update_work_area(&output);
        self.arrange_output(&output);
        self.queue_redraw(&output);
        // Night light, and the Monitors page, take it in.
        self.rearm_night_timer();
    }

    pub fn remove_output(&mut self, output: &Output) {
        let Some(idx) = self.outputs.iter().position(|o| &o.output == output) else {
            return;
        };
        // The hub can't stay open on a screen that's gone (nor read what its flyout shows).
        if self.irinmenu.panel.output.as_ref() == Some(output) {
            self.close_panel();
        }
        let removed = self.outputs.remove(idx);
        let target = self.outputs.first().map(|o| o.output.clone());
        for ws in &mut self.workspaces {
            if ws.output.as_ref() == Some(output) {
                ws.output = target.clone();
            }
        }
        // The special workspace that was shown there is hidden.
        let _ = removed.special;
        if self.focused_output.as_ref() == Some(output) {
            self.focused_output = target.clone();
        }
        layer_map_for_output(output).cleanup();
        if let Some(target) = target {
            self.arrange_output(&target);
            self.queue_redraw(&target);
        }
        self.maybe_confirm_lock();
        self.rearm_night_timer();
    }

    /// Re-arranges layer surfaces and recomputes the work area left for windows.
    pub fn update_work_area(&mut self, output: &Output) {
        let zone = {
            let mut map = layer_map_for_output(output);
            map.arrange();
            map.non_exclusive_zone()
        };
        let geometry = output_geometry(output);
        let area = Rectangle::new(geometry.loc + zone.loc, zone.size);
        let Some(os) = self.output_state_mut(output) else { return };
        if os.work_area != area {
            os.work_area = area;
            self.arrange_output(output);
        }
    }

    pub fn output_changed(&mut self, output: &Output) {
        self.update_work_area(output);
        self.arrange_output(output);
        self.queue_redraw(output);
        // Its mode or scale may have changed (the Monitors page shows them).
        self.rearm_night_timer();
    }

    // ---------------------------------------------------------------- workspaces

    fn create_workspace(&mut self, kind: WorkspaceKind, output: Option<Output>) -> WorkspaceId {
        let id = WorkspaceId(self.next_id());
        debug!("creating workspace {kind:?}");
        let has_strip = match &kind {
            WorkspaceKind::Special(name) => self.config.special(name).strip,
            WorkspaceKind::Regular(_) => true,
        };
        self.workspaces.push(Workspace {
            id,
            kind,
            output,
            strip: Strip::new(&self.config.layout.default),
            pinned_floating: Vec::new(),
            pinned_tiles: Vec::new(),
            has_strip,
            placements: Vec::new(),
            slots: Vec::new(),
            ghosts: Vec::new(),
            titlebars: Vec::new(),
            stage: Rectangle::default(),
            tiling_area: Rectangle::default(),
            solo: None,
        });
        self.sort_workspaces();
        id
    }

    /// Regular workspaces by number, then the special ones by name.
    fn sort_workspaces(&mut self) {
        self.workspaces.sort_by(|a, b| match (&a.kind, &b.kind) {
            (WorkspaceKind::Regular(x), WorkspaceKind::Regular(y)) => x.cmp(y),
            (WorkspaceKind::Regular(_), WorkspaceKind::Special(_)) => std::cmp::Ordering::Less,
            (WorkspaceKind::Special(_), WorkspaceKind::Regular(_)) => std::cmp::Ordering::Greater,
            (WorkspaceKind::Special(x), WorkspaceKind::Special(y)) => x.cmp(y),
        });
    }

    /// Moves the active output's workspace one place on (`next`) or back: it takes the next
    /// number, and the workspace that had it (if any) takes its old one. Its windows and boards
    /// stay; only where it sits among the others changes.
    pub fn workspace_move(&mut self, next: bool) {
        let Some(output) = self.active_output() else { return };
        let Some(ws) = self.output_state(&output).map(|o| o.workspace) else { return };
        let Some(WorkspaceKind::Regular(n)) = self.workspace(ws).map(|w| w.kind.clone()) else { return };
        let Some(target) = swapped_number(n, next) else { return };
        if let Some(other) = self.workspaces.iter_mut().find(|w| w.kind == WorkspaceKind::Regular(target)) {
            other.kind = WorkspaceKind::Regular(n);
        }
        if let Some(w) = self.workspace_mut(ws) {
            w.kind = WorkspaceKind::Regular(target);
        }
        self.sort_workspaces();
        self.refresh_menu();
        self.queue_redraw_all();
    }

    pub fn regular_workspace(&mut self, index: u32) -> WorkspaceId {
        if let Some(ws) = self.workspaces.iter().find(|w| w.kind == WorkspaceKind::Regular(index)) {
            return ws.id;
        }
        let output = self.active_output();
        self.create_workspace(WorkspaceKind::Regular(index), output)
    }

    pub fn special_workspace(&mut self, name: &str) -> WorkspaceId {
        let kind = WorkspaceKind::Special(name.to_string());
        if let Some(ws) = self.workspaces.iter().find(|w| w.kind == kind) {
            return ws.id;
        }
        self.create_workspace(kind, None)
    }

    /// Drops workspaces that are empty and not shown anywhere.
    pub fn cleanup_workspaces(&mut self) {
        let shown: Vec<WorkspaceId> =
            self.outputs.iter().flat_map(|o| std::iter::once(o.workspace).chain(o.special)).collect();
        self.workspaces.retain(|w| !w.is_empty() || shown.contains(&w.id));
        for os in &mut self.outputs {
            if os.previous_workspace.is_some_and(|p| !self.workspaces.iter().any(|w| w.id == p)) {
                os.previous_workspace = None;
            }
        }
    }

    pub fn switch_to_workspace(&mut self, ws: WorkspaceId) {
        let Some(workspace) = self.workspace(ws) else { return };
        if workspace.is_special() {
            return;
        }
        let output = match self.showing_output(ws) {
            Some(output) => {
                // Already visible: just move focus there.
                self.focused_output = Some(output.clone());
                self.focus_workspace(ws);
                return;
            }
            None => workspace.output.clone().or_else(|| self.active_output()),
        };
        let Some(output) = output else { return };
        let Some(os) = self.output_state_mut(&output) else { return };
        if os.workspace == ws {
            return;
        }
        let old = os.workspace;
        os.previous_workspace = Some(old);
        os.workspace = ws;
        // A special workspace shown here stays shown over the new workspace.
        if let Some(w) = self.workspace_mut(ws) {
            w.output = Some(output.clone());
        }
        self.animations.workspace_switch(&output, old, ws, self.workspace_order(old, ws));
        self.focused_output = Some(output.clone());
        self.carry_pinned(&output);
        self.arrange_workspace(ws);
        self.cleanup_workspaces();
        self.focus_workspace(ws);
        self.queue_redraw(&output);
    }

    /// +1 when `to` sorts after `from`, for the slide direction.
    fn workspace_order(&self, from: WorkspaceId, to: WorkspaceId) -> i32 {
        let index = |id| match self.workspace(id).map(|w| &w.kind) {
            Some(WorkspaceKind::Regular(i)) => *i as i64,
            _ => 0,
        };
        if index(to) >= index(from) { 1 } else { -1 }
    }

    pub fn workspace_action(&mut self, target: &WorkspaceTarget) {
        let Some(output) = self.active_output() else { return };
        let Some(current) = self.output_state(&output).map(|o| o.workspace) else { return };
        let ws = match target {
            WorkspaceTarget::Index(index) => self.regular_workspace(*index),
            WorkspaceTarget::Back => match self.output_state(&output).and_then(|o| o.previous_workspace) {
                Some(ws) => ws,
                None => return,
            },
            WorkspaceTarget::Next | WorkspaceTarget::Prev => {
                let current_index = match self.workspace(current).map(|w| &w.kind) {
                    Some(WorkspaceKind::Regular(i)) => *i,
                    _ => 1,
                };
                let next = if *target == WorkspaceTarget::Next {
                    current_index + 1
                } else if current_index > 1 {
                    current_index - 1
                } else {
                    return;
                };
                self.regular_workspace(next)
            }
        };
        self.switch_to_workspace(ws);
    }

    /// Focuses the remembered window of a workspace (or nothing).
    pub fn focus_workspace(&mut self, ws: WorkspaceId) {
        let target = self.workspace(ws).and_then(|w| remembered_focus(w));
        self.focus = match target {
            Some(id) => FocusTarget::Window(id),
            None => FocusTarget::None,
        };
        self.refresh_focus();
    }

    /// Takes the special workspace shown on `output` (if any) off it, without moving the focus.
    pub fn hide_special(&mut self, output: &Output) {
        let Some(ws) = self.output_state(output).and_then(|o| o.special) else { return };
        if let Some(os) = self.output_state_mut(output) {
            os.special = None;
        }
        self.animations.special_toggled(output, ws, false);
        self.carry_pinned(output);
        self.cleanup_workspaces();
        self.queue_redraw(output);
    }

    pub fn toggle_special(&mut self, name: &str) {
        let Some(output) = self.active_output() else { return };
        let ws = self.special_workspace(name);
        let shown_on = self.showing_output(ws);
        if shown_on.as_ref() == Some(&output) {
            if let Some(os) = self.output_state_mut(&output) {
                os.special = None;
            }
            self.animations.special_toggled(&output, ws, false);
            self.carry_pinned(&output);
            let regular = self.output_state(&output).map(|o| o.workspace);
            self.cleanup_workspaces();
            if let Some(regular) = regular {
                self.focus_workspace(regular);
            }
        } else {
            if let Some(other) = shown_on
                && let Some(os) = self.output_state_mut(&other)
            {
                os.special = None;
                self.queue_redraw(&other);
                self.carry_pinned(&other);
            }
            if let Some(os) = self.output_state_mut(&output) {
                os.special = Some(ws);
            }
            if let Some(w) = self.workspace_mut(ws) {
                w.output = Some(output.clone());
            }
            self.carry_pinned(&output);
            self.arrange_workspace(ws);
            self.animations.special_toggled(&output, ws, true);
            let empty = self.workspace(ws).is_some_and(|w| w.is_empty());
            let special = self.config.special(name);
            if empty && let Some(cmd) = special.spawn_on_empty {
                self.pending_spawn_targets.push((ws, std::time::Instant::now()));
                crate::spawn::spawn_shell(self, &cmd);
            }
            self.focus_workspace(ws);
        }
        self.queue_redraw(&output);
    }

    pub fn move_window_to_workspace(&mut self, id: WindowId, ws: WorkspaceId, silent: bool) {
        let Some(old) = self.window(id).map(|w| w.workspace) else { return };
        if old == ws {
            return;
        }
        self.unpin(id);
        let floating = self.window(id).is_some_and(|w| w.floating);
        self.detach_from_workspace(id, old);
        if let Some(w) = self.window_mut(id) {
            w.workspace = ws;
            w.fullscreen = false;
            w.maximized = false;
        }
        let stage = self.tiling_rect(ws);
        if let Some(workspace) = self.workspace_mut(ws) {
            let set = workspace.set_mut();
            if floating {
                set.add_floating(id);
            } else {
                set.add_tiled(id, stage, false);
            }
            set.focus = Some(id);
            workspace.strip.normalize();
        }
        self.arrange_workspace(old);
        self.arrange_workspace(ws);
        if let Some(output) = self.workspace_output(old) {
            self.queue_redraw(&output);
        }
        if silent {
            if self.focused_window() == Some(id) {
                self.focus_workspace(old);
            }
        } else if self.workspace(ws).is_some_and(|w| w.is_special()) {
            if !self.is_visible(ws)
                && let WorkspaceKind::Special(name) = self.workspace(ws).unwrap().kind.clone()
            {
                self.toggle_special(&name);
            }
            self.focus_window(id);
        } else {
            self.switch_to_workspace(ws);
            self.focus_window(id);
        }
        self.cleanup_workspaces();
    }

    // ---------------------------------------------------------------- windows

    /// What the window rules (and the built-in picture-in-picture checks) say about a window
    /// with this app id and title.
    fn rule_verdict(&self, app_id: &str, title: &str) -> RuleVerdict {
        // Picture-in-picture floats above everything and leaves the focus where it is.
        let pip = is_picture_in_picture(app_id, title);
        let mut v = RuleVerdict { pip, pinned: pip, silent: pip, ..RuleVerdict::default() };
        for rule in &self.config.compiled.rules {
            if !rule.matches(app_id, title) {
                continue;
            }
            if let Some(ws) = &rule.workspace {
                v.workspace = Some(ws.clone());
                v.silent = rule.silent;
            }
            v.floating = rule.floating.or(v.floating);
            v.fullscreen = rule.fullscreen.unwrap_or(v.fullscreen);
            v.size = rule.size.or(v.size);
            v.new_set |= rule.new_set;
            v.pinned = rule.pin.unwrap_or(v.pinned);
            v.opacity = v.opacity.or(rule.opacity);
        }
        v
    }

    /// The rules' optimal size for a window of `app_id` and `title` when it floats, in the work
    /// area `area`.
    pub fn rule_float_size(&self, app_id: &str, title: &str, area: Size<i32, Logical>) -> Option<Size<i32, Logical>> {
        let [w, h] = self.rule_verdict(app_id, title).size?;
        Some(Size::from((w.resolve(area.w), h.resolve(area.h))))
    }

    /// Decides where a new toplevel goes, from the window rules.
    pub fn resolve_map_target(&mut self, window: &Window) -> MapTarget {
        let (app_id, title) = toplevel_ids(window);
        let RuleVerdict { pip, workspace: mut target_ws, floating, fullscreen, pinned, mut silent, size, mut new_set, .. } =
            self.rule_verdict(&app_id, &title);
        // Dialogs and fixed-size windows float.
        let toplevel = window.toplevel().unwrap();
        let is_dialog = toplevel.parent().is_some();
        let fixed = with_states(toplevel.wl_surface(), |states| {
            let cached = states.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let mut guard = cached;
            let current = guard.current();
            current.min_size.w > 0 && current.min_size == current.max_size
        });
        // A pinned window is pinned as it opens: floating above the sets, or tiled in a band.
        let floating = floating.unwrap_or(pip || is_dialog || fixed);

        // A window of a special workspace's autostart command goes there, quietly.
        let now = std::time::Instant::now();
        self.pending_autostart.retain(|(_, _, at)| now.duration_since(*at) < AUTOSTART_CLAIM);
        if target_ws.is_none()
            && !self.pending_autostart.is_empty()
            && let Some(session) = client_pid(window, &self.display_handle).and_then(crate::spawn::session_of)
            && let Some((_, name, _)) = self.pending_autostart.iter().find(|(s, _, _)| *s == session)
        {
            target_ws = Some(RuleWorkspace::Special(name.clone()));
            silent = true;
            // Each on a board of its own.
            new_set = true;
        }
        // A pending `spawn_on_empty` claims the next window (within a few seconds).
        self.pending_spawn_targets.retain(|(_, at)| now.duration_since(*at).as_secs() < 10);
        let workspace = match target_ws {
            Some(RuleWorkspace::Index(index)) => self.regular_workspace(index),
            Some(RuleWorkspace::Special(name)) => self.special_workspace(&name),
            None => match self.pending_spawn_targets.pop() {
                Some((ws, _)) if self.workspace(ws).is_some() => ws,
                _ => {
                    let output = self.active_output();
                    match output.and_then(|o| self.focused_workspace_on(&o)) {
                        Some(ws) => ws,
                        None => self.regular_workspace(1),
                    }
                }
            },
        };
        // Sizes in percent are of the output's usable area.
        let area = self
            .workspace_output(workspace)
            .or_else(|| self.active_output())
            .and_then(|o| self.output_state(&o))
            .map(|o| o.work_area.size)
            .unwrap_or_default();
        let size = size.map(|[w, h]: [RuleLength; 2]| [w.resolve(area.w), h.resolve(area.h)]);
        MapTarget { workspace, floating, fullscreen, silent, size, new_set, pinned }
    }

    /// Size and states for the initial configure of a new toplevel.
    pub fn configure_unmapped(&self, window: &Window, target: &MapTarget) {
        let toplevel = window.toplevel().unwrap();
        let output = self.workspace_output(target.workspace).or_else(|| self.active_output());
        let size = match (&output, target.fullscreen, target.floating) {
            (Some(output), true, _) => Some(output_geometry(output).size),
            (_, _, true) => target.size.map(|[w, h]| Size::from((w, h))),
            (Some(_), false, false) => self.workspace(target.workspace).map(|ws| {
                let stage = self.tiling_rect(target.workspace);
                let set = if target.new_set { ws.strip.sets.last().unwrap_or(ws.set()) } else { ws.set() };
                let rect = set.predict_new(stage, self.config.layout.gaps_in, self.config.layout.groups.join);
                Size::from((rect.size.w.round() as i32, rect.size.h.round() as i32))
            }),
            (None, _, _) => None,
        };
        let bounds = output.as_ref().and_then(|o| self.output_state(o)).map(|o| o.work_area.size);
        toplevel.with_pending_state(|state| {
            state.size = size;
            state.bounds = bounds;
            if target.fullscreen {
                state.states.set(xdg_toplevel::State::Fullscreen);
            }
            if !target.floating && !target.fullscreen {
                for s in TILED {
                    state.states.set(s);
                }
            }
        });
    }

    pub fn map_window(&mut self, window: Window, target: MapTarget) -> WindowId {
        let id = WindowId(self.next_id());
        let (app_id, title) = toplevel_ids(&window);
        let ws = if self.workspace(target.workspace).is_some() {
            target.workspace
        } else {
            let output = self.active_output();
            match output.and_then(|o| self.focused_workspace_on(&o)) {
                Some(ws) => ws,
                None => self.regular_workspace(1),
            }
        };
        let border = match self.workspace(ws).map(|w| w.kind.clone()) {
            Some(WorkspaceKind::Special(name)) => self.config.special(&name).border,
            _ => true,
        };
        let float_rect = if target.floating {
            let geo = window.geometry();
            let size = target.size.map(|[w, h]| Size::from((w, h))).unwrap_or(geo.size);
            let area = self
                .workspace_output(ws)
                .and_then(|o| self.output_state(&o))
                .map(|o| o.work_area)
                .unwrap_or_default();
            // Pinned ones (picture-in-picture) go to the bottom right corner, the rest in the middle.
            let loc = if target.pinned {
                let margin = self.config.layout.gaps_out.round() as i32;
                area.loc + Point::from((area.size.w - size.w - margin, area.size.h - size.h - margin))
            } else {
                area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2))
            };
            Some(Rectangle::new(loc, size))
        } else {
            None
        };
        let pid = client_pid(&window, &self.display_handle);
        debug!(?id, %app_id, %title, "mapping window");
        let opacity = self.rule_verdict(&app_id, &title).opacity.unwrap_or(1.0) as f32;
        self.windows.push(Mapped {
            id,
            window,
            workspace: ws,
            floating: target.floating,
            float_rect,
            fullscreen: false,
            maximized: false,
            urgent: false,
            app_id,
            title,
            pid,
            commits: 0,
            thumbnail: None,
            last_thumbnail_frame: None,
            border,
            opened: std::time::Instant::now(),
            by_hand: false,
            opacity,
        });
        let stage = self.tiling_rect(ws);
        let join = self.config.layout.groups.join;
        if let Some(workspace) = self.workspace_mut(ws) {
            if target.pinned && target.floating {
                workspace.pinned_floating.push(id);
            } else {
                // A rule can open the window in a set of its own (the empty tail).
                let set = if target.new_set {
                    workspace.strip.sets.last_mut().unwrap()
                } else {
                    workspace.strip.current_mut()
                };
                if target.floating {
                    set.add_floating(id);
                } else {
                    set.add_tiled(id, stage, join);
                }
                if set.focus.is_none() || !target.silent {
                    set.focus = Some(id);
                }
                workspace.strip.normalize();
            }
        }
        if target.fullscreen {
            self.set_fullscreen(id, true);
        }
        // Tiled at the rules' optimal size (or beside a tile keeping its own).
        if !target.floating && !target.pinned {
            self.fit_optimal(id);
        }
        self.arrange_workspace(ws);
        // A tiled one gets its band from the tile it would have had.
        if target.pinned && !target.floating {
            self.pin_tile(id);
            self.arrange_workspace(ws);
        }
        self.animations.window_opened(id);

        let visible = self.is_visible(ws);
        if !target.silent && visible {
            self.focus_window(id);
        }
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
        // Its title may have come after the rules looked (before its first frame).
        self.recheck_rules(id);
        id
    }

    /// A window's title or app id came (or changed) soon after it opened, after the rules had
    /// looked: Chromium names its pop-out windows (Google Meet's, Jitsi's) only once they're up.
    /// If the rules or the picture-in-picture checks float it now, it floats (pinned above every
    /// board, if so), unless it was placed by hand meanwhile.
    pub fn recheck_rules(&mut self, id: WindowId) {
        let Some(mapped) = self.window(id) else { return };
        if mapped.by_hand || mapped.opened.elapsed() > RULES_LATE {
            return;
        }
        let (ws, app_id, title) = (mapped.workspace, mapped.app_id.clone(), mapped.title.clone());
        let (floating, fullscreen) = (mapped.floating, mapped.fullscreen);
        let verdict = self.rule_verdict(&app_id, &title);
        // A rule's opacity, for a title that came late.
        if let Some(opacity) = verdict.opacity
            && let Some(w) = self.window_mut(id)
        {
            w.opacity = opacity as f32;
        }
        if floating || fullscreen || !verdict.floating.unwrap_or(verdict.pip) {
            return;
        }
        let area = self.workspace_output(ws).and_then(|o| self.output_state(&o)).map(|o| o.work_area).unwrap_or_default();
        let size = match verdict.size {
            Some([w, h]) => Size::from((w.resolve(area.size.w), h.resolve(area.size.h))),
            None if verdict.pip => pip_size(area.size),
            None => {
                let tile = self.placement(id).map(|p| p.rect.size).unwrap_or_else(|| (900.0, 600.0).into());
                Size::from(((tile.w * 0.8) as i32, (tile.h * 0.8) as i32))
            }
        };
        let loc = if verdict.pinned {
            let margin = self.config.layout.gaps_out.round() as i32;
            area.loc + Point::from((area.size.w - size.w - margin, area.size.h - size.h - margin))
        } else {
            area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2))
        };
        debug!(?id, %app_id, %title, pinned = verdict.pinned, "floating by the rules, late");
        if let Some(workspace) = self.workspace_mut(ws) {
            if let Some(set) = workspace.set_of_mut(id) {
                set.remove(id);
                if !verdict.pinned {
                    set.add_floating(id);
                }
            }
            if verdict.pinned {
                workspace.pinned_floating.push(id);
            }
            workspace.strip.normalize();
        }
        if let Some(w) = self.window_mut(id) {
            w.floating = true;
            w.maximized = false;
            w.float_rect = Some(Rectangle::new(loc, size));
        }
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    /// The user floated, tiled, pinned, moved or resized it: the rules leave it be.
    pub fn placed_by_hand(&mut self, id: WindowId) {
        if let Some(w) = self.window_mut(id) {
            w.by_hand = true;
        }
    }

    /// Takes a window out of its workspace, keeping the layout's focus logic.
    pub(super) fn detach_from_workspace(&mut self, id: WindowId, ws: WorkspaceId) {
        let Some(workspace) = self.workspace_mut(ws) else { return };
        workspace.pinned_floating.retain(|w| *w != id);
        workspace.pinned_tiles.retain(|p| p.id != id);
        let was_current = workspace.set().contains(id);
        let next = workspace.set_of_mut(id).and_then(|set| set.remove(id));
        workspace.strip.normalize();
        if self.focus == FocusTarget::Window(id) {
            self.focus = match next {
                Some(next) if was_current && self.is_visible(ws) => FocusTarget::Window(next),
                _ => FocusTarget::None,
            };
        }
    }

    /// Removes a window from the model (client unmapped or destroyed it).
    pub fn unmap_window(&mut self, id: WindowId) -> Option<Window> {
        let idx = self.windows.iter().position(|w| w.id == id)?;
        let ws = self.windows[idx].workspace;
        self.animations.window_closed(id, &self.windows[idx]);
        self.detach_from_workspace(id, ws);
        self.interactions.retain(|w| *w != id);
        self.overlay_forget_window(id);
        let mapped = self.windows.remove(idx);
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
        self.cleanup_workspaces();
        self.refresh_focus();
        Some(mapped.window)
    }

    pub fn close_window(&self, id: WindowId) {
        if let Some(mapped) = self.window(id) {
            mapped.toplevel().send_close();
        }
    }

    pub fn set_fullscreen(&mut self, id: WindowId, fullscreen: bool) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if fullscreen {
            self.unpin(id);
        }
        let previous = self.workspace(ws).and_then(|w| w.set_of(id)).and_then(|s| s.fullscreen);
        if let Some(previous) = previous.filter(|p| *p != id)
            && let Some(w) = self.window_mut(previous)
        {
            w.fullscreen = false;
        }
        if let Some(w) = self.window_mut(id) {
            w.fullscreen = fullscreen;
        }
        if let Some(set) = self.workspace_mut(ws).and_then(|w| w.set_of_mut(id)) {
            set.fullscreen = fullscreen.then_some(id);
            if fullscreen {
                set.activate(id);
            }
        }
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn set_maximized(&mut self, id: WindowId, maximized: bool) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if maximized {
            self.unpin(id);
        }
        let previous = self.workspace(ws).and_then(|w| w.set_of(id)).and_then(|s| s.maximized);
        if let Some(previous) = previous.filter(|p| *p != id)
            && let Some(w) = self.window_mut(previous)
        {
            w.maximized = false;
        }
        if let Some(w) = self.window_mut(id) {
            w.maximized = maximized;
        }
        if let Some(set) = self.workspace_mut(ws).and_then(|w| w.set_of_mut(id)) {
            set.maximized = maximized.then_some(id);
            if maximized {
                set.activate(id);
            }
        }
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn toggle_floating(&mut self, id: WindowId) {
        self.placed_by_hand(id);
        self.unpin(id);
        let Some(mapped) = self.window(id) else { return };
        let ws = mapped.workspace;
        let floating = !mapped.floating;
        let current = self.placement(id).map(|p| p.rect);
        let stage = self.tiling_rect(ws);
        if let Some(set) = self.workspace_mut(ws).and_then(|w| w.set_of_mut(id)) {
            set.remove(id);
            if floating {
                set.add_floating(id);
            } else {
                set.add_tiled(id, stage, false);
            }
            set.focus = Some(id);
        }
        if !floating {
            self.fit_optimal(id);
        }
        let area = self.workspace_output(ws).and_then(|o| self.output_state(&o)).map(|o| o.work_area).unwrap_or_default();
        // The rules' optimal size, the first time it floats (after that, where it was left).
        let optimal = self.window(id).and_then(|w| self.rule_float_size(&w.app_id, &w.title, area.size));
        if let Some(w) = self.window_mut(id) {
            w.floating = floating;
            if floating && w.float_rect.is_none() {
                w.float_rect = Some(first_float_rect(current, optimal, area));
            }
        }
        self.arrange_workspace(ws);
        self.focus_window(id);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    /// Pins a window, or puts a pinned one back into the staged set. A floating window floats
    /// where it is, above every set; a tiled one gets a band of the stage that every set leaves
    /// free. Either goes along between workspaces.
    pub fn toggle_pin(&mut self, id: WindowId) {
        self.placed_by_hand(id);
        let Some(mapped) = self.window(id) else { return };
        let (ws, floating) = (mapped.workspace, mapped.floating);
        if self.workspace(ws).is_some_and(|w| w.is_pinned(id)) {
            self.unpin(id);
        } else if floating {
            if let Some(workspace) = self.workspace_mut(ws) {
                if let Some(set) = workspace.set_of_mut(id) {
                    set.remove(id);
                }
                workspace.strip.normalize();
                workspace.pinned_floating.push(id);
            }
        } else {
            self.pin_tile(id);
        }
        if let Some(w) = self.window_mut(id) {
            w.fullscreen = false;
            w.maximized = false;
        }
        self.arrange_workspace(ws);
        self.focus_window(id);
    }

    /// A window's size limits, as the app set them.
    /// The smallest an app says its window can be (0: no limit).
    pub fn window_min_size(&self, id: WindowId) -> (f64, f64) {
        self.size_hints(id).min
    }

    pub(super) fn size_hints(&self, id: WindowId) -> SizeHints {
        let Some(mapped) = self.window(id) else { return SizeHints::default() };
        with_states(mapped.toplevel().wl_surface(), |states| {
            let mut cached = states.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let current = cached.current();
            SizeHints {
                min: (f64::from(current.min_size.w), f64::from(current.min_size.h)),
                max: (f64::from(current.max_size.w), f64::from(current.max_size.h)),
            }
        })
    }

    /// Gives a tiled window a band of the stage, from where and how big it is now.
    pub(super) fn pin_tile(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let hints = self.size_hints(id);
        // From what the sets have now, so a second band goes beside the first.
        let area = self.tiling_rect(ws);
        let rect = self.placement(id).map(|p| p.rect).unwrap_or(area);
        let tile = pin::dock(id, rect, area, hints);
        if let Some(workspace) = self.workspace_mut(ws) {
            if let Some(set) = workspace.set_of_mut(id) {
                set.remove(id);
            }
            workspace.strip.normalize();
            workspace.pinned_tiles.push(tile);
        }
    }

    /// Puts a pinned window back into the staged set of its workspace: a floating one floating
    /// where it is, a tiled one as a tile next to the one nearest its band's side.
    pub(super) fn unpin(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        if let Some(pos) = workspace.pinned_floating.iter().position(|w| *w == id) {
            workspace.pinned_floating.remove(pos);
            workspace.set_mut().add_floating(id);
            workspace.strip.normalize();
            return;
        }
        let Some(pos) = workspace.pinned_tiles.iter().position(|p| p.id == id) else { return };
        let side = workspace.pinned_tiles.remove(pos).side;
        let area = self.tiling_rect(ws);
        let gap = self.config.layout.gaps_in;
        let Some(workspace) = self.workspace_mut(ws) else { return };
        let set = workspace.set_mut();
        let toward = |r: &Rect| match side {
            Direction::Left => -r.loc.x,
            Direction::Right => r.loc.x + r.size.w,
            Direction::Up => -r.loc.y,
            Direction::Down => r.loc.y + r.size.h,
        };
        let nearest = set.tiling.arrange(area, gap).into_iter().max_by(|(_, a), (_, b)| toward(a).total_cmp(&toward(b)));
        if let Some(window) = nearest.and_then(|(tile, _)| set.tile(tile)).and_then(Tile::active_window) {
            set.focus = Some(window);
        }
        set.add_tiled(id, area, false);
        set.focus = Some(id);
        workspace.strip.normalize();
    }

    /// Moves pinned windows along to what `output` shows now: floating ones to the workspace in
    /// front (the special one when it's up), tiled ones to the regular workspace.
    fn carry_pinned(&mut self, output: &Output) {
        let Some(front) = self.focused_workspace_on(output) else { return };
        let Some(regular) = self.output_state(output).map(|o| o.workspace) else { return };
        let from: Vec<(WorkspaceId, bool, bool)> = self
            .workspaces
            .iter()
            .filter(|w| self.workspace_output(w.id).as_ref() == Some(output))
            .map(|w| {
                let floating = w.id != front && !w.pinned_floating.is_empty();
                let tiles = w.id != regular && !w.is_special() && !w.pinned_tiles.is_empty();
                (w.id, floating, tiles)
            })
            .filter(|(_, floating, tiles)| *floating || *tiles)
            .collect();
        if from.is_empty() {
            return;
        }
        for (ws, floating, tiles) in from {
            let Some(w) = self.workspace_mut(ws) else { continue };
            let floating = if floating { std::mem::take(&mut w.pinned_floating) } else { Vec::new() };
            let tiles = if tiles { std::mem::take(&mut w.pinned_tiles) } else { Vec::new() };
            for (id, to) in floating.iter().map(|&id| (id, front)).chain(tiles.iter().map(|p| (p.id, regular))) {
                if let Some(w) = self.window_mut(id) {
                    w.workspace = to;
                }
            }
            if let Some(w) = self.workspace_mut(front) {
                w.pinned_floating.extend(floating);
            }
            if let Some(w) = self.workspace_mut(regular) {
                w.pinned_tiles.extend(tiles);
            }
            self.arrange_workspace(ws);
        }
        self.arrange_workspace(front);
        if regular != front {
            self.arrange_workspace(regular);
        }
    }

    pub fn output_in_direction(&self, from: &Output, target: &OutputTarget) -> Option<Output> {
        match target {
            OutputTarget::Name(name) => {
                self.outputs.iter().find(|o| &o.output.name() == name).map(|o| o.output.clone())
            }
            OutputTarget::Next => {
                let idx = self.outputs.iter().position(|o| &o.output == from)?;
                let next = (idx + 1) % self.outputs.len();
                (next != idx).then(|| self.outputs[next].output.clone())
            }
            OutputTarget::Dir(dir) => {
                let from_geo = output_geometry(from).to_f64();
                let center = from_geo.loc + from_geo.size.downscale(2.0).to_point();
                self.outputs
                    .iter()
                    .filter(|o| &o.output != from)
                    .filter_map(|o| {
                        let geo = output_geometry(&o.output).to_f64();
                        let c = geo.loc + geo.size.downscale(2.0).to_point();
                        let d = c - center;
                        let ok = match dir {
                            Direction::Left => d.x < 0.0 && d.x.abs() >= d.y.abs() * 0.5,
                            Direction::Right => d.x > 0.0 && d.x.abs() >= d.y.abs() * 0.5,
                            Direction::Up => d.y < 0.0 && d.y.abs() >= d.x.abs() * 0.5,
                            Direction::Down => d.y > 0.0 && d.y.abs() >= d.x.abs() * 0.5,
                        };
                        ok.then(|| (o.output.clone(), d.x * d.x + d.y * d.y))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(o, _)| o)
            }
        }
    }

    pub fn focus_output(&mut self, target: &OutputTarget) {
        let Some(from) = self.active_output() else { return };
        let Some(output) = self.output_in_direction(&from, target) else { return };
        self.focused_output = Some(output.clone());
        if let Some(ws) = self.focused_workspace_on(&output) {
            self.focus_workspace(ws);
        }
        // Warp the pointer to the middle of the newly focused output.
        let geo = output_geometry(&output).to_f64();
        self.pending_warp = Some(geo.loc + geo.size.downscale(2.0).to_point());
    }

    pub fn move_to_output(&mut self, target: &OutputTarget) {
        let Some(id) = self.focused_window() else { return };
        let Some(from) = self.active_output() else { return };
        let Some(output) = self.output_in_direction(&from, target) else { return };
        let Some(ws) = self.output_state(&output).map(|o| o.workspace) else { return };
        self.move_window_to_workspace(id, ws, false);
    }

    // ---------------------------------------------------------------- arrange

    /// The area a workspace's layout fills on `output`.
    pub fn workspace_area(&self, ws: WorkspaceId, output: &Output) -> Rectangle<f64, Logical> {
        let work = self
            .output_state(output)
            .map(|o| o.work_area)
            .unwrap_or_else(|| output_geometry(output))
            .to_f64();
        let (gaps, height) = match self.workspace(ws).map(|w| &w.kind) {
            Some(WorkspaceKind::Special(name)) => {
                let special = self.config.special(name);
                (special.gaps.unwrap_or(self.config.layout.gaps_out), special.height)
            }
            _ => (self.config.layout.gaps_out, 1.0),
        };
        let mut area = Rectangle::new(
            (work.loc.x + gaps, work.loc.y + gaps).into(),
            ((work.size.w - 2.0 * gaps).max(1.0), (work.size.h * height - 2.0 * gaps).max(1.0)).into(),
        );
        // A special workspace without its own strip covers the stage only, so the strip column
        // with irinmenu (and the workspace indicator in it) stays in sight beside it.
        if let Some(workspace) = self.workspace(ws)
            && workspace.is_special()
            && !workspace.has_strip
            && self.config.menu.enabled
            && let Some(os) = self.output_state(output)
            && os.workspace != ws
        {
            let regular = self.workspace_area(os.workspace, output);
            let rail = self.rail_width(regular, output);
            let right = area.loc.x + area.size.w;
            match self.rail_side(output) {
                crate::config::RailSide::Left => {
                    area.loc.x = area.loc.x.max(regular.loc.x + rail);
                    area.size.w = (right - area.loc.x).max(1.0);
                }
                crate::config::RailSide::Right => {
                    let column_start = regular.loc.x + regular.size.w - rail;
                    area.size.w = (right.min(column_start) - area.loc.x).max(1.0);
                }
            }
        }
        area
    }

    /// Height kept free above the strip column for the compact island: its clock and workspace,
    /// growing for the bell and the notifications staying on screen (the slots keep
    /// `strip_margin` from it). A full rail goes by the island's extent instead.
    pub fn strip_top_reserved(&self, output: &Output) -> f64 {
        if !self.config.menu.enabled {
            return 0.0;
        }
        match self.rail_mode(output) {
            crate::config::RailMode::Compact => self.compact_island_height(output),
            _ => self.config.menu.height,
        }
    }

    /// Strip column, slots and stage of a workspace on `output`. A full rail keeps clear of the
    /// island (its menubar, the room for one pop-up or copy, the fold-out and its pinned boards,
    /// which are drawn in it); a compact one of the compact island.
    pub fn strip_geometry(&self, ws: WorkspaceId, output: &Output) -> StripLayout {
        let area = self.workspace_area(ws, output);
        if !self.workspace(ws).is_some_and(|w| w.has_strip) {
            return StripLayout { stage: area, column: Rectangle::default(), slots: Vec::new() };
        }
        // A hidden rail leaves the whole area to the canvas (it peeks out as an overlay).
        let Some(params) = self.rail_params(output) else {
            return StripLayout { stage: area, column: Rectangle::default(), slots: Vec::new() };
        };
        let entries = self.rail_entries(ws);
        let (boards, current) = (entries.len(), self.rail_current(ws, &entries));
        let pinned = entries.iter().filter(|e| e.pinned).count();
        let tail = self.rail_tail_empty(ws, &entries);
        if self.config.menu.enabled && self.rail_mode(output) == crate::config::RailMode::Full {
            let extent = self.island_extent(ws, output, &self.island_motion(output));
            return self.island_rail(area, boards, current, &params, pinned, tail, &extent);
        }
        strip_layout(area, boards, current, &params, self.strip_top_reserved(output), pinned, tail)
    }

    /// Where a workspace's sets go on its output.
    pub fn stage_rect(&self, ws: WorkspaceId) -> Rect {
        match self.workspace_output(ws).or_else(|| self.active_output()) {
            Some(output) => self.strip_geometry(ws, &output).stage,
            None => Rectangle::from_size((1280.0, 720.0).into()),
        }
    }

    /// The part of the stage a set's tiling fills: all of it but the pinned tiles' bands.
    pub fn tiling_rect(&self, ws: WorkspaceId) -> Rect {
        let stage = self.stage_rect(ws);
        match self.workspace(ws) {
            Some(w) if !w.pinned_tiles.is_empty() => pin::carve(stage, &w.pinned_tiles, self.config.layout.gaps_in).0,
            _ => stage,
        }
    }

    pub fn arrange_workspace(&mut self, ws: WorkspaceId) {
        self.arrange_workspace_as(ws, SlotMotion::Animate);
    }

    /// Lays a workspace out; with `SlotMotion::Follow` its slots go straight where they are now
    /// (the rail following the island frame by frame) instead of gliding there.
    pub(crate) fn arrange_workspace_as(&mut self, ws: WorkspaceId, motion: SlotMotion) {
        let Some(output) = self.workspace_output(ws) else {
            if let Some(w) = self.workspace_mut(ws) {
                w.placements.clear();
                w.slots.clear();
                w.titlebars.clear();
            }
            return;
        };
        let geometry = self.strip_geometry(ws, &output);
        let stage = geometry.stage;
        // A hidden rail has no slots on screen, but its boards' previews still have a place in
        // the full rail that peeks out.
        let hidden = geometry.slots.is_empty() && self.workspace(ws).is_some_and(|w| w.has_strip);
        let view_slots = if hidden { self.full_strip_layout(ws, &output).slots } else { geometry.slots.clone() };
        let output_geo = output_geometry(&output).to_f64();
        let work = self.output_state(&output).map(|o| o.work_area).unwrap_or_default();
        let gap = self.config.layout.gaps_in;
        let bar = self.config.layout.groups.titlebar_height;
        // Tiles as big as their apps need, where there's room (`[layout] respect_min_size`).
        if self.config.layout.respect_min_size {
            self.fit_minimums(ws, stage, gap);
        }
        let Some(workspace) = self.workspace(ws) else { return };
        // Pinned tiles take their bands off the stage; the sets tile the rest.
        let (tiling_area, pinned_tiles) = pin::carve(stage, &workspace.pinned_tiles, gap);
        let maximized_rect = pin::clear_of(work.to_f64(), stage, &workspace.pinned_tiles, gap);

        let mut tiled = Vec::new();
        let mut floating = Vec::new();
        let mut titlebars = Vec::new();
        // A board showing a single tile (nothing pinned in a band beside it) shows it to the
        // screen's edges, but on the rail's side: not a special workspace that covers only part
        // of the screen (the console).
        let full_height = match &workspace.kind {
            WorkspaceKind::Regular(_) => true,
            WorkspaceKind::Special(name) => self.config.special(name).height >= 1.0,
        };
        let smart = self.config.layout.smart_gaps && workspace.pinned_tiles.is_empty() && full_height;
        // The rail's side keeps its margin (while there's a rail on screen).
        let keep_rail = self.rail_params(&output).map(|_| self.rail_side(&output));
        let mut solo = None;
        // The rail: pinned boards first (some of them maybe living in other workspaces), then
        // this workspace's others.
        let entries = self.rail_entries(ws);
        let ghosts = self.ghost_views(ws, tiling_area, stage);
        let mut slots = Vec::new();
        for (position, entry) in entries.iter().enumerate() {
            let Some(slot) = geometry.slots.get(position) else { continue };
            let ghost = (entry.owner != ws).then_some(entry.owner);
            let Some(set) = self.workspace(entry.owner).and_then(|w| w.strip.sets.get(entry.index)) else { continue };
            slots.push(SlotView {
                set: entry.set,
                index: position,
                slot: slot.rect,
                tilt: slot.tilt,
                current: ghost.is_none() && entry.index == workspace.strip.current,
                empty: set.is_empty(),
                pinned: entry.pinned,
                ghost,
                bar: slot.bar,
            });
        }
        for (index, set) in workspace.strip.sets.iter().enumerate() {
            let current = index == workspace.strip.current;
            // Where a window of this set shows up: live on the stage for the current set, and
            // mirrored into the set's slot.
            let position = entries.iter().position(|e| e.owner == ws && e.index == index);
            let slot = position.and_then(|p| view_slots.get(p)).copied();
            let visual = |rect: Rect, full: bool| {
                let strip = slot.map(|s| {
                    let plane = thumbnail_box(s.rect, s.tilt, stage.size);
                    let sub = if full { Rectangle::from_size((1.0, 1.0).into()) } else { normalized(rect, stage) };
                    StripView { set: set.id, slot: s.rect, tilt: s.tilt, plane, sub }
                });
                match (current, strip) {
                    (true, strip) => Visual::Live { strip },
                    (false, Some(view)) => Visual::Strip(view),
                    (false, None) => Visual::Hidden,
                }
            };
            let cover = set.fullscreen.or(set.maximized);
            let covered_rect = |id: WindowId| {
                if set.fullscreen == Some(id) { output_geo } else { maximized_rect }
            };
            let tiles = set.tiling.arrange(tiling_area, gap);
            // A board's lone tile is as big as it would be shown, shown or not: switching boards
            // doesn't resize it (only the one shown loses its border and rounding).
            let alone = smart && cover.is_none() && tiles.len() == 1;
            for (tile_id, rect) in tiles {
                let Some(tile) = set.tile(tile_id) else { continue };
                // Alone: to the screen's edges (its preview in the rail keeps the board's shape).
                let view_rect = rect;
                let rect = if alone { solo_rect(rect, work.to_f64(), keep_rail) } else { rect };
                if alone && current {
                    solo = tile.active_window();
                }
                let mut window_rect = rect;
                let mut view_window = view_rect;
                if tile.has_tabs() {
                    let h = bar.min(rect.size.h / 2.0).round();
                    titlebars.push(TitlebarView {
                        set: set.id,
                        tile: tile_id,
                        rect: Rectangle::new(rect.loc, (rect.size.w, h).into()),
                        tabs: tile.windows.clone(),
                        active: tile.active,
                    });
                    window_rect =
                        Rectangle::new((rect.loc.x, rect.loc.y + h).into(), (rect.size.w, rect.size.h - h).into());
                    view_window = Rectangle::new(
                        (view_rect.loc.x, view_rect.loc.y + h).into(),
                        (view_rect.size.w, view_rect.size.h - h).into(),
                    );
                }
                for (i, &id) in tile.windows.iter().enumerate() {
                    let placement = if cover == Some(id) {
                        Placement { id, rect: covered_rect(id), visual: visual(window_rect, true) }
                    } else if i == tile.active {
                        Placement { id, rect: window_rect, visual: visual(view_window, false) }
                    } else {
                        Placement { id, rect: window_rect, visual: Visual::Hidden }
                    };
                    tiled.push(placement);
                }
            }
            for &id in &set.floating {
                let rect = self.window(id).and_then(|w| w.float_rect).map(|r| r.to_f64()).unwrap_or(stage);
                let placement = if cover == Some(id) {
                    Placement { id, rect: covered_rect(id), visual: visual(rect, true) }
                } else {
                    Placement { id, rect, visual: visual(rect, false) }
                };
                floating.push(placement);
            }
        }
        // Pinned tiles go with the tiles (shown in every set, not in the strip); floating windows
        // come last, bottom to top, and pinned floating ones over them.
        let pinned_tiles =
            pinned_tiles.into_iter().map(|(id, rect)| Placement { id, rect, visual: Visual::Live { strip: None } });
        let pinned_floating = workspace.pinned_floating.iter().map(|&id| {
            let rect = self.window(id).and_then(|w| w.float_rect).map(|r| r.to_f64()).unwrap_or(stage);
            Placement { id, rect, visual: Visual::Live { strip: None } }
        });
        let mut placements = tiled;
        placements.extend(pinned_tiles);
        placements.extend(floating);
        placements.extend(pinned_floating);

        let old: Vec<Placement> = std::mem::take(&mut self.workspace_mut(ws).unwrap().placements);
        let old_slots: Vec<SlotView> = std::mem::take(&mut self.workspace_mut(ws).unwrap().slots);
        for p in &placements {
            let Some(mapped) = self.window(p.id) else { continue };
            let set = self.workspace(ws).and_then(|w| w.set_of(p.id));
            let fullscreen = set.is_some_and(|s| s.fullscreen == Some(p.id));
            let maximized = set.is_some_and(|s| s.maximized == Some(p.id));
            let tiled = !mapped.floating && !fullscreen;
            let toplevel = mapped.toplevel().clone();
            let size = p.configure_size();
            toplevel.with_pending_state(|state| {
                state.size = Some(size);
                state.bounds = Some(work.size);
                for s in TILED {
                    if tiled { state.states.set(s) } else { state.states.unset(s) };
                }
                if fullscreen {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.states.unset(xdg_toplevel::State::Fullscreen);
                }
                if maximized {
                    state.states.set(xdg_toplevel::State::Maximized);
                } else {
                    state.states.unset(xdg_toplevel::State::Maximized);
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
            // Dragged by hand (a window moved or resized, a gap between tiles): no easing, the
            // windows are where the pointer puts them.
            if self.dragging.is_some_and(|d| d.ws == ws) {
                self.animations.settle(p.id);
            } else if let Some(previous) = old.iter().find(|o| o.id == p.id) {
                self.animations.placement_changed(p.id, previous, p);
            }
        }
        if motion == SlotMotion::Animate {
            for slot in &slots {
                if let Some(previous) = old_slots.iter().find(|o| o.set == slot.set) {
                    self.animations.slot_changed(slot.set, previous, slot);
                }
            }
        }
        if let Some(w) = self.workspace_mut(ws) {
            w.placements = placements;
            w.slots = slots;
            w.ghosts = ghosts;
            w.titlebars = titlebars;
            w.stage = stage;
            w.tiling_area = tiling_area;
            w.solo = solo;
        }
        self.queue_redraw(&output);
    }

    pub fn arrange_output(&mut self, output: &Output) {
        self.arrange_output_as(output, SlotMotion::Animate);
    }

    /// `opacity down|up|set|reset` on the focused window while it floats: it shows its new
    /// opacity for a moment (focused, it's opaque).
    pub fn opacity_cmd(&mut self, cmd: crate::config::action::OpacityCmd) {
        use crate::config::action::OpacityCmd;
        let Some(id) = self.focused_window() else { return };
        let Some(w) = self.window_mut(id).filter(|w| w.floating) else { return };
        let min = crate::config::MIN_OPACITY as f32;
        w.opacity = match cmd {
            OpacityCmd::Down => opacity_step(w.opacity, -0.1),
            OpacityCmd::Up => opacity_step(w.opacity, 0.1),
            OpacityCmd::Set(o) => o.clamp(min, 1.0),
            OpacityCmd::Reset => 1.0,
        };
        self.opacity_preview = Some((id, std::time::Instant::now()));
        self.queue_redraw_all();
        // Back to opaque (it's focused) once the preview is over.
        let _ = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(OPACITY_PREVIEW),
            |_, _, state| {
                state.irin.queue_redraw_all();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
    }

    /// How opaque a window is drawn: a floating one at its opacity while it isn't focused (or
    /// for a moment after its opacity changed); everything else whole.
    pub fn see_through(&self, id: WindowId) -> f32 {
        let Some(w) = self.window(id) else { return 1.0 };
        if !w.floating || w.fullscreen || w.opacity >= 1.0 {
            return 1.0;
        }
        let previewing = self.opacity_preview.is_some_and(|(p, at)| p == id && at.elapsed() < OPACITY_PREVIEW);
        if self.focused_window() == Some(id) && !previewing { 1.0 } else { w.opacity }
    }

    /// Moves the lines between `ws`'s tiles so each gets its windows' minimum size (an app
    /// that won't get smaller), where there's room.
    fn fit_minimums(&mut self, ws: WorkspaceId, stage: Rect, gap: f64) {
        let Some(workspace) = self.workspace(ws) else { return };
        let area = pin::carve(stage, &workspace.pinned_tiles, gap).0;
        let mins: HashMap<TileId, (f64, f64)> = workspace
            .strip
            .sets
            .iter()
            .flat_map(|set| set.tiles.iter())
            .map(|tile| {
                let min = tile.windows.iter().map(|id| self.size_hints(*id).min).fold((0.0f64, 0.0f64), |a, b| (a.0.max(b.0), a.1.max(b.1)));
                (tile.id, min)
            })
            .collect();
        if mins.values().all(|(w, h)| *w <= 0.0 && *h <= 0.0) {
            return;
        }
        if let Some(workspace) = self.workspace_mut(ws) {
            for set in &mut workspace.strip.sets {
                set.tiling.fit_minimums(area, gap, &|tile| mins.get(&tile).copied().unwrap_or((0.0, 0.0)));
            }
        }
    }

    /// A window just tiled: its tile takes the rules' optimal size (its width beside the other
    /// tile, or its height), else the tile it split keeps its own.
    pub fn fit_optimal(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let area = self.tiling_rect(ws);
        let gap = self.config.layout.gaps_in;
        let optimal = |lb: &Irin, window: WindowId| {
            let w = lb.window(window)?;
            let size = lb.rule_float_size(&w.app_id, &w.title, area.size.to_i32_round())?;
            Some((f64::from(size.w), f64::from(size.h)))
        };
        let Some(set) = self.workspace(ws).and_then(|w| w.set_of(id)) else { return };
        let Some(tile) = set.tile_of(id) else { return };
        let sibling = set.tiling.sibling(tile);
        let other = sibling.and_then(|t| set.tile(t)).and_then(Tile::active_window);
        let fit = match optimal(self, id) {
            Some(size) => Some((tile, size)),
            None => sibling.zip(other.and_then(|w| optimal(self, w))),
        };
        if let Some((tile, size)) = fit
            && let Some(set) = self.workspace_mut(ws).and_then(|w| w.set_of_mut(id))
        {
            set.tiling.fit_tile(tile, size, area, gap);
        }
    }

    /// A floating window dragged to `rect`: its placement moves there at once, without the
    /// whole workspace arranged again (that happens once it's let go).
    pub fn set_float_placement(&mut self, id: WindowId, rect: Rect) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let Some(workspace) = self.workspace_mut(ws) else { return };
        if let Some(p) = workspace.placements.iter_mut().find(|p| p.id == id) {
            p.rect = rect;
        }
        self.animations.settle(id);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub(crate) fn arrange_output_as(&mut self, output: &Output, motion: SlotMotion) {
        let ids: Vec<WorkspaceId> = self
            .workspaces
            .iter()
            .filter(|w| w.output.as_ref() == Some(output))
            .map(|w| w.id)
            .chain(self.output_state(output).and_then(|o| o.special))
            .collect();
        for ws in ids {
            self.arrange_workspace_as(ws, motion);
        }
    }

    pub fn arrange_all(&mut self) {
        let ids: Vec<WorkspaceId> = self.workspaces.iter().map(|w| w.id).collect();
        for ws in ids {
            self.arrange_workspace(ws);
        }
    }

    // ---------------------------------------------------------------- focus

    /// Focuses a window, bringing up its workspace, set and tab.
    pub fn focus_window(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if !self.is_visible(ws) {
            match self.workspace(ws).map(|w| w.kind.clone()) {
                Some(WorkspaceKind::Special(name)) => self.toggle_special(&name),
                Some(WorkspaceKind::Regular(_)) => self.switch_to_workspace(ws),
                None => return,
            }
        }
        let mut rearrange = false;
        if let Some(workspace) = self.workspace_mut(ws) {
            if let Some(pos) = workspace.pinned_floating.iter().position(|w| *w == id) {
                rearrange = pos + 1 != workspace.pinned_floating.len();
                workspace.pinned_floating.remove(pos);
                workspace.pinned_floating.push(id);
            } else if workspace.pinned_tiles.iter().all(|p| p.id != id) {
                // In a set: stage that set, show its tab and raise it.
                if let Some(idx) = workspace.strip.set_of_window(id)
                    && idx != workspace.strip.current
                {
                    workspace.strip.select(idx);
                    rearrange = true;
                }
                let set = workspace.set_mut();
                let shown = set.tile_of(id).and_then(|t| set.tile(t)).is_none_or(|t| t.active_window() == Some(id));
                let on_top = set.floating.last() == Some(&id) || !set.floating.contains(&id);
                rearrange |= !shown || !on_top;
                set.activate(id);
            }
        }
        if rearrange {
            self.arrange_workspace(ws);
        }
        if let Some(output) = self.showing_output(ws) {
            self.focused_output = Some(output.clone());
            self.queue_redraw(&output);
        }
        self.focus = FocusTarget::Window(id);
        self.refresh_focus();
    }

    pub fn focus_layer(&mut self, layer: WlrLayerSurface) {
        self.focus = FocusTarget::Layer(layer);
        self.refresh_focus();
    }

    /// The surface that should have keyboard focus right now.
    fn desired_focus(&self) -> Option<WlSurface> {
        let output = self.active_output();
        if self.is_locked() {
            let os = output.as_ref().and_then(|o| self.output_state(o));
            return os
                .and_then(|o| o.lock_surface.clone())
                .or_else(|| self.outputs.iter().find_map(|o| o.lock_surface.clone()))
                .map(|l| l.wl_surface().clone());
        }
        // Layer surfaces with exclusive keyboard interactivity on top/overlay win.
        for os in &self.outputs {
            let map = layer_map_for_output(&os.output);
            for layer in [Layer::Overlay, Layer::Top] {
                if let Some(surface) = map.layers_on(layer).rev().find(|l| {
                    l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                }) {
                    return Some(surface.wl_surface().clone());
                }
            }
        }
        // Alt+Tab's and Super+Tab's overlay has the keyboard: no app sees the keys (or the
        // modifiers coming and going) until it closes.
        if self.overlay_open() {
            return None;
        }
        match &self.focus {
            FocusTarget::Layer(layer) if layer.alive() => {
                let interactive = with_states(layer.wl_surface(), |states| {
                    let mut cached = states
                        .cached_state
                        .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceCachedState>();
                    cached.current().keyboard_interactivity != KeyboardInteractivity::None
                });
                if interactive {
                    return Some(layer.wl_surface().clone());
                }
            }
            FocusTarget::Window(id) => {
                if self.is_on_stage(*id)
                    && let Some(mapped) = self.window(*id)
                {
                    return mapped.window.wl_surface().map(|s| s.into_owned());
                }
            }
            _ => (),
        }
        None
    }

    /// Applies the logical focus to the seat and the windows' activated state. Cheap when
    /// nothing changed; runs every loop iteration.
    pub fn refresh_focus(&mut self) {
        // Fall back from dead or hidden windows to whatever their workspace remembers.
        if let FocusTarget::Window(id) = self.focus
            && !self.is_on_stage(id)
        {
            self.focus = FocusTarget::None;
        }
        if let FocusTarget::Layer(layer) = &self.focus
            && !layer.alive()
        {
            self.focus = FocusTarget::None;
        }
        if self.focus == FocusTarget::None
            && let Some(output) = self.active_output()
            && let Some(ws) = self.focused_workspace_on(&output)
            && let Some(id) = self.workspace(ws).and_then(remembered_focus)
            && self.is_on_stage(id)
        {
            self.focus = FocusTarget::Window(id);
        }
        // Its board remembers it, however it got the focus: to give it back when the board comes
        // up again, and to the one before when it goes.
        if let FocusTarget::Window(id) = self.focus
            && let Some(ws) = self.window(id).map(|w| w.workspace)
            && let Some(set) = self.workspace_mut(ws).and_then(|w| w.set_of_mut(id))
        {
            set.note_focus(id);
            set.focus = Some(id);
        }

        let desired = self.desired_focus();
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        let current = keyboard.current_focus();
        if current != desired && !keyboard.is_grabbed() {
            let serial = SERIAL_COUNTER.next_serial();
            let seat = self.seat.clone();
            self.pending_focus = Some((seat, desired.clone(), serial));
        }

        let focused_window = match &self.focus {
            FocusTarget::Window(id) if !self.is_locked() => Some(*id),
            _ => None,
        };
        for mapped in &self.windows {
            let active = Some(mapped.id) == focused_window;
            if mapped.window.set_activated(active) {
                let toplevel = mapped.toplevel();
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
        }
    }
}

impl Irin {
    /// `general.mouse_follows_focus`: when another window gets the focus by keys, by opening or
    /// by closing, the pointer moves to its middle (unless it's on it already).
    pub(crate) fn follow_focus_with_pointer(&mut self) {
        let focused = self.focused_window();
        let by_pointer = std::mem::take(&mut self.focus_by_pointer);
        if focused == self.followed_focus {
            return;
        }
        self.followed_focus = focused;
        if !by_pointer {
            // Moved with the keys (a board or workspace brought up, a tile walked to): the window
            // under the pointer counts as entered, so focus follows the mouse only once it goes
            // into another.
            self.hover_window = self.hover_target(self.pointer_location());
        }
        if !self.config.general.mouse_follows_focus || by_pointer || self.is_locked() {
            return;
        }
        if self.seat.get_pointer().is_some_and(|p| p.is_grabbed()) {
            return;
        }
        let Some(rect) = focused.and_then(|id| self.placement(id)).map(|p| p.rect) else { return };
        if !rect.contains(self.pointer_location()) {
            self.pending_warp = Some(rect.loc + rect.size.downscale(2.0).to_point());
            self.hover_window = focused;
        }
    }
}

impl State {
    /// Applies a keyboard focus change computed by `refresh_focus` (needs `&mut State`).
    pub fn apply_pending_focus(&mut self) {
        if let Some((seat, surface, serial)) = self.irin.pending_focus.take() {
            apply_focus(self, &seat, surface, serial);
        }
    }
}

fn apply_focus(state: &mut State, seat: &Seat<State>, surface: Option<WlSurface>, serial: smithay::utils::Serial) {
    if let Some(keyboard) = seat.get_keyboard() {
        keyboard.set_focus(state, surface, serial);
    }
}

const TILED: [xdg_toplevel::State; 4] = [
    xdg_toplevel::State::TiledLeft,
    xdg_toplevel::State::TiledRight,
    xdg_toplevel::State::TiledTop,
    xdg_toplevel::State::TiledBottom,
];

/// The window a workspace would focus: its current set's last focus, else the first tile's
/// active tab, else the topmost floating window, else a pinned tile.
pub fn remembered_focus(ws: &Workspace) -> Option<WindowId> {
    let set = ws.set();
    set.focus
        .filter(|id| set.contains(*id))
        .or_else(|| set.focused_tile().and_then(|t| set.tile(t)).and_then(Tile::active_window))
        .or_else(|| set.floating.last().copied())
        .or_else(|| ws.pinned_tiles.first().map(|p| p.id))
}

/// `rect` relative to `area`, both axes scaled to 0..1.
fn normalized(rect: Rect, area: Rect) -> Rect {
    let (w, h) = (area.size.w.max(1.0), area.size.h.max(1.0));
    Rectangle::new(
        ((rect.loc.x - area.loc.x) / w, (rect.loc.y - area.loc.y) / h).into(),
        (rect.size.w / w, rect.size.h / h).into(),
    )
}

/// A tile alone on the canvas, to the edges of the screen's work area: but for its edge beside
/// the rail (`keep_rail`: the rail's side, while it's on screen), which keeps its margin from
/// the rail and the menu island.
pub fn solo_rect(tile: Rect, work: Rect, keep_rail: Option<crate::config::RailSide>) -> Rect {
    use crate::config::RailSide;
    let work_right = work.loc.x + work.size.w;
    let left = if keep_rail == Some(RailSide::Left) { tile.loc.x } else { work.loc.x };
    let right = if keep_rail == Some(RailSide::Right) { tile.loc.x + tile.size.w } else { work_right };
    Rectangle::new((left, work.loc.y).into(), ((right - left).max(1.0), work.size.h).into())
}

/// How an arrange moves the rail's slots: gliding to where they go, or straight there (the
/// rail following the island as it grows and shrinks, a frame at a time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotMotion {
    Animate,
    Follow,
}

/// What the window rules (and the picture-in-picture checks) decide for a window.
#[derive(Debug, Default)]
struct RuleVerdict {
    pip: bool,
    workspace: Option<RuleWorkspace>,
    floating: Option<bool>,
    fullscreen: bool,
    pinned: bool,
    silent: bool,
    size: Option<[RuleLength; 2]>,
    new_set: bool,
    opacity: Option<f64>,
}

/// Where a window floats the first time: at the rules' optimal size, else 80% of its tile (or
/// 900×600), in the middle of the work area.
pub fn first_float_rect(tile: Option<Rect>, optimal: Option<Size<i32, Logical>>, area: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let size = optimal
        .or_else(|| tile.map(|r| Size::from(((r.size.w * 0.8) as i32, (r.size.h * 0.8) as i32))))
        .unwrap_or_else(|| Size::from((900, 600)));
    let size = Size::from((size.w.min(area.size.w.max(1)), size.h.min(area.size.h.max(1))));
    let loc = area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2));
    Rectangle::new(loc, size)
}

/// How long a focused window shows its opacity after it changed.
const OPACITY_PREVIEW: std::time::Duration = std::time::Duration::from_millis(1500);

/// An opacity `delta` (±0.1) away, on the tenths, kept within the least opacity and whole.
pub fn opacity_step(opacity: f32, delta: f32) -> f32 {
    (((opacity + delta) * 10.0).round() / 10.0).clamp(crate::config::MIN_OPACITY as f32, 1.0)
}

/// For how long after a window opens a title or app id it gets still brings the rules.
const RULES_LATE: std::time::Duration = std::time::Duration::from_secs(10);

/// Chromium-based browsers by app id, and the product name they end their windows' titles with.
const CHROMIUM_BRANDS: [(&str, &str); 8] = [
    ("chromium", "Chromium"),
    ("google-chrome", "Google Chrome"),
    ("brave-browser", "Brave"),
    ("microsoft-edge", "Edge"),
    ("vivaldi", "Vivaldi"),
    ("thorium", "Thorium"),
    ("opera", "Opera"),
    ("cromite", "Cromite"),
];

/// Picture-in-picture windows: browsers' video windows (Chromium's "Picture in picture", as
/// YouTube's, and Firefox's "Picture-in-Picture") and Chromium's pop-out windows (Document
/// Picture-in-Picture: Google Meet's and Jitsi Meet's call windows).
///
/// Chromium ends the title of each normal window and popup with its name (" - Chromium"); its
/// pop-out windows go without, as do its web apps (which have app ids of their own) and
/// DevTools (whose titles say so).
fn is_picture_in_picture(app_id: &str, title: &str) -> bool {
    if title.eq_ignore_ascii_case("picture in picture") || title.eq_ignore_ascii_case("picture-in-picture") {
        return true;
    }
    let app_id = app_id.to_ascii_lowercase();
    let Some((_, brand)) = CHROMIUM_BRANDS.iter().find(|(prefix, _)| app_id.starts_with(prefix)) else { return false };
    let title = title.trim();
    !title.is_empty() && !title.starts_with("DevTools") && !title.ends_with(brand)
}

/// A picture-in-picture window floated after it opened (its own size lost to a tile): a 16:9
/// one about a quarter of the screen wide.
fn pip_size(area: Size<i32, Logical>) -> Size<i32, Logical> {
    let w = ((f64::from(area.w) * 0.28).clamp(320.0, 560.0).min(f64::from(area.w.max(1)))) as i32;
    Size::from((w, w * 9 / 16))
}

pub fn toplevel_ids(window: &Window) -> (String, String) {
    let Some(toplevel) = window.toplevel() else {
        return Default::default();
    };
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap();
        (data.app_id.clone().unwrap_or_default(), data.title.clone().unwrap_or_default())
    })
}

/// How long a special workspace's autostart command claims the windows it opens.
const AUTOSTART_CLAIM: std::time::Duration = std::time::Duration::from_secs(120);

/// The process behind a window's client.
fn client_pid(window: &Window, display: &smithay::reexports::wayland_server::DisplayHandle) -> Option<u32> {
    let client = window.wl_surface()?.client()?;
    u32::try_from(client.get_credentials(display).ok()?.pid).ok()
}

/// Finds the topmost surface of `window` under `pos`, with the window's geometry origin at
/// `origin` (global logical). Returns the surface and its origin. Outside `bounds` only its
/// popups count (a tiled window is cut off at its tile).
pub fn window_surface_under(
    window: &Window,
    origin: Point<f64, Logical>,
    pos: Point<f64, Logical>,
    bounds: Option<Rectangle<f64, Logical>>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let tree_origin = origin - window.geometry().loc.to_f64();
    let kinds = if bounds.is_none_or(|b| b.contains(pos)) { WindowSurfaceType::ALL } else { WindowSurfaceType::POPUP };
    window.surface_under(pos - tree_origin, kinds).map(|(surface, loc)| (surface, tree_origin + loc.to_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_floats_at_its_optimal_size() {
        let area = Rectangle::new((0, 40).into(), (1600, 960).into());
        let tile = Some(Rectangle::new((0.0, 0.0).into(), (1000.0, 500.0).into()));
        let optimal = first_float_rect(tile, Some(Size::from((1200, 800))), area);
        assert_eq!((optimal.size.w, optimal.size.h, optimal.loc.x, optimal.loc.y), (1200, 800, 200, 120), "the rule's size, in the middle");
        assert_eq!(first_float_rect(tile, None, area).size, Size::from((800, 400)), "else 80% of its tile");
        assert_eq!(first_float_rect(None, Some(Size::from((3000, 3000))), area).size, area.size, "never past the work area");
    }

    #[test]
    fn a_window_alone_reaches_the_screens_edges_but_the_rails() {
        use crate::config::RailSide;
        let work = Rectangle::new((0.0, 30.0).into(), (1728.0, 1050.0).into());
        let tile = Rectangle::new((330.0, 38.0).into(), (1390.0, 1034.0).into());
        // Its left edge stays where the rail left it; the top, right and bottom go to the edges.
        assert_eq!(solo_rect(tile, work, Some(RailSide::Left)), Rectangle::new((330.0, 30.0).into(), (1398.0, 1050.0).into()));
        // No rail on screen (hidden): the left edge too.
        assert_eq!(solo_rect(tile, work, None), work);
        // The rail on the right: its right edge stays, the left goes to the screen's edge.
        let tile = Rectangle::new((8.0, 38.0).into(), (1390.0, 1034.0).into());
        assert_eq!(solo_rect(tile, work, Some(RailSide::Right)), Rectangle::new((0.0, 30.0).into(), (1398.0, 1050.0).into()));
    }

    #[test]
    fn workspaces_swap_numbers() {
        assert_eq!(swapped_number(3, true), Some(4));
        assert_eq!(swapped_number(3, false), Some(2));
        assert_eq!(swapped_number(1, false), None, "nothing before the first");
    }

    #[test]
    fn picture_in_picture_titles() {
        // Video windows, in either browser (YouTube's too).
        assert!(is_picture_in_picture("chromium", "Picture in picture"));
        assert!(is_picture_in_picture("firefox", "Picture-in-Picture"));
        assert!(!is_picture_in_picture("chromium", "Picture in picture - Chromium"));
        assert!(!is_picture_in_picture("", ""));
        // Chromium's pop-out windows (Google Meet's, Jitsi's): no product name at the end.
        assert!(is_picture_in_picture("chromium", "Meet – rba-nftb-gxx"));
        assert!(is_picture_in_picture("google-chrome", "Jitsi Meet"));
        assert!(!is_picture_in_picture("chromium", "Meet – rba-nftb-gxx - Chromium"), "the call's tab");
        assert!(!is_picture_in_picture("google-chrome", "Inbox - Gmail - Google Chrome"));
        assert!(!is_picture_in_picture("microsoft-edge", "New tab - Microsoft\u{200b} Edge"));
        assert!(!is_picture_in_picture("chromium", "DevTools - example.com/"));
        assert!(!is_picture_in_picture("chromium", ""), "not named yet");
        assert!(!is_picture_in_picture("chromium", "Chromium"), "the profile picker");
        // Other apps' windows without a product name are theirs to name.
        assert!(!is_picture_in_picture("firefox", "Meet – rba-nftb-gxx"));
        assert!(!is_picture_in_picture("chrome-meet.google.com__-Default", "Google Meet"), "a web app");
    }

    #[test]
    fn late_picture_in_picture_gets_a_small_16_9_size() {
        assert_eq!(pip_size(Size::from((1728, 1040))), Size::from((483, 271)));
        assert_eq!(pip_size(Size::from((2752, 1100))), Size::from((560, 315)));
        assert_eq!(pip_size(Size::from((800, 600))), Size::from((320, 180)));
    }
}
