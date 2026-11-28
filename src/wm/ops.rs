//! Window-management operations on the model.

use smithay::desktop::{Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::Seat;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use tracing::debug;

use super::{
    FrameClock, MapTarget, Mapped, OutputState, RedrawState, WindowId, Workspace, WorkspaceId,
    WorkspaceKind, output_geometry,
};
use crate::config::RuleWorkspace;
use crate::config::action::{Direction, OutputTarget, StageCmd, WorkspaceTarget};
use crate::layout::{MoveDir, Placement, Visual, new_layout};
use crate::state::{Lebedia, State};

#[derive(Debug, Clone, PartialEq)]
pub enum FocusTarget {
    None,
    Window(WindowId),
    /// A layer surface that asked for keyboard focus on demand and was clicked.
    Layer(WlrLayerSurface),
}

impl Lebedia {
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

    /// Whether a window is currently drawn only as a stage thumbnail.
    pub fn is_thumbnail_only(&self, id: WindowId) -> bool {
        let Some(mapped) = self.window(id) else { return false };
        let Some(ws) = self.workspace(mapped.workspace) else { return false };
        if ws.fullscreen.is_some() || ws.maximized.is_some() {
            return false;
        }
        matches!(ws.placement(id).map(|p| p.visual), Some(Visual::Thumbnail { .. }))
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
        });
        if self.focused_output.is_none() {
            self.focused_output = Some(output.clone());
        }
        self.update_work_area(&output);
        self.arrange_output(&output);
        self.queue_redraw(&output);
    }

    pub fn remove_output(&mut self, output: &Output) {
        let Some(idx) = self.outputs.iter().position(|o| &o.output == output) else {
            return;
        };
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
    }

    // ---------------------------------------------------------------- workspaces

    fn create_workspace(&mut self, kind: WorkspaceKind, output: Option<Output>) -> WorkspaceId {
        let id = WorkspaceId(self.next_id());
        debug!("creating workspace {kind:?}");
        let layout = new_layout(&self.config.layout.default, &self.config.layout.stage);
        self.workspaces.push(Workspace {
            id,
            kind,
            output,
            layout,
            floating: Vec::new(),
            fullscreen: None,
            maximized: None,
            focus: None,
            placements: Vec::new(),
        });
        self.workspaces.sort_by(|a, b| match (&a.kind, &b.kind) {
            (WorkspaceKind::Regular(x), WorkspaceKind::Regular(y)) => x.cmp(y),
            (WorkspaceKind::Regular(_), WorkspaceKind::Special(_)) => std::cmp::Ordering::Less,
            (WorkspaceKind::Special(_), WorkspaceKind::Regular(_)) => std::cmp::Ordering::Greater,
            (WorkspaceKind::Special(x), WorkspaceKind::Special(y)) => x.cmp(y),
        });
        id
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
    fn focus_workspace(&mut self, ws: WorkspaceId) {
        let target = self.workspace(ws).and_then(|w| {
            w.focus
                .filter(|id| w.contains(*id))
                .or_else(|| w.layout.focused())
                .or_else(|| w.floating.last().copied())
        });
        self.focus = match target {
            Some(id) => FocusTarget::Window(id),
            None => FocusTarget::None,
        };
        self.refresh_focus();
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
            }
            if let Some(os) = self.output_state_mut(&output) {
                os.special = Some(ws);
            }
            if let Some(w) = self.workspace_mut(ws) {
                w.output = Some(output.clone());
            }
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
        let floating = self.window(id).is_some_and(|w| w.floating);
        self.detach_from_workspace(id, old);
        if let Some(w) = self.window_mut(id) {
            w.workspace = ws;
            w.fullscreen = false;
            w.maximized = false;
        }
        if let Some(workspace) = self.workspace_mut(ws) {
            if floating {
                workspace.floating.push(id);
            } else {
                workspace.layout.add(id);
            }
            workspace.focus = Some(id);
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

    /// Decides where a new toplevel goes, from the window rules.
    pub fn resolve_map_target(&mut self, window: &Window) -> MapTarget {
        let (app_id, title) = toplevel_ids(window);
        let mut target_ws = None;
        let mut floating = None;
        let mut fullscreen = false;
        let mut silent = false;
        let mut size = None;
        for rule in &self.config.compiled.rules {
            if !rule.matches(&app_id, &title) {
                continue;
            }
            if let Some(ws) = &rule.workspace {
                target_ws = Some(ws.clone());
                silent = rule.silent;
            }
            floating = rule.floating.or(floating);
            fullscreen = rule.fullscreen.unwrap_or(fullscreen);
            size = rule.size.or(size);
        }
        // Dialogs and fixed-size windows float.
        let toplevel = window.toplevel().unwrap();
        let is_dialog = toplevel.parent().is_some();
        let fixed = with_states(toplevel.wl_surface(), |states| {
            let cached = states.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let mut guard = cached;
            let current = guard.current();
            current.min_size.w > 0 && current.min_size == current.max_size
        });
        let floating = floating.unwrap_or(is_dialog || fixed);

        // A pending `spawn_on_empty` claims the next window (within a few seconds).
        let now = std::time::Instant::now();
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
        MapTarget { workspace, floating, fullscreen, silent, size }
    }

    /// Size and states for the initial configure of a new toplevel.
    pub fn configure_unmapped(&self, window: &Window, target: &MapTarget) {
        let toplevel = window.toplevel().unwrap();
        let output = self.workspace_output(target.workspace).or_else(|| self.active_output());
        let size = match (&output, target.fullscreen, target.floating) {
            (Some(output), true, _) => Some(output_geometry(output).size),
            (_, _, true) => target.size.map(|[w, h]| Size::from((w, h))),
            (Some(output), false, false) => {
                let area = self.workspace_area(target.workspace, output);
                self.workspace(target.workspace).map(|ws| ws.layout.predict_size(area))
            }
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
            let loc = area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2));
            Some(Rectangle::new(loc, size))
        } else {
            None
        };
        debug!(?id, %app_id, %title, "mapping window");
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
            commits: 0,
            thumbnail: None,
            last_thumbnail_frame: None,
            border,
        });
        if let Some(workspace) = self.workspace_mut(ws) {
            if target.floating {
                workspace.floating.push(id);
            } else {
                workspace.layout.add(id);
            }
        }
        if target.fullscreen {
            self.set_fullscreen(id, true);
        }
        self.arrange_workspace(ws);
        self.animations.window_opened(id);

        let visible = self.is_visible(ws);
        if !target.silent && visible {
            self.focus_window(id);
        } else if let Some(workspace) = self.workspace_mut(ws) {
            if target.silent {
                // Keep the previously staged window on stage.
                if let Some(prev) = workspace.focus.filter(|f| *f != id) {
                    workspace.layout.focus(prev);
                }
            } else {
                workspace.focus = Some(id);
            }
            self.arrange_workspace(ws);
        }
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
        id
    }

    /// Takes a window out of its workspace, keeping the layout's focus logic.
    fn detach_from_workspace(&mut self, id: WindowId, ws: WorkspaceId) {
        let Some(workspace) = self.workspace_mut(ws) else { return };
        workspace.floating.retain(|w| *w != id);
        let next = workspace.layout.remove(id);
        if workspace.fullscreen == Some(id) {
            workspace.fullscreen = None;
        }
        if workspace.maximized == Some(id) {
            workspace.maximized = None;
        }
        if workspace.focus == Some(id) {
            workspace.focus = next.or_else(|| workspace.floating.last().copied());
        }
        if self.focus == FocusTarget::Window(id) {
            self.focus = match self.workspace(ws).and_then(|w| w.focus) {
                Some(next) if self.is_visible(ws) => FocusTarget::Window(next),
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
        if let Some(previous) = self.workspace(ws).and_then(|w| w.fullscreen).filter(|p| *p != id)
            && let Some(w) = self.window_mut(previous)
        {
            w.fullscreen = false;
        }
        if let Some(w) = self.window_mut(id) {
            w.fullscreen = fullscreen;
        }
        if let Some(workspace) = self.workspace_mut(ws) {
            workspace.fullscreen = fullscreen.then_some(id);
            if fullscreen {
                workspace.layout.focus(id);
            }
        }
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn set_maximized(&mut self, id: WindowId, maximized: bool) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if let Some(previous) = self.workspace(ws).and_then(|w| w.maximized).filter(|p| *p != id)
            && let Some(w) = self.window_mut(previous)
        {
            w.maximized = false;
        }
        if let Some(w) = self.window_mut(id) {
            w.maximized = maximized;
        }
        if let Some(workspace) = self.workspace_mut(ws) {
            workspace.maximized = maximized.then_some(id);
            if maximized {
                workspace.layout.focus(id);
            }
        }
        self.arrange_workspace(ws);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn toggle_floating(&mut self, id: WindowId) {
        let Some(mapped) = self.window(id) else { return };
        let ws = mapped.workspace;
        let floating = !mapped.floating;
        let current = self.placement(id).map(|p| p.rect);
        if let Some(workspace) = self.workspace_mut(ws) {
            if floating {
                workspace.layout.remove(id);
                workspace.floating.push(id);
            } else {
                workspace.floating.retain(|w| *w != id);
                workspace.layout.add(id);
            }
        }
        let area = self.workspace_output(ws).and_then(|o| self.output_state(&o)).map(|o| o.work_area);
        if let Some(w) = self.window_mut(id) {
            w.floating = floating;
            if floating && w.float_rect.is_none() {
                let size = current
                    .map(|r| Size::from(((r.size.w * 0.8) as i32, (r.size.h * 0.8) as i32)))
                    .unwrap_or_else(|| Size::from((900, 600)));
                let area = area.unwrap_or_default();
                let loc = area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2));
                w.float_rect = Some(Rectangle::new(loc, size));
            }
        }
        self.arrange_workspace(ws);
        self.focus_window(id);
        if let Some(output) = self.showing_output(ws) {
            self.queue_redraw(&output);
        }
    }

    pub fn stage_cmd(&mut self, cmd: StageCmd) {
        let Some(output) = self.active_output() else { return };
        let Some(ws) = self.focused_workspace_on(&output) else { return };
        let changed = self.workspace_mut(ws).is_some_and(|w| w.layout.stage_cmd(cmd));
        if changed {
            let staged = self.workspace(ws).and_then(|w| w.layout.focused());
            self.arrange_workspace(ws);
            if let Some(staged) = staged {
                self.focus_window(staged);
            }
            self.queue_redraw(&output);
        }
    }

    pub fn move_focused(&mut self, dir: Direction) {
        let Some(id) = self.focused_window() else { return };
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        let dir = match dir {
            Direction::Up | Direction::Left => MoveDir::Up,
            Direction::Down | Direction::Right => MoveDir::Down,
        };
        if self.workspace_mut(ws).is_some_and(|w| w.layout.move_window(id, dir)) {
            self.arrange_workspace(ws);
            if let Some(output) = self.showing_output(ws) {
                self.queue_redraw(&output);
            }
        }
    }

    /// Cycles focus through the windows of the focused workspace (tiled then floating).
    pub fn focus_cycle(&mut self, forward: bool) {
        let Some(output) = self.active_output() else { return };
        let Some(ws) = self.focused_workspace_on(&output) else { return };
        let Some(workspace) = self.workspace(ws) else { return };
        let order: Vec<WindowId> =
            workspace.layout.windows().iter().chain(&workspace.floating).copied().collect();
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
        let area = Rectangle::new(
            (work.loc.x + gaps, work.loc.y + gaps).into(),
            ((work.size.w - 2.0 * gaps).max(1.0), (work.size.h * height - 2.0 * gaps).max(1.0)).into(),
        );
        area
    }

    pub fn arrange_workspace(&mut self, ws: WorkspaceId) {
        let Some(output) = self.workspace_output(ws) else {
            if let Some(w) = self.workspace_mut(ws) {
                w.placements.clear();
            }
            return;
        };
        let area = self.workspace_area(ws, &output);
        let output_geo = output_geometry(&output).to_f64();
        let work = self.output_state(&output).map(|o| o.work_area).unwrap_or_default();
        let Some(workspace) = self.workspace(ws) else { return };
        let mut placements = workspace.layout.arrange(area);
        let fullscreen = workspace.fullscreen;
        let maximized = workspace.maximized;
        for &id in &workspace.floating {
            let rect = self
                .window(id)
                .and_then(|w| w.float_rect)
                .map(|r| r.to_f64())
                .unwrap_or(area);
            placements.push(Placement { id, rect, visual: Visual::Normal });
        }
        for p in &mut placements {
            if Some(p.id) == fullscreen {
                p.rect = output_geo;
                p.visual = Visual::Normal;
            } else if Some(p.id) == maximized {
                p.rect = work.to_f64();
                p.visual = Visual::Normal;
            }
        }

        let old: Vec<Placement> = std::mem::take(&mut self.workspace_mut(ws).unwrap().placements);
        for p in &placements {
            let Some(mapped) = self.window(p.id) else { continue };
            let tiled = !mapped.floating && Some(p.id) != fullscreen;
            let toplevel = mapped.toplevel().clone();
            let size = p.configure_size();
            toplevel.with_pending_state(|state| {
                state.size = Some(size);
                state.bounds = Some(work.size);
                for s in TILED {
                    if tiled { state.states.set(s) } else { state.states.unset(s) };
                }
                if Some(p.id) == fullscreen {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.states.unset(xdg_toplevel::State::Fullscreen);
                }
                if Some(p.id) == maximized {
                    state.states.set(xdg_toplevel::State::Maximized);
                } else {
                    state.states.unset(xdg_toplevel::State::Maximized);
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
            if let Some(previous) = old.iter().find(|o| o.id == p.id) {
                self.animations.placement_changed(p.id, previous, p);
            }
        }
        if let Some(w) = self.workspace_mut(ws) {
            w.placements = placements;
        }
        self.queue_redraw(&output);
    }

    pub fn arrange_output(&mut self, output: &Output) {
        let ids: Vec<WorkspaceId> = self
            .workspaces
            .iter()
            .filter(|w| w.output.as_ref() == Some(output))
            .map(|w| w.id)
            .chain(self.output_state(output).and_then(|o| o.special))
            .collect();
        for ws in ids {
            self.arrange_workspace(ws);
        }
    }

    pub fn arrange_all(&mut self) {
        let ids: Vec<WorkspaceId> = self.workspaces.iter().map(|w| w.id).collect();
        for ws in ids {
            self.arrange_workspace(ws);
        }
    }

    // ---------------------------------------------------------------- focus

    /// Focuses a window, bringing its workspace up and staging it.
    pub fn focus_window(&mut self, id: WindowId) {
        let Some(ws) = self.window(id).map(|w| w.workspace) else { return };
        if !self.is_visible(ws) {
            match self.workspace(ws).map(|w| w.kind.clone()) {
                Some(WorkspaceKind::Special(name)) => self.toggle_special(&name),
                Some(WorkspaceKind::Regular(_)) => self.switch_to_workspace(ws),
                None => return,
            }
        }
        let mut restage = false;
        if let Some(workspace) = self.workspace_mut(ws) {
            workspace.focus = Some(id);
            if workspace.floating.contains(&id) {
                workspace.floating.retain(|w| *w != id);
                workspace.floating.push(id);
            } else if workspace.layout.focused() != Some(id) {
                workspace.layout.focus(id);
                restage = true;
            }
        }
        if restage {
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
                if let Some(mapped) = self.window(*id)
                    && self.is_visible(mapped.workspace)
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
        if let FocusTarget::Window(id) = self.focus {
            let ok = self.window(id).is_some_and(|w| self.is_visible(w.workspace));
            if !ok {
                self.focus = FocusTarget::None;
            }
        }
        if let FocusTarget::Layer(layer) = &self.focus
            && !layer.alive()
        {
            self.focus = FocusTarget::None;
        }
        if self.focus == FocusTarget::None
            && let Some(output) = self.active_output()
            && let Some(ws) = self.focused_workspace_on(&output)
            && let Some(id) = self.workspace(ws).and_then(|w| w.focus.or_else(|| w.layout.focused()))
            && self.window(id).is_some()
        {
            self.focus = FocusTarget::Window(id);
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

impl State {
    /// Applies a keyboard focus change computed by `refresh_focus` (needs `&mut State`).
    pub fn apply_pending_focus(&mut self) {
        if let Some((seat, surface, serial)) = self.lebedia.pending_focus.take() {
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

pub fn toplevel_ids(window: &Window) -> (String, String) {
    let Some(toplevel) = window.toplevel() else {
        return Default::default();
    };
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap();
        (data.app_id.clone().unwrap_or_default(), data.title.clone().unwrap_or_default())
    })
}

/// Finds the topmost surface of `window` under `pos`, with the window's geometry origin at
/// `origin` (global logical). Returns the surface and its origin.
pub fn window_surface_under(
    window: &Window,
    origin: Point<f64, Logical>,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let tree_origin = origin - window.geometry().loc.to_f64();
    window
        .surface_under(pos - tree_origin, WindowSurfaceType::ALL)
        .map(|(surface, loc)| (surface, tree_origin + loc.to_f64()))
}
