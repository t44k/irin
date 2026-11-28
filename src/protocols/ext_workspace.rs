//! ext-workspace-v1: workspaces for bars (noctalia's generic workspace backend).
//!
//! One workspace group per output. Updates are computed by diffing the model against what each
//! client was last told, once per event-loop iteration, so a burst of changes becomes a single
//! `done`.

use std::collections::HashMap;

use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::{Lebedia, State};
use crate::wm::{WorkspaceId, WorkspaceKind};

#[derive(Debug, Clone, PartialEq)]
struct WsInfo {
    name: String,
    coordinates: Vec<u32>,
    state: ext_workspace_handle_v1::State,
    group: Option<String>,
}

struct ManagerInstance {
    manager: ExtWorkspaceManagerV1,
    groups: HashMap<String, (ExtWorkspaceGroupHandleV1, Output)>,
    workspaces: HashMap<WorkspaceId, (ExtWorkspaceHandleV1, WsInfo)>,
}

#[derive(Debug, Clone)]
enum Pending {
    Activate(WorkspaceId),
    Deactivate(WorkspaceId),
    Assign(WorkspaceId, String),
    Create(String),
}

pub struct ExtWorkspaceState {
    instances: Vec<ManagerInstance>,
    pending: Vec<(ClientId, Pending)>,
}

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct GroupData {
    output_name: String,
}
pub struct WorkspaceData {
    id: WorkspaceId,
}

impl ExtWorkspaceState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ExtWorkspaceManagerV1, _>(1, ManagerGlobal);
        ExtWorkspaceState { instances: Vec::new(), pending: Vec::new() }
    }
}

impl GlobalDispatch2<ExtWorkspaceManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        state.lebedia.ext_workspace_state.instances.push(ManagerInstance {
            manager,
            groups: HashMap::new(),
            workspaces: HashMap::new(),
        });
        // Send everything right away rather than on the next refresh.
        state.lebedia.ext_workspace_refresh();
    }
}

impl Dispatch2<ExtWorkspaceManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {
                let lb = &mut state.lebedia;
                let client_id = client.id();
                let (mine, rest): (Vec<_>, Vec<_>) =
                    std::mem::take(&mut lb.ext_workspace_state.pending).into_iter().partition(|(c, _)| *c == client_id);
                lb.ext_workspace_state.pending = rest;
                for (_, action) in mine {
                    lb.apply_workspace_request(action);
                }
                state.apply_pending_focus();
                state.apply_pending_warp();
            }
            ext_workspace_manager_v1::Request::Stop => {
                resource.finished();
                state.lebedia.ext_workspace_state.instances.retain(|i| &i.manager != resource);
            }
            _ => (),
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtWorkspaceManagerV1) {
        state.lebedia.ext_workspace_state.instances.retain(|i| &i.manager != resource);
    }
}

impl Dispatch2<ExtWorkspaceGroupHandleV1, State> for GroupData {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        _resource: &ExtWorkspaceGroupHandleV1,
        request: ext_workspace_group_handle_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_workspace_group_handle_v1::Request::CreateWorkspace { workspace } = request {
            let _ = &self.output_name;
            state.lebedia.ext_workspace_state.pending.push((client.id(), Pending::Create(workspace)));
        }
    }
}

impl Dispatch2<ExtWorkspaceHandleV1, State> for WorkspaceData {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        _resource: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let pending = match request {
            ext_workspace_handle_v1::Request::Activate => Pending::Activate(self.id),
            ext_workspace_handle_v1::Request::Deactivate => Pending::Deactivate(self.id),
            ext_workspace_handle_v1::Request::Assign { workspace_group } => {
                let Some(group) = workspace_group.data::<GroupData>() else { return };
                Pending::Assign(self.id, group.output_name.clone())
            }
            _ => return,
        };
        state.lebedia.ext_workspace_state.pending.push((client.id(), pending));
    }
}

fn coordinates_bytes(coordinates: &[u32]) -> Vec<u8> {
    coordinates.iter().flat_map(|c| c.to_ne_bytes()).collect()
}

impl Lebedia {
    fn workspace_infos(&self) -> Vec<(WorkspaceId, WsInfo)> {
        self.workspaces
            .iter()
            .map(|ws| {
                let (name, coordinates, hidden) = match &ws.kind {
                    WorkspaceKind::Regular(index) => (index.to_string(), vec![*index], false),
                    WorkspaceKind::Special(name) => (format!("special:{name}"), Vec::new(), true),
                };
                let mut state = ext_workspace_handle_v1::State::empty();
                if self.is_visible(ws.id) {
                    state |= ext_workspace_handle_v1::State::Active;
                }
                let urgent = ws
                    .layout
                    .windows()
                    .iter()
                    .chain(&ws.floating)
                    .any(|id| self.window(*id).is_some_and(|w| w.urgent));
                if urgent {
                    state |= ext_workspace_handle_v1::State::Urgent;
                }
                if hidden {
                    state |= ext_workspace_handle_v1::State::Hidden;
                }
                let group = self.workspace_output(ws.id).map(|o| o.name());
                (ws.id, WsInfo { name, coordinates, state, group })
            })
            .collect()
    }

    /// Brings every ext-workspace client up to date.
    pub fn ext_workspace_refresh(&mut self) {
        if self.ext_workspace_state.instances.is_empty() {
            return;
        }
        let infos = self.workspace_infos();
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        let dh = self.display_handle.clone();

        for instance in &mut self.ext_workspace_state.instances {
            let Some(client) = instance.manager.client() else { continue };
            let mut changed = false;

            // Groups: one per output.
            for output in &outputs {
                let name = output.name();
                if instance.groups.contains_key(&name) {
                    continue;
                }
                let Ok(group) = client.create_resource::<ExtWorkspaceGroupHandleV1, _, State>(
                    &dh,
                    instance.manager.version(),
                    GroupData { output_name: name.clone() },
                ) else {
                    continue;
                };
                instance.manager.workspace_group(&group);
                group.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::empty());
                for wl_output in output.client_outputs(&client) {
                    group.output_enter(&wl_output);
                }
                instance.groups.insert(name, (group, output.clone()));
                changed = true;
            }
            let gone: Vec<String> = instance
                .groups
                .keys()
                .filter(|name| !outputs.iter().any(|o| &o.name() == *name))
                .cloned()
                .collect();
            for name in gone {
                if let Some((group, _)) = instance.groups.remove(&name) {
                    for (handle, info) in instance.workspaces.values_mut() {
                        if info.group.as_deref() == Some(name.as_str()) {
                            group.workspace_leave(handle);
                            info.group = None;
                        }
                    }
                    group.removed();
                    changed = true;
                }
            }

            // Workspaces.
            for (id, info) in &infos {
                match instance.workspaces.get_mut(id) {
                    None => {
                        let Ok(handle) = client.create_resource::<ExtWorkspaceHandleV1, _, State>(
                            &dh,
                            instance.manager.version(),
                            WorkspaceData { id: *id },
                        ) else {
                            continue;
                        };
                        instance.manager.workspace(&handle);
                        handle.id(format!("lebedia-{}", id.0));
                        handle.name(info.name.clone());
                        handle.coordinates(coordinates_bytes(&info.coordinates));
                        handle.state(info.state);
                        handle.capabilities(ext_workspace_handle_v1::WorkspaceCapabilities::Activate);
                        if let Some(group) = info.group.as_ref().and_then(|g| instance.groups.get(g)) {
                            group.0.workspace_enter(&handle);
                        }
                        instance.workspaces.insert(*id, (handle, info.clone()));
                        changed = true;
                    }
                    Some((handle, sent)) if sent != info => {
                        if sent.name != info.name {
                            handle.name(info.name.clone());
                        }
                        if sent.coordinates != info.coordinates {
                            handle.coordinates(coordinates_bytes(&info.coordinates));
                        }
                        if sent.state != info.state {
                            handle.state(info.state);
                        }
                        if sent.group != info.group {
                            if let Some(old) = sent.group.as_ref().and_then(|g| instance.groups.get(g)) {
                                old.0.workspace_leave(handle);
                            }
                            if let Some(new) = info.group.as_ref().and_then(|g| instance.groups.get(g)) {
                                new.0.workspace_enter(handle);
                            }
                        }
                        *sent = info.clone();
                        changed = true;
                    }
                    Some(_) => (),
                }
            }
            let removed: Vec<WorkspaceId> =
                instance.workspaces.keys().filter(|id| !infos.iter().any(|(i, _)| i == *id)).copied().collect();
            for id in removed {
                if let Some((handle, info)) = instance.workspaces.remove(&id) {
                    if let Some(group) = info.group.as_ref().and_then(|g| instance.groups.get(g)) {
                        group.0.workspace_leave(&handle);
                    }
                    handle.removed();
                    changed = true;
                }
            }

            if changed {
                instance.manager.done();
            }
        }
    }

    /// Late-bound wl_output globals: re-announce output membership for clients that just bound
    /// an output.
    pub fn ext_workspace_output_bound(&mut self, output: &Output, client: &Client) {
        for instance in &self.ext_workspace_state.instances {
            if instance.manager.client().as_ref() != Some(client) {
                continue;
            }
            if let Some((group, _)) = instance.groups.get(&output.name()) {
                for wl_output in output.client_outputs(client) {
                    group.output_enter(&wl_output);
                }
                instance.manager.done();
            }
        }
    }

    fn apply_workspace_request(&mut self, request: Pending) {
        match request {
            Pending::Activate(id) => match self.workspace(id).map(|w| w.kind.clone()) {
                Some(WorkspaceKind::Regular(_)) => self.switch_to_workspace(id),
                Some(WorkspaceKind::Special(name)) => {
                    if !self.is_visible(id) {
                        self.toggle_special(&name);
                    }
                }
                None => (),
            },
            Pending::Deactivate(id) => {
                if let Some(WorkspaceKind::Special(name)) = self.workspace(id).map(|w| w.kind.clone())
                    && self.is_visible(id)
                {
                    self.toggle_special(&name);
                }
            }
            Pending::Assign(id, output_name) => {
                let output = self.outputs.iter().find(|o| o.output.name() == output_name).map(|o| o.output.clone());
                if let (Some(output), Some(ws)) = (output, self.workspace_mut(id))
                    && !ws.is_special()
                {
                    ws.output = Some(output);
                    self.arrange_workspace(id);
                }
            }
            Pending::Create(name) => {
                if let Ok(index) = name.parse::<u32>()
                    && index > 0
                {
                    let ws = self.regular_workspace(index);
                    self.switch_to_workspace(ws);
                }
            }
        }
    }
}
