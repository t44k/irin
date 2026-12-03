//! Headless backend: renders offscreen on the GPU's render node. For automated testing; look
//! at it with `grim` (ext-image-copy-capture) and drive it with `oppas msg`.
//!
//! `OPPAS_HEADLESS_SIZE=WxH` (physical, default 2880x1800) and `OPPAS_HEADLESS_SCALE`
//! (default 1.666667) shape the virtual output.

use std::fs::OpenOptions;
use std::os::fd::OwnedFd;
use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::drm::{DrmDeviceFd, DrmNode};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, ImportDma, ImportMemWl, Offscreen};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::utils::{DeviceFd, Size, Transform};
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;
use smithay::wayland::presentation::Refresh;
use tracing::{info, warn};

use super::RenderResult;
use crate::state::{Oppas, State};

const REFRESH_MHZ: i32 = 60_000;

pub struct HeadlessBackend {
    renderer: GlesRenderer,
    node: DrmNode,
    output: Output,
    damage_tracker: OutputDamageTracker,
    texture: GlesTexture,
    first_frame: bool,
    /// The render node, for explicit sync.
    device: DrmDeviceFd,
}

impl HeadlessBackend {
    pub fn new() -> anyhow::Result<HeadlessBackend> {
        let path = std::env::var("OPPAS_RENDER_NODE").unwrap_or_else(|_| "/dev/dri/renderD128".into());
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        let node = DrmNode::from_file(&file)?;
        let fd = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
        let device = fd.clone();
        let gbm = GbmDevice::new(fd)?;
        let display = unsafe { EGLDisplay::new(gbm)? };
        let context = EGLContext::new(&display)?;
        let mut renderer = unsafe { GlesRenderer::new(context)? };

        let size = std::env::var("OPPAS_HEADLESS_SIZE")
            .ok()
            .and_then(|s| {
                let (w, h) = s.split_once('x')?;
                Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?))
            })
            .unwrap_or((2880, 1800));
        let scale = std::env::var("OPPAS_HEADLESS_SCALE")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.666667);
        let output = Output::new(
            "HEADLESS-1".to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "oppas".into(),
                model: "headless".into(),
                serial_number: "0".into(),
            },
        );
        let mode = Mode { size: size.into(), refresh: REFRESH_MHZ };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Fractional(scale)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        let texture = Offscreen::<GlesTexture>::create_buffer(&mut renderer, Fourcc::Abgr8888, Size::from(size))?;
        let damage_tracker = OutputDamageTracker::from_output(&output);
        info!(?size, scale, %path, "headless backend");
        Ok(HeadlessBackend { renderer, node, output, damage_tracker, texture, first_frame: true, device })
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        &mut self.renderer
    }

    pub fn render(&mut self, lb: &mut Oppas, output: &Output, target_time: Duration) -> RenderResult {
        if output != &self.output {
            return RenderResult::Skipped;
        }
        let elements = lb.output_elements(&mut self.renderer, output);
        let clear = lb.config.decoration.background.premultiplied();
        let age = if self.first_frame { 0 } else { 1 };
        let result = match self.renderer.bind(&mut self.texture) {
            Ok(mut target) => self.damage_tracker.render_output(&mut self.renderer, &mut target, age, &elements, clear),
            Err(err) => {
                warn!("headless bind failed: {err:?}");
                return RenderResult::Skipped;
            }
        };
        lb.capture_after_render(&mut self.renderer, output, &elements, target_time);
        match result {
            Ok(result) => {
                self.first_frame = false;
                lb.update_primary_scanout_output(output, &result.states);
                if result.damage.is_some() {
                    let mut feedback = lb.take_presentation_feedback(output, &result.states);
                    feedback.presented::<_, smithay::utils::Monotonic>(
                        target_time,
                        Refresh::fixed(Duration::from_micros(1_000_000_000 / REFRESH_MHZ as u64)),
                        0,
                        wp_presentation_feedback::Kind::empty(),
                    );
                }
                RenderResult::NotSubmitted
            }
            Err(err) => {
                warn!("headless render failed: {err:?}");
                RenderResult::Skipped
            }
        }
    }
}

pub fn finish_init(state: &mut State) -> anyhow::Result<()> {
    let crate::backend::Backend::Headless(backend) = &mut state.backend else {
        unreachable!();
    };
    let output = backend.output.clone();
    let node = backend.node;
    let lb = &mut state.oppas;
    let _global = output.create_global::<State>(&lb.display_handle);
    let renderer = &mut backend.renderer;
    lb.shm_state.update_formats(renderer.shm_formats());
    let formats = renderer.dmabuf_formats();
    let feedback = DmabufFeedbackBuilder::new(node.dev_id(), formats).build()?;
    lb.dmabuf_state.create_global_with_default_feedback::<State>(&lb.display_handle, &feedback);
    lb.capture.dmabuf = Some(crate::capture::dmabuf_constraints(renderer, node));
    lb.enable_explicit_sync(backend.device.clone());
    lb.add_output(output, Some(Duration::from_micros(1_000_000_000 / REFRESH_MHZ as u64)));
    Ok(())
}
