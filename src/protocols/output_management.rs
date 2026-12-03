//! wlr-output-management-unstable-v1: display settings (noctalia, wlr-randr, kanshi).
//!
//! Heads mirror oppas's outputs. Applied configurations change the running session only; the
//! TOML config is applied again on reload.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use smithay::output::{Mode as WlMode, Output, Scale};
use smithay::reexports::wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource, WEnum};
use smithay::utils::{Logical, Point, Transform};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use tracing::{info, warn};

use crate::state::State;

#[derive(Debug, Clone, PartialEq)]
struct HeadInfo {
    name: String,
    description: String,
    make: String,
    model: String,
    serial: String,
    physical_size: (i32, i32),
    modes: Vec<WlMode>,
    preferred: Option<WlMode>,
    current: Option<WlMode>,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
}

struct HeadInstance {
    head: ZwlrOutputHeadV1,
    modes: Vec<(ZwlrOutputModeV1, WlMode)>,
    info: HeadInfo,
}

struct ManagerInstance {
    manager: ZwlrOutputManagerV1,
    heads: HashMap<String, HeadInstance>,
}

#[derive(Default)]
pub struct OutputManagementState {
    instances: Vec<ManagerInstance>,
    serial: u32,
    last: Vec<HeadInfo>,
    /// When the loop last looked for changes (reading the modes asks the kernel each time).
    checked: Option<Instant>,
}

/// How often the event loop looks for output changes to tell the clients about.
const POLL: Duration = Duration::from_millis(250);

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct HeadData {
    name: String,
}
pub struct ModeData {
    mode: WlMode,
}
pub struct ConfigurationData {
    serial: u32,
    heads: Arc<Mutex<Vec<HeadConfig>>>,
    used: Mutex<bool>,
}
pub struct ConfigurationHeadData {
    index: usize,
    heads: Arc<Mutex<Vec<HeadConfig>>>,
}

#[derive(Debug, Clone, Default)]
struct HeadConfig {
    name: String,
    enabled: bool,
    mode: Option<WlMode>,
    custom_mode: Option<(i32, i32, i32)>,
    position: Option<Point<i32, Logical>>,
    transform: Option<Transform>,
    scale: Option<f64>,
}

impl OutputManagementState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrOutputManagerV1, _>(4, ManagerGlobal);
        OutputManagementState::default()
    }
}

fn wl_transform(t: Transform) -> WlTransform {
    match t {
        Transform::Normal => WlTransform::Normal,
        Transform::_90 => WlTransform::_90,
        Transform::_180 => WlTransform::_180,
        Transform::_270 => WlTransform::_270,
        Transform::Flipped => WlTransform::Flipped,
        Transform::Flipped90 => WlTransform::Flipped90,
        Transform::Flipped180 => WlTransform::Flipped180,
        Transform::Flipped270 => WlTransform::Flipped270,
    }
}

fn from_wl_transform(t: WlTransform) -> Transform {
    match t {
        WlTransform::_90 => Transform::_90,
        WlTransform::_180 => Transform::_180,
        WlTransform::_270 => Transform::_270,
        WlTransform::Flipped => Transform::Flipped,
        WlTransform::Flipped90 => Transform::Flipped90,
        WlTransform::Flipped180 => Transform::Flipped180,
        WlTransform::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

impl GlobalDispatch2<ZwlrOutputManagerV1, State> for ManagerGlobal {
    /// Not for sandboxed apps.
    fn can_view(&self, client: &Client) -> bool {
        crate::state::client_is_privileged(client)
    }

    fn bind(
        &self,
        state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        state.oppas.output_management_state.instances.push(ManagerInstance { manager, heads: HashMap::new() });
        state.output_management_refresh(true);
    }
}

impl Dispatch2<ZwlrOutputManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigurationData { serial, heads: Arc::new(Mutex::new(Vec::new())), used: Mutex::new(false) },
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                resource.finished();
                state.oppas.output_management_state.instances.retain(|i| &i.manager != resource);
            }
            _ => (),
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrOutputManagerV1) {
        state.oppas.output_management_state.instances.retain(|i| &i.manager != resource);
    }
}

impl Dispatch2<ZwlrOutputHeadV1, State> for HeadData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let _ = &self.name;
    }
}

impl Dispatch2<ZwlrOutputModeV1, State> for ModeData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let _ = self.mode;
    }
}

impl Dispatch2<ZwlrOutputConfigurationV1, State> for ConfigurationData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let Some(name) = head.data::<HeadData>().map(|d| d.name.clone()) else { return };
                let index = {
                    let mut heads = self.heads.lock().unwrap();
                    heads.push(HeadConfig { name, enabled: true, ..HeadConfig::default() });
                    heads.len() - 1
                };
                data_init.init(id, ConfigurationHeadData { index, heads: self.heads.clone() });
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                if let Some(name) = head.data::<HeadData>().map(|d| d.name.clone()) {
                    self.heads.lock().unwrap().push(HeadConfig { name, enabled: false, ..HeadConfig::default() });
                }
            }
            zwlr_output_configuration_v1::Request::Apply | zwlr_output_configuration_v1::Request::Test => {
                let apply = matches!(request, zwlr_output_configuration_v1::Request::Apply);
                {
                    let mut used = self.used.lock().unwrap();
                    if *used {
                        return;
                    }
                    *used = true;
                }
                if self.serial != state.oppas.output_management_state.serial {
                    resource.cancelled();
                    return;
                }
                let heads = self.heads.lock().unwrap().clone();
                match state.apply_output_configuration(&heads, apply) {
                    Ok(()) => resource.succeeded(),
                    Err(err) => {
                        warn!("output configuration rejected: {err:#}");
                        resource.failed();
                    }
                }
            }
            _ => (),
        }
    }
}

impl Dispatch2<ZwlrOutputConfigurationHeadV1, State> for ConfigurationHeadData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let mut heads = self.heads.lock().unwrap();
        let Some(config) = heads.get_mut(self.index) else { return };
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                config.mode = mode.data::<ModeData>().map(|d| d.mode);
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode { width, height, refresh } => {
                config.custom_mode = Some((width, height, refresh));
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                config.position = Some((x, y).into());
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform } => {
                if let WEnum::Value(t) = transform {
                    config.transform = Some(from_wl_transform(t));
                }
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => {
                config.scale = Some(scale);
            }
            _ => (),
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &ZwlrOutputConfigurationHeadV1) {}
}

impl State {
    fn head_infos(&self) -> Vec<HeadInfo> {
        self.oppas
            .outputs
            .iter()
            .map(|os| {
                let output = &os.output;
                let props = output.physical_properties();
                let (modes, preferred) = self.backend.output_modes(output);
                HeadInfo {
                    name: output.name(),
                    description: crate::backend::udev::output_description(output),
                    make: props.make.clone(),
                    model: props.model.clone(),
                    serial: props.serial_number.clone(),
                    physical_size: (props.size.w, props.size.h),
                    modes,
                    preferred,
                    current: output.current_mode(),
                    position: output.current_location(),
                    transform: output.current_transform(),
                    scale: output.current_scale().fractional_scale(),
                }
            })
            .collect()
    }

    /// Sends output changes to display-settings clients (with `force`, even when nothing changed).
    /// The event loop's look for changes, at most every `POLL`: outputs change rarely.
    pub fn output_management_poll(&mut self) {
        let state = &mut self.oppas.output_management_state;
        if state.instances.is_empty() || state.checked.is_some_and(|t| t.elapsed() < POLL) {
            return;
        }
        state.checked = Some(Instant::now());
        self.output_management_refresh(false);
    }

    pub fn output_management_refresh(&mut self, force: bool) {
        if self.oppas.output_management_state.instances.is_empty() {
            return;
        }
        let infos = self.head_infos();
        let changed = infos != self.oppas.output_management_state.last;
        if !changed && !force {
            return;
        }
        let dh = self.oppas.display_handle.clone();
        let state = &mut self.oppas.output_management_state;
        if changed {
            state.serial = state.serial.wrapping_add(1);
        }
        let serial = state.serial;
        for instance in &mut state.instances {
            let Some(client) = instance.manager.client() else { continue };
            let mut sent = false;
            // Heads that went away, or whose mode list changed (re-created for simplicity).
            let stale: Vec<String> = instance
                .heads
                .iter()
                .filter(|(name, h)| match infos.iter().find(|i| &i.name == *name) {
                    None => true,
                    Some(info) => info.modes != h.info.modes,
                })
                .map(|(name, _)| name.clone())
                .collect();
            for name in stale {
                if let Some(h) = instance.heads.remove(&name) {
                    for (mode, _) in &h.modes {
                        mode.finished();
                    }
                    h.head.finished();
                    sent = true;
                }
            }
            for info in &infos {
                match instance.heads.get_mut(&info.name) {
                    None => {
                        let version = instance.manager.version();
                        let Ok(head) = client.create_resource::<ZwlrOutputHeadV1, _, State>(
                            &dh,
                            version,
                            HeadData { name: info.name.clone() },
                        ) else {
                            continue;
                        };
                        instance.manager.head(&head);
                        head.name(info.name.clone());
                        head.description(info.description.clone());
                        if info.physical_size.0 > 0 && info.physical_size.1 > 0 {
                            head.physical_size(info.physical_size.0, info.physical_size.1);
                        }
                        let mut modes = Vec::new();
                        for mode in &info.modes {
                            let Ok(m) = client.create_resource::<ZwlrOutputModeV1, _, State>(
                                &dh,
                                version.min(3),
                                ModeData { mode: *mode },
                            ) else {
                                continue;
                            };
                            head.mode(&m);
                            m.size(mode.size.w, mode.size.h);
                            m.refresh(mode.refresh);
                            if Some(*mode) == info.preferred {
                                m.preferred();
                            }
                            modes.push((m, *mode));
                        }
                        head.enabled(1);
                        if let Some((m, _)) = modes.iter().find(|(_, mode)| Some(*mode) == info.current) {
                            head.current_mode(m);
                        }
                        head.position(info.position.x, info.position.y);
                        head.transform(wl_transform(info.transform));
                        head.scale(info.scale);
                        if version >= 2 {
                            head.make(info.make.clone());
                            head.model(info.model.clone());
                            head.serial_number(info.serial.clone());
                        }
                        instance.heads.insert(info.name.clone(), HeadInstance { head, modes, info: info.clone() });
                        sent = true;
                    }
                    Some(h) if h.info != *info => {
                        if h.info.current != info.current
                            && let Some((m, _)) = h.modes.iter().find(|(_, mode)| Some(*mode) == info.current)
                        {
                            h.head.current_mode(m);
                        }
                        if h.info.position != info.position {
                            h.head.position(info.position.x, info.position.y);
                        }
                        if h.info.transform != info.transform {
                            h.head.transform(wl_transform(info.transform));
                        }
                        if (h.info.scale - info.scale).abs() > 1e-9 {
                            h.head.scale(info.scale);
                        }
                        h.info = info.clone();
                        sent = true;
                    }
                    Some(_) => (),
                }
            }
            if sent || force {
                instance.manager.done(serial);
            }
        }
        state.last = infos;
    }

    fn apply_output_configuration(&mut self, heads: &[HeadConfig], apply: bool) -> anyhow::Result<()> {
        for head in heads {
            let output = self
                .oppas
                .outputs
                .iter()
                .find(|o| o.output.name() == head.name)
                .map(|o| o.output.clone())
                .ok_or_else(|| anyhow::anyhow!("unknown output {}", head.name))?;
            if !head.enabled {
                anyhow::bail!("disabling outputs at runtime is not supported (use the config)");
            }
            if let Some(scale) = head.scale
                && !(0.25..=4.0).contains(&scale)
            {
                anyhow::bail!("scale {scale} out of range");
            }
            if head.custom_mode.is_some() {
                anyhow::bail!("custom modes are not supported");
            }
            if let Some(mode) = head.mode {
                let (modes, _) = self.backend.output_modes(&output);
                if !modes.contains(&mode) {
                    anyhow::bail!("{} doesn't support that mode", head.name);
                }
            }
            if !apply {
                continue;
            }
            if let Some(mode) = head.mode
                && output.current_mode() != Some(mode)
            {
                self.backend.set_output_mode(&output, mode)?;
                output.change_current_state(Some(mode), None, None, None);
            }
            output.change_current_state(None, head.transform, head.scale.map(Scale::Fractional), head.position);
            info!("{}: applied display settings", head.name);
            self.oppas.output_changed(&output);
        }
        if apply {
            self.oppas.arrange_all();
            self.output_management_refresh(false);
        }
        Ok(())
    }
}
