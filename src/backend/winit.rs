//! Nested backend: lebedia runs in a window of another compositor. For development.

use std::time::Duration;

use smithay::backend::egl::EGLDevice;
use smithay::backend::egl::context::GlAttributes;
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::window::WindowAttributes;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{ImportDma, ImportMemWl};
use smithay::backend::winit::{self, WinitEvent, WinitEventLoop, WinitGraphicsBackend};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::utils::Transform;
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal};
use smithay::wayland::presentation::Refresh;
use tracing::{info, warn};

use super::RenderResult;
use crate::state::{Lebedia, State};

pub const OUTPUT_NAME: &str = "winit";
const REFRESH_MHZ: i32 = 60_000;

pub struct WinitBackend {
    backend: WinitGraphicsBackend<GlesRenderer>,
    output: Output,
    damage_tracker: OutputDamageTracker,
    dmabuf_global: Option<DmabufGlobal>,
}

impl WinitBackend {
    pub fn new() -> anyhow::Result<(WinitBackend, WinitEventLoop)> {
        // No vsync: a hidden or DPMS-off host window never gets frame callbacks, and a blocking
        // swap would stall the whole event loop. Frames are paced by the frame clock instead.
        let attributes = WindowAttributes::default()
            .with_title("lebedia")
            .with_surface_size(LogicalSize::new(1440.0, 900.0));
        let gl = GlAttributes { version: (3, 0), profile: None, debug: false, vsync: false };
        let (backend, winit) = winit::init_from_attributes_with_gl_attr::<GlesRenderer>(attributes, gl)
            .map_err(|err| anyhow::anyhow!("couldn't open a window: {err}"))?;
        let output = Output::new(
            OUTPUT_NAME.to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "lebedia".into(),
                model: "nested".into(),
                serial_number: "0".into(),
            },
        );
        let mode = Mode { size: backend.window_size(), refresh: REFRESH_MHZ };
        output.change_current_state(Some(mode), Some(Transform::Flipped180), None, Some((0, 0).into()));
        output.set_preferred(mode);
        let damage_tracker = OutputDamageTracker::from_output(&output);
        Ok((WinitBackend { backend, output, damage_tracker, dmabuf_global: None }, winit))
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        self.backend.renderer()
    }

    pub fn render(&mut self, lb: &mut Lebedia, output: &Output, target: Duration) -> RenderResult {
        if output != &self.output {
            return RenderResult::Skipped;
        }
        let age = self.backend.buffer_age().unwrap_or(0);
        let clear = lb.config.decoration.background.premultiplied();
        let result = {
            let (renderer, mut framebuffer) = match self.backend.bind() {
                Ok(bound) => bound,
                Err(err) => {
                    warn!("winit bind failed: {err}");
                    return RenderResult::Skipped;
                }
            };
            let elements = lb.output_elements(renderer, output);
            let result = self.damage_tracker.render_output(renderer, &mut framebuffer, age, &elements, clear);
            lb.fulfill_captures(renderer, output, &elements);
            result
        };
        match result {
            Ok(result) => {
                lb.update_primary_scanout_output(output, &result.states);
                if let Some(damage) = result.damage.clone() {
                    if let Err(err) = self.backend.submit(Some(&damage)) {
                        warn!("winit submit failed: {err}");
                        return RenderResult::Skipped;
                    }
                    let mut feedback = lb.take_presentation_feedback(output, &result.states);
                    feedback.presented::<_, smithay::utils::Monotonic>(
                        target,
                        Refresh::fixed(Duration::from_micros(1_000_000_000 / REFRESH_MHZ as u64)),
                        0,
                        wp_presentation_feedback::Kind::empty(),
                    );
                }
                RenderResult::NotSubmitted
            }
            Err(err) => {
                warn!("winit render failed: {err:?}");
                RenderResult::Skipped
            }
        }
    }
}

/// Second half of the setup, once the state exists.
pub fn finish_init(state: &mut State, winit: WinitEventLoop, event_loop: &EventLoop<'static, State>) -> anyhow::Result<()> {
    let crate::backend::Backend::Winit(backend) = &mut state.backend else {
        unreachable!();
    };
    let output = backend.output.clone();
    let lb = &mut state.lebedia;
    let _global = output.create_global::<State>(&lb.display_handle);

    let renderer = backend.backend.renderer();
    lb.shm_state.update_formats(renderer.shm_formats());
    let formats = renderer.dmabuf_formats();
    let render_node = EGLDevice::device_for_display(renderer.egl_context().display())
        .ok()
        .and_then(|device| device.try_get_render_node().ok().flatten());
    let global = match render_node {
        Some(node) => {
            let feedback = DmabufFeedbackBuilder::new(node.dev_id(), formats).build()?;
            lb.dmabuf_state.create_global_with_default_feedback::<State>(&lb.display_handle, &feedback)
        }
        None => lb.dmabuf_state.create_global::<State>(&lb.display_handle, formats),
    };
    backend.dmabuf_global = Some(global);
    if let Some(node) = render_node {
        lb.capture.dmabuf = Some(crate::capture::dmabuf_constraints(renderer, node));
    }

    lb.add_output(output.clone(), Some(Duration::from_micros(1_000_000_000 / REFRESH_MHZ as u64)));

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| match event {
            WinitEvent::Resized { size, .. } => {
                let mode = Mode { size, refresh: REFRESH_MHZ };
                output.change_current_state(Some(mode), None, None, None);
                output.set_preferred(mode);
                state.lebedia.output_changed(&output);
            }
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::Redraw => state.lebedia.queue_redraw(&output),
            WinitEvent::CloseRequested => state.lebedia.loop_signal.stop(),
            WinitEvent::Focus(_) => (),
        })
        .map_err(|err| anyhow::anyhow!("inserting the winit source: {err}"))?;
    info!("nested backend ready");
    Ok(())
}
