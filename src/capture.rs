//! ext-image-copy-capture: screenshots and screencasts of outputs and windows.
//!
//! Capture requests wait for the next render of their output and reuse its elements, so a
//! screencast costs one extra draw into the client's buffer per frame and nothing when idle.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame as _, ImportDma, Offscreen, Renderer, TextureMapping};
use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Size, Transform};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler, OutputCaptureSourceState,
    ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{
    BufferConstraints, CaptureFailureReason, DmabufConstraints, Frame, FrameRef, ImageCopyCaptureHandler,
    ImageCopyCaptureState, Session, SessionRef,
};
use smithay::wayland::shm::with_buffer_contents_mut;
use tracing::debug;

use crate::render::OutputElements;
use crate::state::{Oppas, State};
use crate::wm::WindowId;

pub struct PendingFrame {
    frame: Frame,
    session: SessionRef,
}

#[derive(Default)]
pub struct CaptureState {
    pub sessions: Vec<Session>,
    pub pending: Vec<PendingFrame>,
    /// Render node and formats for dmabuf captures, set by the backend.
    pub dmabuf: Option<DmabufConstraints>,
    /// What framebuffer effects (the blur behind windows) keep between captures, per output, so
    /// a screencast doesn't make their textures anew every frame.
    effects: HashMap<String, HashMap<Id, UserDataMap>>,
}

/// What a capture source points at.
#[derive(Debug, Clone)]
enum Target {
    Output(Output),
    Window(WindowId),
}

fn target_of(lb: &Oppas, source: &ImageCaptureSource) -> Option<Target> {
    if let Some(output) = source.user_data().get::<WeakOutput>().and_then(|o| o.upgrade()) {
        return Some(Target::Output(output));
    }
    let handle = source.user_data().get::<ForeignToplevelHandle>()?;
    lb.window_for_foreign_handle(handle).map(Target::Window)
}

impl Oppas {
    /// Pixel size of a capture of `target`.
    fn capture_size(&self, target: &Target) -> Option<Size<i32, Physical>> {
        match target {
            Target::Output(output) => {
                let mode = output.current_mode()?;
                Some(output.current_transform().transform_size(mode.size))
            }
            Target::Window(id) => {
                let mapped = self.window(*id)?;
                let output = self.workspace_output(mapped.workspace).or_else(|| self.active_output())?;
                let scale = output.current_scale().fractional_scale();
                Some(mapped.window.geometry().size.to_f64().to_physical_precise_round(scale))
            }
        }
    }

    /// The output whose next render fulfills captures of `target`.
    fn capture_output(&self, target: &Target) -> Option<Output> {
        match target {
            Target::Output(output) => Some(output.clone()),
            Target::Window(id) => {
                let ws = self.window(*id)?.workspace;
                self.workspace_output(ws).or_else(|| self.active_output())
            }
        }
    }

    /// Draws pending captures of `output` from the frame just rendered.
    pub fn fulfill_captures(&mut self, renderer: &mut GlesRenderer, output: &Output, elements: &[OutputElements]) {
        if self.capture.pending.is_empty() {
            if self.capture.sessions.is_empty() {
                self.capture.effects.clear();
            }
            return;
        }
        let now: Duration = self.clock.now().into();
        let pending = std::mem::take(&mut self.capture.pending);
        for p in pending {
            let source = p.session.source();
            let Some(target) = target_of(self, &source) else {
                p.frame.fail(CaptureFailureReason::Stopped);
                continue;
            };
            // A screen held still for a screenshot is taken once its picture is.
            if self.capture_output(&target).as_ref() != Some(output) || self.freeze_pending(output) {
                self.capture.pending.push(p);
                continue;
            }
            let draw_cursor = p.session.draw_cursor();
            let result = match &target {
                Target::Output(_) => {
                    let elements: Vec<&OutputElements> = elements
                        .iter()
                        .filter(|e| draw_cursor || e.kind() != Kind::Cursor)
                        .collect();
                    let scale = output.current_scale().fractional_scale();
                    let size = self.capture_size(&target).unwrap_or_default();
                    let clear = Color32F::from(self.config.decoration.background.premultiplied());
                    let effects = self.capture.effects.entry(output.name()).or_default();
                    draw_into_buffer(renderer, &p.frame, size, scale, clear, &elements, effects)
                }
                Target::Window(id) => self.capture_window(renderer, *id, output, &p.frame),
            };
            match result {
                Ok(()) => p.frame.success(Transform::Normal, None, now),
                Err(err) => {
                    debug!("capture failed: {err}");
                    p.frame.fail(CaptureFailureReason::Unknown);
                }
            }
        }
    }

    fn capture_window(
        &self,
        renderer: &mut GlesRenderer,
        id: WindowId,
        output: &Output,
        frame: &Frame,
    ) -> anyhow::Result<()> {
        use smithay::backend::renderer::element::AsRenderElements;
        use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
        let mapped = self.window(id).ok_or_else(|| anyhow::anyhow!("window gone"))?;
        let scale = output.current_scale().fractional_scale();
        let geo = mapped.window.geometry();
        let loc = smithay::utils::Point::<i32, smithay::utils::Logical>::from((-geo.loc.x, -geo.loc.y))
            .to_f64()
            .to_physical_precise_round(scale);
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            mapped.window.render_elements(renderer, loc, smithay::utils::Scale::from(scale), 1.0);
        let elements: Vec<OutputElements> = surfaces.into_iter().map(OutputElements::Surface).collect();
        let refs: Vec<&OutputElements> = elements.iter().collect();
        let size = geo.size.to_f64().to_physical_precise_round(scale);
        draw_into_buffer(renderer, frame, size, scale, Color32F::TRANSPARENT, &refs, &mut HashMap::new())
    }
}

/// Draws `elements` (front to back) over `area`, bottom first, letting framebuffer effects (the
/// blur behind windows) copy what's under them before they draw, which smithay's
/// `draw_render_elements` doesn't; `effects` keeps what they made for the next capture.
pub(crate) fn draw_elements(
    frame: &mut GlesFrame<'_, '_>,
    scale: f64,
    elements: &[&OutputElements],
    area: Rectangle<i32, Physical>,
    effects: &mut HashMap<Id, UserDataMap>,
) -> Result<(), GlesError> {
    let mut seen = HashSet::new();
    for element in elements.iter().rev() {
        let geometry = element.geometry(Scale::from(scale));
        let Some(visible) = geometry.intersection(area) else { continue };
        let damage = [Rectangle::new(visible.loc - geometry.loc, visible.size)];
        if element.is_framebuffer_effect() {
            seen.insert(element.id().clone());
            let cache = effects.entry(element.id().clone()).or_default();
            element.capture_framebuffer(frame, element.src(), geometry, cache)?;
            element.draw(frame, element.src(), geometry, &damage, &[], Some(cache))?;
        } else {
            element.draw(frame, element.src(), geometry, &damage, &[], None)?;
        }
    }
    effects.retain(|id, _| seen.contains(id));
    Ok(())
}

fn draw_into_buffer(
    renderer: &mut GlesRenderer,
    frame: &Frame,
    size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    elements: &[&OutputElements],
    effects: &mut HashMap<Id, UserDataMap>,
) -> anyhow::Result<()> {
    let buffer = frame.buffer();
    let full = [Rectangle::from_size(size)];
    if let Ok(dmabuf) = get_dmabuf(&buffer) {
        let mut dmabuf = dmabuf.clone();
        let mut target = renderer.bind(&mut dmabuf)?;
        let mut f = renderer.render(&mut target, size, Transform::Normal)?;
        f.clear(clear, &full)?;
        draw_elements(&mut f, scale, elements, full[0], effects)?;
        f.finish()?.wait()?;
        return Ok(());
    }

    // shm: draw offscreen, read back, copy into the client's buffer.
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut texture: GlesTexture = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer_size)?;
    let mut target = renderer.bind(&mut texture)?;
    {
        let mut f = renderer.render(&mut target, size, Transform::Normal)?;
        f.clear(clear, &full)?;
        draw_elements(&mut f, scale, elements, full[0], effects)?;
        let _ = f.finish()?;
    }
    let mapping = renderer.copy_framebuffer(&target, Rectangle::from_size(buffer_size), Fourcc::Argb8888)?;
    let flipped = mapping.flipped();
    let pixels = renderer.map_texture(&mapping)?;
    let width = size.w as usize;
    let height = size.h as usize;
    with_buffer_contents_mut(&buffer, |ptr, len, data| -> anyhow::Result<()> {
        if !matches!(data.format, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888) {
            anyhow::bail!("unsupported shm format {:?}", data.format);
        }
        let stride = data.stride as usize;
        let offset = data.offset as usize;
        if offset + stride * height > len || pixels.len() < width * 4 * height {
            anyhow::bail!("buffer too small");
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(ptr.add(offset), stride * height) };
        for y in 0..height {
            let src_row = if flipped { y } else { height - 1 - y };
            let src = &pixels[src_row * width * 4..(src_row + 1) * width * 4];
            dst[y * stride..y * stride + width * 4].copy_from_slice(src);
        }
        Ok(())
    })??;
    Ok(())
}

impl ImageCaptureSourceHandler for State {
    fn source_destroyed(&mut self, _source: ImageCaptureSource) {}
}

impl OutputCaptureSourceHandler for State {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.oppas.output_capture_source_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ToplevelCaptureSourceHandler for State {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.oppas.toplevel_capture_source_state
    }

    fn toplevel_source_created(&mut self, source: ImageCaptureSource, toplevel: ForeignToplevelHandle) {
        source.user_data().insert_if_missing(|| toplevel);
    }
}

impl ImageCopyCaptureHandler for State {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.oppas.image_copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let lb = &self.oppas;
        let target = target_of(lb, source)?;
        let size = lb.capture_size(&target)?;
        Some(BufferConstraints {
            size: Size::from((size.w, size.h)),
            shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
            dma: lb.capture.dmabuf.clone(),
        })
    }

    fn new_session(&mut self, session: Session) {
        self.oppas.capture.sessions.push(session);
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        let lb = &mut self.oppas;
        let Some(target) = target_of(lb, &session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        };
        let Some(output) = lb.capture_output(&target) else {
            frame.fail(CaptureFailureReason::Unknown);
            return;
        };
        lb.capture.pending.push(PendingFrame { frame, session: session.clone() });
        lb.queue_redraw(&output);
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        self.oppas.capture.pending.retain(|p| p.frame != frame);
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.oppas.capture.sessions.retain(|s| s.as_ref() != session);
        self.oppas.capture.pending.retain(|p| p.session != session);
    }
}

/// Formats and node for dmabuf captures, from the renderer.
pub fn dmabuf_constraints(renderer: &GlesRenderer, node: smithay::backend::drm::DrmNode) -> DmabufConstraints {
    use std::collections::HashMap;
    let mut formats: HashMap<Fourcc, Vec<smithay::backend::allocator::Modifier>> = HashMap::new();
    for format in renderer.egl_context().dmabuf_render_formats().iter() {
        formats.entry(format.code).or_default().push(format.modifier);
    }
    DmabufConstraints { node, formats: formats.into_iter().collect() }
}
