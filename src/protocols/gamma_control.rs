//! wlr-gamma-control-unstable-v1: night light (noctalia) writes gamma ramps for outputs.
//! One client per output at a time, ahead of oppas's own night light (`crate::night`), which
//! comes back when it goes away; ramps are re-applied after a VT switch.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use tracing::{debug, warn};

use crate::state::State;

struct Control {
    resource: ZwlrGammaControlV1,
    output: Output,
    ramp: Option<Vec<u16>>,
}

#[derive(Default)]
pub struct GammaControlState {
    controls: HashMap<String, Control>,
}

pub struct ManagerGlobal;
pub struct ManagerData;
pub struct ControlData {
    output: Option<WeakOutput>,
}

impl GammaControlState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrGammaControlManagerV1, _>(1, ManagerGlobal);
        GammaControlState::default()
    }

    /// A client holds this output's gamma table.
    pub fn has_client(&self, output_name: &str) -> bool {
        self.controls.contains_key(output_name)
    }

    /// The ramp a client set on this output.
    pub fn client_ramp(&self, output_name: &str) -> Option<Vec<u16>> {
        self.controls.get(output_name)?.ramp.clone()
    }
}

impl GlobalDispatch2<ZwlrGammaControlManagerV1, State> for ManagerGlobal {
    /// Not for sandboxed apps.
    fn can_view(&self, client: &Client) -> bool {
        crate::state::client_is_privileged(client)
    }

    fn bind(
        &self,
        _state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, ManagerData);
    }
}

impl Dispatch2<ZwlrGammaControlManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request else {
            return;
        };
        let output = Output::from_resource(&output);
        let control = data_init.init(id, ControlData { output: output.as_ref().map(|o| o.downgrade()) });
        let Some(output) = output else {
            control.failed();
            return;
        };
        let name = output.name();
        if state.oppas.gamma_state.controls.contains_key(&name) {
            debug!("gamma control for {name} already taken");
            control.failed();
            return;
        }
        match state.backend.gamma_size(&output) {
            Some(size) => {
                control.gamma_size(size);
                state.oppas.gamma_state.controls.insert(name, Control { resource: control, output, ramp: None });
                // Night light steps aside on this output.
                state.oppas.rearm_night_timer();
            }
            None => control.failed(),
        }
    }
}

impl Dispatch2<ZwlrGammaControlV1, State> for ControlData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let Some(output) = self.output.as_ref().and_then(|o| o.upgrade()) else { return };
        let name = output.name();
        let owns = state.oppas.gamma_state.controls.get(&name).is_some_and(|c| &c.resource == resource);
        if !owns {
            return;
        }
        match request {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                let size = state.backend.gamma_size(&output).unwrap_or(0) as usize;
                let ramp = read_ramp(fd, size);
                match ramp.and_then(|ramp| state.backend.set_gamma(&output, Some(&ramp)).map(|()| ramp)) {
                    Ok(ramp) => {
                        if let Some(control) = state.oppas.gamma_state.controls.get_mut(&name) {
                            control.ramp = Some(ramp);
                        }
                    }
                    Err(err) => {
                        warn!("setting gamma on {name} failed: {err:#}");
                        resource.failed();
                        state.oppas.gamma_state.controls.remove(&name);
                        state.apply_gamma(&output, true);
                        state.oppas.rearm_night_timer();
                    }
                }
            }
            zwlr_gamma_control_v1::Request::Destroy => release(state, &name),
            _ => (),
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrGammaControlV1) {
        let Some(output) = self.output.as_ref().and_then(|o| o.upgrade()) else { return };
        let name = output.name();
        if state.oppas.gamma_state.controls.get(&name).is_some_and(|c| &c.resource == resource) {
            release(state, &name);
        }
    }
}

/// The client lets go: the output goes back to night light, or as it came.
fn release(state: &mut State, name: &str) {
    if let Some(control) = state.oppas.gamma_state.controls.remove(name) {
        state.apply_gamma(&control.output, true);
        state.oppas.rearm_night_timer();
    }
}

fn read_ramp(fd: std::os::fd::OwnedFd, size: usize) -> anyhow::Result<Vec<u16>> {
    if size == 0 {
        anyhow::bail!("no gamma table");
    }
    let mut file = std::fs::File::from(fd);
    let _ = file.seek(SeekFrom::Start(0));
    let mut bytes = vec![0u8; size * 3 * 2];
    file.read_exact(&mut bytes)?;
    Ok(bytes.chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])).collect())
}

impl State {
    /// Re-applies every output's gamma table, a client's or night light's (after a VT switch the
    /// CRTC lost them).
    pub fn reapply_gamma(&mut self) {
        let outputs: Vec<Output> = self.oppas.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            self.apply_gamma(&output, true);
        }
        self.oppas.rearm_night_timer();
    }

    /// Forgets the gamma control of an output that went away.
    pub fn gamma_output_removed(&mut self, output: &Output) {
        if let Some(control) = self.oppas.gamma_state.controls.remove(&output.name()) {
            control.resource.failed();
        }
    }
}
