use smithay::desktop::{LayerSurface, layer_map_for_output};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output;
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface as WlrLayerSurface, WlrLayerShellHandler, WlrLayerShellState,
};

use crate::state::State;
use crate::wm::FocusTarget;

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.lebedia.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let lb = &mut self.lebedia;
        let output = wl_output.as_ref().and_then(Output::from_resource).or_else(|| lb.active_output());
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(err) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!("failed to map layer surface: {err}");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let lb = &mut self.lebedia;
        let mut affected = None;
        for os in &lb.outputs {
            let mut map = layer_map_for_output(&os.output);
            let layer = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
                affected = Some(os.output.clone());
                break;
            }
        }
        if lb.focus == FocusTarget::Layer(surface) {
            lb.focus = FocusTarget::None;
        }
        if let Some(output) = affected {
            lb.update_work_area(&output);
            lb.queue_redraw(&output);
        }
    }
}
