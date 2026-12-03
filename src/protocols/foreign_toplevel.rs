//! Window lists for taskbars and switchers: wlr-foreign-toplevel-management-v1 (with activate,
//! close, fullscreen, maximize) and ext-foreign-toplevel-list-v1 (read-only, via smithay).
//! Both are refreshed by diffing once per event-loop iteration.

use std::collections::HashMap;

use smithay::output::Output;
use smithay::reexports::wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::{Oppas, State};
use crate::wm::WindowId;

#[derive(Debug, Clone, PartialEq)]
struct Info {
    title: String,
    app_id: String,
    states: Vec<u32>,
    output: Option<Output>,
}

struct Instance {
    handle: ZwlrForeignToplevelHandleV1,
    sent: Info,
}

#[derive(Default)]
pub struct ForeignToplevelState {
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    /// Per window, one handle per manager.
    wlr: HashMap<WindowId, Vec<Instance>>,
    /// ext-foreign-toplevel-list handles.
    ext: HashMap<WindowId, (ForeignToplevelHandle, String, String)>,
}

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct HandleData {
    id: WindowId,
}

impl ForeignToplevelState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrForeignToplevelManagerV1, _>(3, ManagerGlobal);
        ForeignToplevelState::default()
    }
}

impl GlobalDispatch2<ZwlrForeignToplevelManagerV1, State> for ManagerGlobal {
    /// Not for sandboxed apps.
    fn can_view(&self, client: &Client) -> bool {
        crate::state::client_is_privileged(client)
    }

    fn bind(
        &self,
        state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        state.oppas.foreign_toplevel_state.managers.push(manager);
        state.oppas.foreign_toplevel_refresh();
    }
}

impl Dispatch2<ZwlrForeignToplevelManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            resource.finished();
            state.oppas.foreign_toplevel_state.managers.retain(|m| m != resource);
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrForeignToplevelManagerV1) {
        state.oppas.foreign_toplevel_state.managers.retain(|m| m != resource);
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, State> for HandleData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request;
        let lb = &mut state.oppas;
        if lb.window(self.id).is_none() || lb.is_locked() {
            return;
        }
        match request {
            Request::Activate { .. } => lb.focus_window(self.id),
            Request::Close => lb.close_window(self.id),
            Request::SetFullscreen { .. } => lb.set_fullscreen(self.id, true),
            Request::UnsetFullscreen => lb.set_fullscreen(self.id, false),
            Request::SetMaximized => lb.set_maximized(self.id, true),
            Request::UnsetMaximized => lb.set_maximized(self.id, false),
            // There is no minimizing in a stage layout; rectangles are only hints.
            _ => (),
        }
        state.apply_pending_focus();
        state.apply_pending_warp();
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrForeignToplevelHandleV1) {
        if let Some(instances) = state.oppas.foreign_toplevel_state.wlr.get_mut(&self.id) {
            instances.retain(|i| &i.handle != resource);
        }
    }
}

fn states_bytes(states: &[u32]) -> Vec<u8> {
    states.iter().flat_map(|s| s.to_ne_bytes()).collect()
}

fn send_info(handle: &ZwlrForeignToplevelHandleV1, old: Option<&Info>, new: &Info, client: &Client) {
    if old.is_none_or(|o| o.title != new.title) {
        handle.title(new.title.clone());
    }
    if old.is_none_or(|o| o.app_id != new.app_id) {
        handle.app_id(new.app_id.clone());
    }
    if old.is_none_or(|o| o.output != new.output) {
        if let Some(previous) = old.and_then(|o| o.output.as_ref()) {
            for wl_output in previous.client_outputs(client) {
                handle.output_leave(&wl_output);
            }
        }
        if let Some(output) = &new.output {
            for wl_output in output.client_outputs(client) {
                handle.output_enter(&wl_output);
            }
        }
    }
    if old.is_none_or(|o| o.states != new.states) {
        handle.state(states_bytes(&new.states));
    }
    handle.done();
}

impl Oppas {
    fn toplevel_infos(&self) -> Vec<(WindowId, Info)> {
        use zwlr_foreign_toplevel_handle_v1::State as S;
        let focused = self.focused_window();
        self.windows
            .iter()
            .map(|w| {
                let mut states = Vec::new();
                if w.maximized {
                    states.push(S::Maximized as u32);
                }
                if w.fullscreen {
                    states.push(S::Fullscreen as u32);
                }
                if Some(w.id) == focused {
                    states.push(S::Activated as u32);
                }
                let info = Info {
                    title: w.title.clone(),
                    app_id: w.app_id.clone(),
                    states,
                    output: self.workspace_output(w.workspace),
                };
                (w.id, info)
            })
            .collect()
    }

    /// Brings every window-list client up to date.
    pub fn foreign_toplevel_refresh(&mut self) {
        let infos = self.toplevel_infos();
        let dh = self.display_handle.clone();

        // wlr-foreign-toplevel-management
        let state = &mut self.foreign_toplevel_state;
        for (id, info) in &infos {
            let instances = state.wlr.entry(*id).or_default();
            for manager in &state.managers {
                let Some(client) = manager.client() else { continue };
                if instances.iter().any(|i| i.handle.client().as_ref() == Some(&client)) {
                    continue;
                }
                let Ok(handle) = client.create_resource::<ZwlrForeignToplevelHandleV1, _, State>(
                    &dh,
                    manager.version(),
                    HandleData { id: *id },
                ) else {
                    continue;
                };
                manager.toplevel(&handle);
                send_info(&handle, None, info, &client);
                instances.push(Instance { handle, sent: info.clone() });
            }
            for instance in instances.iter_mut() {
                if &instance.sent != info
                    && let Some(client) = instance.handle.client()
                {
                    send_info(&instance.handle, Some(&instance.sent), info, &client);
                    instance.sent = info.clone();
                }
            }
        }
        let gone: Vec<WindowId> = state.wlr.keys().filter(|id| !infos.iter().any(|(i, _)| i == *id)).copied().collect();
        for id in gone {
            for instance in state.wlr.remove(&id).unwrap_or_default() {
                instance.handle.closed();
            }
        }

        // ext-foreign-toplevel-list
        for (id, info) in &infos {
            match self.foreign_toplevel_state.ext.get_mut(id) {
                None => {
                    let handle = self
                        .foreign_toplevel_list_state
                        .new_toplevel::<State>(info.title.clone(), info.app_id.clone());
                    self.foreign_toplevel_state.ext.insert(*id, (handle, info.title.clone(), info.app_id.clone()));
                }
                Some((handle, title, app_id)) => {
                    let mut dirty = false;
                    if *title != info.title {
                        handle.send_title(&info.title);
                        *title = info.title.clone();
                        dirty = true;
                    }
                    if *app_id != info.app_id {
                        handle.send_app_id(&info.app_id);
                        *app_id = info.app_id.clone();
                        dirty = true;
                    }
                    if dirty {
                        handle.send_done();
                    }
                }
            }
        }
        let gone: Vec<WindowId> = self
            .foreign_toplevel_state
            .ext
            .keys()
            .filter(|id| !infos.iter().any(|(i, _)| i == *id))
            .copied()
            .collect();
        for id in gone {
            if let Some((handle, _, _)) = self.foreign_toplevel_state.ext.remove(&id) {
                self.foreign_toplevel_list_state.remove_toplevel(&handle);
            }
        }
    }

    /// A window's ext-foreign-toplevel-list identifier: how capture tools and the portal name it.
    pub fn ext_identifier(&self, id: WindowId) -> Option<String> {
        self.foreign_toplevel_state.ext.get(&id).map(|(handle, _, _)| handle.identifier())
    }

    pub fn window_for_foreign_handle(&self, handle: &ForeignToplevelHandle) -> Option<WindowId> {
        self.foreign_toplevel_state
            .ext
            .iter()
            .find(|(_, (h, _, _))| h.matches(handle))
            .map(|(id, _)| *id)
    }
}
