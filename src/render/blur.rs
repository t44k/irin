//! The blur behind a shown special workspace (the scratchpad), all on the GPU. What's normally
//! on screen (the workspace with its strip, the bottom layers, the wallpaper) is drawn offscreen
//! at a fraction of the resolution (a quarter of the width for strong blurs, a half for light
//! ones: it's about to be smeared far below that anyway), spread with a dual-Kawase blur
//! (pixel-shader passes halving the size, then doubling it back) and shown as one texture,
//! stretched. It's redone only on frames where something behind changed.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexture, Uniform, UniformValue, ffi};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Bind, Color32F, Offscreen, Texture};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

use super::OutputElements;
use super::blur_gl::{self, BlurGl};
use super::shaders::Shaders;

/// How far each pass reaches, in pixels of the level it draws.
pub(super) const OFFSET: f32 = 2.5;

/// `LEBEDIA_BLUR_TIMING=<n>` logs how long the GPU spends on the blur, every `n` frames (it
/// waits for the GPU to finish each one, so it's for measuring only).
fn timing() -> Option<u32> {
    static EVERY: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| std::env::var("LEBEDIA_BLUR_TIMING").ok().map(|n| n.parse().unwrap_or(120).max(1)))
}

/// Blur work measured since the last report: frames redrawn, the time to issue their work
/// (CPU) and until the GPU had done it, and frames with nothing new behind.
#[derive(Default)]
struct Timing {
    redrawn: u32,
    issued: std::time::Duration,
    spent: std::time::Duration,
    skipped: u32,
}

/// How much smaller than the output the scene is drawn (as a power of two), for a blur of
/// `passes`: the scene must stay sharper than the blur's smallest level.
fn shrink(passes: u32) -> u32 {
    if passes >= 4 { 2 } else { 1 }
}

/// One output's blur: the scene and the chain of ever smaller levels.
pub struct Blur {
    size: Size<i32, Physical>,
    passes: u32,
    /// What's behind, at 1/2^shrink of the output's size.
    scene: GlesTexture,
    tracker: OutputDamageTracker,
    /// The result, as large as the scene.
    result: GlesTexture,
    /// Each half the one before, from half the scene's size down to 1/2^passes of the output's.
    levels: Vec<GlesTexture>,
    /// Framebuffers drawing into each level, then into the result.
    fbos: Vec<ffi::types::GLuint>,
    /// The scene texture's age for the damage tracker: 0 until drawn once.
    age: usize,
    id: Id,
    commit: CommitCounter,
    timing: Timing,
}

/// Lets `texture` be sampled smoothly from unit 1 (and unit 0 is left active).
pub(super) unsafe fn bind_source(gl: &ffi::Gles2, texture: &GlesTexture) {
    unsafe {
        gl.ActiveTexture(ffi::TEXTURE1);
        gl.BindTexture(ffi::TEXTURE_2D, texture.tex_id());
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE as i32);
        gl.ActiveTexture(ffi::TEXTURE0);
    }
}

pub(super) unsafe fn unbind_source(gl: &ffi::Gles2) {
    unsafe {
        gl.ActiveTexture(ffi::TEXTURE1);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
        gl.ActiveTexture(ffi::TEXTURE0);
    }
}

impl Blur {
    pub fn new(renderer: &mut GlesRenderer, size: Size<i32, Physical>, scale: f64, passes: u32) -> Result<Blur, GlesError> {
        let buffer = |w: i32, h: i32| Size::<i32, Buffer>::from((w.max(1), h.max(1)));
        let shrink = shrink(passes);
        let small = Size::<i32, Physical>::from(((size.w >> shrink).max(1), (size.h >> shrink).max(1)));
        let scene = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer(small.w, small.h))?;
        let result = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer(small.w, small.h))?;
        // The scene is the first halvings; the passes go on from it, down to 1/2^passes.
        let mut levels = Vec::new();
        for i in shrink + 1..=passes.max(shrink + 1) {
            let (w, h) = (size.w >> i, size.h >> i);
            levels.push(Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer(w, h))?);
        }
        let targets: Vec<ffi::types::GLuint> = levels.iter().chain([&result]).map(|t| t.tex_id()).collect();
        let scene_id = scene.tex_id();
        let fbos = renderer.with_context(|gl| unsafe {
            // The scene is only sampled; smithay draws it.
            gl.BindTexture(ffi::TEXTURE_2D, scene_id);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE as i32);
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            targets.iter().map(|&t| blur_gl::framebuffer(gl, t)).collect::<Option<Vec<_>>>()
        })?;
        let fbos = fbos.ok_or(GlesError::FramebufferBindingError)?;
        Ok(Blur {
            size,
            passes,
            scene,
            // Elements are made for the output (its scale), then shrunk to the scene.
            tracker: OutputDamageTracker::new(small, scale, Transform::Normal),
            result,
            fbos,
            levels,
            age: 0,
            id: Id::new(),
            commit: CommitCounter::default(),
            timing: Timing::default(),
        })
    }

    /// Made for this output size and strength.
    pub fn fits(&self, size: Size<i32, Physical>, passes: u32) -> bool {
        self.size == size && self.passes == passes
    }

    /// Lets go of the framebuffers (the textures go by themselves).
    pub fn destroy(self, renderer: &mut GlesRenderer) {
        let _ = renderer.with_context(|gl| unsafe { gl.DeleteFramebuffers(self.fbos.len() as i32, self.fbos.as_ptr()) });
    }

    /// Draws `elements` (front to back) offscreen and blurs them, if anything changed.
    pub fn update(&mut self, renderer: &mut GlesRenderer, elements: &[OutputElements]) -> Result<(), GlesError> {
        let started = timing().map(|every| {
            let _ = renderer.with_context(|gl| unsafe { gl.Finish() });
            (std::time::Instant::now(), every)
        });
        let changed = self.redraw(renderer, elements)?;
        if let Some((started, every)) = started {
            let issued = started.elapsed();
            let _ = renderer.with_context(|gl| unsafe { gl.Finish() });
            let t = &mut self.timing;
            if changed {
                t.redrawn += 1;
                t.issued += issued;
                t.spent += started.elapsed();
            } else {
                t.skipped += 1;
            }
            if t.redrawn + t.skipped >= every {
                let ms = |d: std::time::Duration| d.checked_div(t.redrawn.max(1)).unwrap_or_default().as_secs_f64() * 1000.0;
                tracing::info!(
                    "blur: {} redrawn ({:.2} ms each until done on the GPU, {:.2} ms of it issuing), {} unchanged, at {}×{}",
                    t.redrawn,
                    ms(t.spent),
                    ms(t.issued),
                    t.skipped,
                    self.size.w,
                    self.size.h
                );
                *t = Timing::default();
            }
        }
        Ok(())
    }

    /// Draws the scene offscreen and blurs it, if anything changed; says whether it did.
    fn redraw(&mut self, renderer: &mut GlesRenderer, elements: &[OutputElements]) -> Result<bool, GlesError> {
        let factor = 1.0 / f64::from(1u32 << shrink(self.passes));
        let shrunk: Vec<RescaleRenderElement<&OutputElements>> =
            elements.iter().map(|e| RescaleRenderElement::from_element(e, Point::from((0, 0)), Scale::from(factor))).collect();
        let changed = {
            let mut target = renderer.bind(&mut self.scene)?;
            let result = self
                .tracker
                .render_output(renderer, &mut target, self.age, &shrunk, Color32F::BLACK)
                .map_err(|err| match err {
                    smithay::backend::renderer::damage::Error::Rendering(err) => err,
                    smithay::backend::renderer::damage::Error::OutputNoMode(_) => GlesError::FramebufferBindingError,
                })?;
            result.damage.is_some()
        };
        self.age = 1;
        if !changed {
            return Ok(false);
        }
        // Down from the scene to the smallest level, then back up to the scene's size, in one go.
        let programs = BlurGl::get(renderer).ok_or(GlesError::FramebufferBindingError)?;
        let size = |t: &GlesTexture| (t.size().w, t.size().h);
        let levels: Vec<(ffi::types::GLuint, (i32, i32))> = self.levels.iter().map(|t| (t.tex_id(), size(t))).collect();
        let (scene, result) = (self.scene.tex_id(), size(&self.result));
        let fbos = &self.fbos;
        renderer.with_context(|gl| unsafe {
            let last = levels.len() - 1;
            programs.pass(gl, &programs.down, scene, fbos[0], levels[0].1, OFFSET);
            for i in 1..=last {
                programs.pass(gl, &programs.down, levels[i - 1].0, fbos[i], levels[i].1, OFFSET);
            }
            for i in (0..last).rev() {
                programs.pass(gl, &programs.up, levels[i + 1].0, fbos[i], levels[i].1, OFFSET);
            }
            programs.pass(gl, &programs.up, levels[0].0, fbos[last + 1], result, OFFSET);
            programs.done(gl);
        })?;
        self.commit.increment();
        Ok(true)
    }

    /// The blurred scene over the whole output, at `alpha`.
    pub fn element(&self, shaders: &Shaders, alpha: f32) -> BlurElement {
        BlurElement {
            id: self.id.clone(),
            commit: self.commit,
            texture: self.result.clone(),
            geometry: Rectangle::from_size(self.size),
            program: shaders.blur_show.clone(),
            alpha,
        }
    }
}

/// Shows a blurred scene, stretched over the output.
#[derive(Debug, Clone)]
pub struct BlurElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    geometry: Rectangle<i32, Physical>,
    program: GlesPixelProgram,
    alpha: f32,
}

impl Element for BlurElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(Size::from((f64::from(self.geometry.size.w), f64::from(self.geometry.size.h))))
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn damage_since(&self, _scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        if commit == Some(self.commit) {
            DamageSet::default()
        } else {
            DamageSet::from_slice(&[Rectangle::from_size(self.geometry.size)])
        }
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // Fully shown, nothing behind it needs drawing.
        if self.alpha >= 1.0 {
            OpaqueRegions::from_slice(&[Rectangle::from_size(self.geometry.size)])
        } else {
            OpaqueRegions::default()
        }
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for BlurElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.with_context(|gl| unsafe { bind_source(gl, &self.texture) })?;
        let size: Size<i32, Buffer> = Size::from((dst.size.w, dst.size.h));
        let uniforms = [Uniform::new("src_tex", UniformValue::_1i(1))];
        let drawn = frame.render_pixel_shader_to(&self.program, Rectangle::from_size(size.to_f64()), dst, size, Some(damage), self.alpha, &uniforms);
        frame.with_context(|gl| unsafe { unbind_source(gl) })?;
        drawn
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
