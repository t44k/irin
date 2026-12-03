//! ext-image-copy-capture: screenshots and screencasts of outputs and windows.
//!
//! Every capture session follows its target with a damage tracker of its own. A frame the
//! client asks for completes at the first render of the target's output that has something new
//! for it, with the damage since the frame before: a screencast of a still screen sends nothing
//! and costs nothing. The frame is drawn into the client's buffer from the elements that render
//! just used (a window's from its own surfaces), and handed over once the GPU is done with it,
//! without the compositor waiting for that.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use smithay::backend::allocator::{Buffer as _, Fourcc};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame as _, Offscreen, Renderer, TextureMapping};
use smithay::output::{Output, WeakOutput};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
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
use smithay::wayland::shm::{with_buffer_contents, with_buffer_contents_mut};
use tracing::{debug, warn};

use crate::input::{HitOwner, PointerHit};
use crate::render::OutputElements;
use crate::state::{Oppas, State};
use crate::wm::WindowId;

/// How long a captured window's new size has to hold before the stream is renegotiated (a
/// resize by dragging goes through many sizes).
const RESIZE_SETTLE: Duration = Duration::from_millis(150);
/// Past this many damage rectangles, their bounding box stands for them.
const MAX_DAMAGE_RECTS: usize = 32;

/// One capture session and what it has seen of its target.
pub struct CaptureSession {
    session: Session,
    /// The size and scale its buffer constraints promise.
    size: Size<i32, Physical>,
    scale: f64,
    /// What changed, against the elements as last seen.
    tracker: OutputDamageTracker,
    /// Damage since the last frame handed over; `None`: all of it (the first frame, or the
    /// first after a change of size).
    damage: Option<Vec<Rectangle<i32, Physical>>>,
    /// The frame the client asked for and hasn't got yet (the protocol allows one).
    pending: Option<Frame>,
    /// What framebuffer effects (the blur behind windows) keep between frames.
    effects: HashMap<Id, UserDataMap>,
    /// Since when a captured window's size differs from `size`.
    resize_since: Option<Instant>,
    last_time: Duration,
    frames: u64,
    /// An shm frame's offscreen picture, kept from frame to frame.
    shm_texture: Option<GlesTexture>,
}

impl CaptureSession {
    fn new(session: Session, size: Size<i32, Physical>, scale: f64) -> CaptureSession {
        CaptureSession {
            session,
            size,
            scale,
            tracker: OutputDamageTracker::new(size, scale, Transform::Normal),
            damage: None,
            pending: None,
            effects: HashMap::new(),
            resize_since: None,
            last_time: Duration::ZERO,
            frames: 0,
            shm_texture: None,
        }
    }

    /// Whether there's something new to hand over.
    fn dirty(&self) -> bool {
        self.damage.as_ref().is_none_or(|d| !d.is_empty())
    }

    /// Notes what changed in `view` since the tracker last looked.
    fn note_damage(&mut self, view: &[&OutputElements]) {
        let Ok((damage, _)) = self.tracker.damage_output(1, view) else { return };
        let damage = damage.cloned().unwrap_or_default();
        if let Some(acc) = self.damage.as_mut() {
            merge_damage(acc, &damage);
        }
    }

    /// New constraints after the target's size or scale changed: a frame asked for under the
    /// old ones can't be filled, and the next one is whole.
    fn renegotiate(&mut self, size: Size<i32, Physical>, scale: f64, dma: Option<DmabufConstraints>) {
        self.session.update_constraints(constraints(size, dma));
        if let Some(frame) = self.pending.take() {
            frame.fail(CaptureFailureReason::BufferConstraints);
        }
        self.size = size;
        self.scale = scale;
        self.tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        self.damage = None;
        self.resize_since = None;
        self.shm_texture = None;
        self.effects.clear();
    }
}

#[derive(Default)]
pub struct CaptureState {
    pub sessions: Vec<CaptureSession>,
    /// Render node and formats for dmabuf captures, set by the backend.
    pub dmabuf: Option<DmabufConstraints>,
    /// A wake-up is armed for a captured window's resize to settle.
    resize_timer: bool,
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

fn constraints(size: Size<i32, Physical>, dma: Option<DmabufConstraints>) -> BufferConstraints {
    BufferConstraints { size: Size::from((size.w, size.h)), shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888], dma }
}

/// Adds `new` to `acc`; past [`MAX_DAMAGE_RECTS`] they become their bounding box.
fn merge_damage(acc: &mut Vec<Rectangle<i32, Physical>>, new: &[Rectangle<i32, Physical>]) {
    acc.extend(new.iter().copied().filter(|r| !r.is_empty()));
    if acc.len() > MAX_DAMAGE_RECTS {
        let bounds = acc.iter().copied().reduce(|a, b| a.merge(b)).unwrap_or_default();
        *acc = vec![bounds];
    }
}

/// Damage in the buffer's coordinates (the capture isn't transformed), clipped to it. `None`
/// (all of it) when nothing is left.
fn buffer_damage(damage: &[Rectangle<i32, Physical>], size: Size<i32, Physical>) -> Option<Vec<Rectangle<i32, Buffer>>> {
    let area = Rectangle::from_size(size);
    let rects: Vec<Rectangle<i32, Buffer>> = damage
        .iter()
        .filter_map(|r| r.intersection(area))
        .map(|r| Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into()))
        .collect();
    (!rects.is_empty()).then_some(rects)
}

/// Where the cursor is in a capture of a window whose geometry starts at `window` on screen.
fn window_cursor_local(pointer: Point<f64, Logical>, window: Point<f64, Logical>) -> Point<f64, Logical> {
    pointer - window
}

/// A buffer's size in pixels.
fn buffer_size(buffer: &WlBuffer) -> Option<Size<i32, Physical>> {
    if let Ok(dmabuf) = get_dmabuf(buffer) {
        let size = dmabuf.size();
        return Some(Size::from((size.w, size.h)));
    }
    with_buffer_contents(buffer, |_, _, data| Size::from((data.width, data.height))).ok()
}

impl Oppas {
    /// The output whose renders fulfill captures of `target`: an output itself (even while
    /// it's off: frames wait for it to light up again); a window's workspace's output when that
    /// one's lit, else any lit one.
    fn capture_output(&self, target: &Target) -> Option<Output> {
        match target {
            Target::Output(output) => Some(output.clone()),
            Target::Window(id) => {
                let ws = self.window(*id)?.workspace;
                let home = self.workspace_output(ws);
                home.clone()
                    .filter(|o| self.output_lit(o))
                    .or_else(|| self.outputs.iter().map(|o| o.output.clone()).find(|o| self.output_lit(o)))
                    .or(home)
                    .or_else(|| self.active_output())
            }
        }
    }

    /// The pixel size and scale of a capture of `target`.
    fn capture_geometry(&self, target: &Target) -> Option<(Size<i32, Physical>, f64)> {
        match target {
            Target::Output(output) => {
                let mode = output.current_mode()?;
                Some((output.current_transform().transform_size(mode.size), output.current_scale().fractional_scale()))
            }
            Target::Window(id) => {
                let mapped = self.window(*id)?;
                let scale = self.capture_output(target)?.current_scale().fractional_scale();
                let size = mapped.window.geometry().size.to_f64().to_physical_precise_round(scale);
                (size.w > 0 && size.h > 0).then_some((size, scale))
            }
        }
    }

    /// The windows being captured.
    pub fn captured_windows(&self) -> HashSet<WindowId> {
        self.capture
            .sessions
            .iter()
            .filter_map(|s| match target_of(self, &s.session.source()) {
                Some(Target::Window(id)) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// The windows a capture waits for a frame of (none while locked: their frames wait).
    pub fn capture_pending_windows(&self) -> HashSet<WindowId> {
        if self.is_locked() {
            return HashSet::new();
        }
        self.capture
            .sessions
            .iter()
            .filter(|s| s.pending.is_some())
            .filter_map(|s| match target_of(self, &s.session.source()) {
                Some(Target::Window(id)) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// For a commit of `root`: the output to redraw because a capture waits for a frame of the
    /// window it belongs to (a window out of sight, which no render would draw otherwise).
    pub fn captured_window_output(&self, root: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) -> Option<Output> {
        let id = self.window_for_surface(root)?;
        if !self.capture_pending_windows().contains(&id) {
            return None;
        }
        self.capture_output(&Target::Window(id))
    }

    /// The output whose renders fill captures of window `id`.
    pub fn captured_window_output_of(&self, id: WindowId) -> Option<Output> {
        self.capture_output(&Target::Window(id))
    }

    /// Where the cursor goes in a capture of window `id`: when it's over the window, as drawn.
    fn cursor_over_window(&self, id: WindowId) -> Option<Point<f64, Logical>> {
        if !self.is_on_stage(id) {
            return None;
        }
        let pos = self.pointer_location();
        match self.hit_test(pos) {
            PointerHit::Surface { owner: HitOwner::Window(hit), .. } if hit == id => {}
            _ => return None,
        }
        Some(window_cursor_local(pos, self.placement(id)?.rect.loc))
    }

    /// A window's own picture for a capture: its surfaces and popups with its geometry's
    /// corner at (0, 0), and the cursor over it when asked for.
    fn window_capture_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        id: WindowId,
        scale: f64,
        draw_cursor: bool,
    ) -> Vec<OutputElements> {
        use smithay::backend::renderer::element::AsRenderElements;
        use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
        let mut out = Vec::new();
        if draw_cursor && let Some(local) = self.cursor_over_window(id) {
            self.cursor_elements_at(renderer, local, scale, &mut out);
        }
        let Some(mapped) = self.window(id) else { return out };
        let geo = mapped.window.geometry();
        let loc = Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_f64().to_physical_precise_round(scale);
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            mapped.window.render_elements(renderer, loc, Scale::from(scale), 1.0);
        out.extend(surfaces.into_iter().map(OutputElements::Surface));
        out
    }

    /// After `output` composed `elements` for presentation at `target`: notes what changed for
    /// each capture of it, and fills the frames that have something new.
    pub fn capture_after_render(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        elements: &[OutputElements],
        target: Duration,
    ) {
        // The share picker, open on another screen, shows a picture of this one.
        if self.share_picker_elsewhere(output) {
            let view: Vec<&OutputElements> = elements.iter().filter(|e| e.kind() != Kind::Cursor).collect();
            self.refresh_share_screen(renderer, output, &view);
        }
        if self.capture.sessions.is_empty() {
            return;
        }
        let mut sessions = std::mem::take(&mut self.capture.sessions);
        let locked = self.is_locked();
        // A screen held still for a screenshot is taken once its picture is.
        let frozen = self.freeze_pending(output);
        let background = Color32F::from(self.config.decoration.background.premultiplied());
        let loop_handle = self.loop_handle.clone();
        for s in &mut sessions {
            let Some(t) = target_of(self, &s.session.source()) else { continue };
            if self.capture_output(&t).as_ref() != Some(output) {
                continue;
            }
            let draw_cursor = s.session.draw_cursor();
            match t {
                Target::Output(_) => {
                    let view: Vec<&OutputElements> =
                        elements.iter().filter(|e| draw_cursor || e.kind() != Kind::Cursor).collect();
                    s.note_damage(&view);
                    if !frozen {
                        complete(&loop_handle, renderer, s, background, &view, target);
                    }
                }
                // While locked, a window's frames wait (the lock screen hides it).
                Target::Window(_) if locked => {}
                Target::Window(id) => {
                    let own = self.window_capture_elements(renderer, id, s.scale, draw_cursor);
                    let view: Vec<&OutputElements> = own.iter().collect();
                    s.note_damage(&view);
                    if !frozen {
                        complete(&loop_handle, renderer, s, Color32F::TRANSPARENT, &view, target);
                    }
                }
            }
        }
        self.capture.sessions = sessions;
    }

    /// Once per loop: sessions whose target went away stop; a change of size or scale is
    /// renegotiated (a window's once its new size settles).
    pub fn capture_refresh(&mut self) {
        if self.capture.sessions.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut settling = false;
        let dma = self.capture.dmabuf.clone();
        let mut sessions = std::mem::take(&mut self.capture.sessions);
        sessions.retain_mut(|s| {
            // Dropping the session tells the client it stopped.
            let Some(t) = target_of(self, &s.session.source()) else { return false };
            let Some((size, scale)) = self.capture_geometry(&t) else { return true };
            if size == s.size && scale == s.scale {
                s.resize_since = None;
                return true;
            }
            if matches!(t, Target::Window(_)) {
                let since = *s.resize_since.get_or_insert(now);
                if now.duration_since(since) < RESIZE_SETTLE {
                    settling = true;
                    return true;
                }
            }
            s.renegotiate(size, scale, dma.clone());
            true
        });
        self.capture.sessions = sessions;
        if settling && !self.capture.resize_timer {
            self.capture.resize_timer = true;
            // Just a wake-up: the next loop's refresh looks again.
            let _ = self.loop_handle.insert_source(Timer::from_duration(RESIZE_SETTLE), |_, _, state| {
                state.oppas.capture.resize_timer = false;
                TimeoutAction::Drop
            });
        }
    }

    /// The capture sessions, for `oppas msg captures`.
    pub fn capture_snapshot(&self) -> Value {
        let locked = self.is_locked();
        Value::Array(
            self.capture
                .sessions
                .iter()
                .map(|s| {
                    let target = target_of(self, &s.session.source());
                    let output = target.as_ref().and_then(|t| self.capture_output(t));
                    let (kind, id) = match &target {
                        Some(Target::Output(o)) => ("output", json!(o.name())),
                        Some(Target::Window(w)) => ("window", json!(w.0)),
                        None => ("gone", Value::Null),
                    };
                    let held = match (&target, &output) {
                        _ if s.pending.is_none() => None,
                        (Some(Target::Window(_)), _) if locked => Some("locked"),
                        (_, Some(o)) if self.freeze_pending(o) => Some("screenshot"),
                        (_, Some(o)) if !self.output_lit(o) => Some("output off"),
                        _ if !s.dirty() => Some("nothing new"),
                        _ => None,
                    };
                    json!({
                        "target": kind,
                        "id": id,
                        "output": output.map(|o| o.name()),
                        "size": [s.size.w, s.size.h],
                        "scale": s.scale,
                        "cursor": s.session.draw_cursor(),
                        "frames": s.frames,
                        "pending": s.pending.is_some(),
                        "held": held,
                    })
                })
                .collect(),
        )
    }
}

/// Fills `s`'s pending frame from `view` if there's something new for it.
fn complete(
    loop_handle: &LoopHandle<'static, State>,
    renderer: &mut GlesRenderer,
    s: &mut CaptureSession,
    clear: Color32F,
    view: &[&OutputElements],
    target: Duration,
) {
    if s.pending.is_none() || !s.dirty() {
        return;
    }
    let Some(frame) = s.pending.take() else { return };
    if buffer_size(&frame.buffer()).is_none_or(|b| b.w < s.size.w || b.h < s.size.h) {
        frame.fail(CaptureFailureReason::BufferConstraints);
        return;
    }
    let damage = s.damage.replace(Vec::new());
    let time = target.max(s.last_time + Duration::from_nanos(1));
    match draw_into_buffer(renderer, &frame, s.size, s.scale, clear, view, &mut s.effects, &mut s.shm_texture) {
        Ok(sync) => {
            s.last_time = time;
            s.frames += 1;
            let damage = damage.and_then(|d| buffer_damage(&d, s.size));
            complete_when_ready(loop_handle, frame, sync, damage, time);
        }
        Err(err) => {
            debug!("capture failed: {err}");
            s.damage = None;
            frame.fail(CaptureFailureReason::Unknown);
        }
    }
}

/// Hands `frame` over once the GPU finished drawing it: at once if it has, else when its fence
/// signals (the compositor goes on meanwhile), else after waiting for it.
fn complete_when_ready(
    loop_handle: &LoopHandle<'static, State>,
    frame: Frame,
    sync: SyncPoint,
    damage: Option<Vec<Rectangle<i32, Buffer>>>,
    time: Duration,
) {
    if sync.is_reached() {
        frame.success(Transform::Normal, damage, time);
        return;
    }
    if let Some(fence) = sync.export() {
        let mut parts = Some((frame, damage));
        let inserted = loop_handle.insert_source(Generic::new(fence, Interest::READ, Mode::OneShot), move |_, _, _| {
            if let Some((frame, damage)) = parts.take() {
                frame.success(Transform::Normal, damage, time);
            }
            Ok(PostAction::Remove)
        });
        if let Err(err) = inserted {
            // The frame went with the callback and fails as it's dropped.
            warn!("couldn't wait for a capture's fence: {err}");
        }
        return;
    }
    if let Err(err) = sync.wait() {
        debug!("waiting for a capture failed: {err:?}");
    }
    frame.success(Transform::Normal, damage, time);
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

/// Draws a capture into the frame's buffer. A dmabuf is drawn into directly and the returned
/// sync point says when the GPU is done; an shm buffer gets a copy read back (done when this
/// returns).
#[allow(clippy::too_many_arguments)]
fn draw_into_buffer(
    renderer: &mut GlesRenderer,
    frame: &Frame,
    size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    elements: &[&OutputElements],
    effects: &mut HashMap<Id, UserDataMap>,
    shm_texture: &mut Option<GlesTexture>,
) -> anyhow::Result<SyncPoint> {
    let buffer = frame.buffer();
    let full = [Rectangle::from_size(size)];
    if let Ok(dmabuf) = get_dmabuf(&buffer) {
        let mut dmabuf = dmabuf.clone();
        let mut target = renderer.bind(&mut dmabuf)?;
        let mut f = renderer.render(&mut target, size, Transform::Normal)?;
        f.clear(clear, &full)?;
        draw_elements(&mut f, scale, elements, full[0], effects)?;
        return Ok(f.finish()?);
    }

    // shm: draw offscreen, read back, copy into the client's buffer.
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut texture = match shm_texture.take() {
        Some(texture) if smithay::backend::renderer::Texture::size(&texture) == buffer_size => texture,
        _ => Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer_size)?,
    };
    {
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
    }
    *shm_texture = Some(texture);
    Ok(SyncPoint::signaled())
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
        let (size, _) = lb.capture_geometry(&target_of(lb, source)?)?;
        Some(constraints(size, lb.capture.dmabuf.clone()))
    }

    fn new_session(&mut self, session: Session) {
        let lb = &mut self.oppas;
        let geometry = target_of(lb, &session.source()).and_then(|t| lb.capture_geometry(&t));
        match geometry {
            Some((size, scale)) => lb.capture.sessions.push(CaptureSession::new(session, size, scale)),
            None => session.stop(),
        }
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        let lb = &mut self.oppas;
        let Some(index) = lb.capture.sessions.iter().position(|s| s.session == *session) else {
            frame.fail(CaptureFailureReason::Unknown);
            return;
        };
        let Some(target) = target_of(lb, &session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            lb.capture.sessions.remove(index);
            return;
        };
        let s = &mut lb.capture.sessions[index];
        let dirty = s.dirty();
        if let Some(old) = s.pending.replace(frame) {
            old.fail(CaptureFailureReason::Unknown);
        }
        let Some(output) = lb.capture_output(&target) else { return };
        // Something new already: the next render has it. Otherwise whatever changes next
        // brings a render that fills the frame.
        if dirty {
            lb.queue_redraw(&output);
        }
        // A window out of sight is asked for a new picture now.
        if let Target::Window(id) = target
            && !lb.is_on_stage(id)
            && let Some(mapped) = lb.window(id)
        {
            let now = lb.clock.now();
            mapped.window.send_frame(&output, now, None, |_, _| Some(output.clone()));
        }
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        for s in &mut self.oppas.capture.sessions {
            if s.pending.as_ref().is_some_and(|p| *p == frame) {
                s.pending = None;
            }
        }
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.oppas.capture.sessions.retain(|s| s.session != session);
    }
}

/// Formats and node for dmabuf captures, from the renderer.
pub fn dmabuf_constraints(renderer: &GlesRenderer, node: smithay::backend::drm::DrmNode) -> DmabufConstraints {
    let mut formats: HashMap<Fourcc, Vec<smithay::backend::allocator::Modifier>> = HashMap::new();
    for format in renderer.egl_context().dmabuf_render_formats().iter() {
        formats.entry(format.code).or_default().push(format.modifier);
    }
    DmabufConstraints { node, formats: formats.into_iter().collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn damage_adds_up_then_becomes_its_bounds() {
        let mut acc = vec![rect(0, 0, 10, 10)];
        merge_damage(&mut acc, &[rect(20, 20, 5, 5), rect(0, 0, 0, 0)]);
        assert_eq!(acc, vec![rect(0, 0, 10, 10), rect(20, 20, 5, 5)], "empty ones are left out");
        let many: Vec<_> = (0..40).map(|i| rect(i * 10, 0, 5, 5)).collect();
        merge_damage(&mut acc, &many);
        assert_eq!(acc, vec![rect(0, 0, 395, 25)]);
    }

    #[test]
    fn damage_in_the_buffer() {
        let size = Size::from((100, 50));
        let d = buffer_damage(&[rect(90, 40, 20, 20), rect(200, 0, 5, 5)], size).unwrap();
        assert_eq!(d, vec![Rectangle::<i32, Buffer>::new((90, 40).into(), (10, 10).into())]);
        assert_eq!(buffer_damage(&[rect(200, 0, 5, 5)], size), None, "nothing left: all of it");
    }

    #[test]
    fn the_cursor_in_a_window() {
        let p = window_cursor_local((150.0, 120.0).into(), (100.0, 100.0).into());
        assert_eq!(p, Point::from((50.0, 20.0)));
    }
}
