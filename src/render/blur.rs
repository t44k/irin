//! The blur behind a shown special workspace (the scratchpad). What's normally on screen (the
//! workspace with its strip, the bottom layers, the wallpaper) is drawn offscreen, spread with a
//! dual-Kawase blur (passes halving the size, then doubling it back) and shown as one texture.
//! It's redone only when something behind changed.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexture, Uniform, UniformValue, ffi};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer, Texture};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Size, Transform};

use super::OutputElements;
use super::shaders::Shaders;

/// How far each pass reaches, in pixels of the level it draws.
const OFFSET: f32 = 2.5;

/// One output's blur: the scene and the chain of ever smaller levels.
pub struct Blur {
    size: Size<i32, Physical>,
    passes: u32,
    scene: GlesTexture,
    tracker: OutputDamageTracker,
    /// Half the size, a quarter, …; the first holds the result.
    levels: Vec<GlesTexture>,
    /// The scene texture's age for the damage tracker: 0 until drawn once.
    age: usize,
    id: Id,
    commit: CommitCounter,
}

/// Lets `texture` be sampled smoothly from unit 1 (and unit 0 is left active).
unsafe fn bind_source(gl: &ffi::Gles2, texture: &GlesTexture) {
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

unsafe fn unbind_source(gl: &ffi::Gles2) {
    unsafe {
        gl.ActiveTexture(ffi::TEXTURE1);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
        gl.ActiveTexture(ffi::TEXTURE0);
    }
}

/// One blur pass: `src` drawn into all of `dst` through `program`.
fn pass(renderer: &mut GlesRenderer, program: &GlesPixelProgram, src: &GlesTexture, dst: &mut GlesTexture) -> Result<(), GlesError> {
    let size: Size<i32, Buffer> = dst.size();
    let physical: Size<i32, Physical> = Size::from((size.w, size.h));
    let area = Rectangle::from_size(physical);
    let mut target = renderer.bind(dst)?;
    let mut frame = renderer.render(&mut target, physical, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[area])?;
    frame.with_context(|gl| unsafe { bind_source(gl, src) })?;
    let uniforms = [
        Uniform::new("src_tex", UniformValue::_1i(1)),
        Uniform::new("halfpixel", UniformValue::_2f(0.5 / size.w as f32, 0.5 / size.h as f32)),
        Uniform::new("offset", UniformValue::_1f(OFFSET)),
    ];
    let drawn = frame.render_pixel_shader_to(program, Rectangle::from_size(size.to_f64()), area, size, Some(&[area]), 1.0, &uniforms);
    frame.with_context(|gl| unsafe { unbind_source(gl) })?;
    drawn?;
    let _ = frame.finish()?;
    Ok(())
}

impl Blur {
    pub fn new(renderer: &mut GlesRenderer, size: Size<i32, Physical>, scale: f64, passes: u32) -> Result<Blur, GlesError> {
        let buffer = |w: i32, h: i32| Size::<i32, Buffer>::from((w.max(1), h.max(1)));
        let scene = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer(size.w, size.h))?;
        let mut levels = Vec::new();
        for i in 1..=passes.max(1) {
            let (w, h) = (size.w >> i, size.h >> i);
            levels.push(Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer(w, h))?);
        }
        Ok(Blur {
            size,
            passes,
            scene,
            tracker: OutputDamageTracker::new(size, scale, Transform::Normal),
            levels,
            age: 0,
            id: Id::new(),
            commit: CommitCounter::default(),
        })
    }

    /// Made for this output size and strength.
    pub fn fits(&self, size: Size<i32, Physical>, passes: u32) -> bool {
        self.size == size && self.passes == passes
    }

    /// Draws `elements` (front to back) offscreen and blurs them, if anything changed.
    pub fn update(&mut self, renderer: &mut GlesRenderer, shaders: &Shaders, elements: &[OutputElements]) -> Result<(), GlesError> {
        let changed = {
            let mut target = renderer.bind(&mut self.scene)?;
            let result = self
                .tracker
                .render_output(renderer, &mut target, self.age, elements, Color32F::BLACK)
                .map_err(|err| match err {
                    smithay::backend::renderer::damage::Error::Rendering(err) => err,
                    smithay::backend::renderer::damage::Error::OutputNoMode(_) => GlesError::FramebufferBindingError,
                })?;
            result.damage.is_some()
        };
        self.age = 1;
        if !changed {
            return Ok(());
        }
        let scene = self.scene.clone();
        pass(renderer, &shaders.blur_down, &scene, &mut self.levels[0])?;
        for i in 1..self.levels.len() {
            let src = self.levels[i - 1].clone();
            pass(renderer, &shaders.blur_down, &src, &mut self.levels[i])?;
        }
        for i in (0..self.levels.len() - 1).rev() {
            let src = self.levels[i + 1].clone();
            pass(renderer, &shaders.blur_up, &src, &mut self.levels[i])?;
        }
        self.commit.increment();
        Ok(())
    }

    /// The blurred scene over the whole output, at `alpha`.
    pub fn element(&self, shaders: &Shaders, alpha: f32) -> BlurElement {
        BlurElement {
            id: self.id.clone(),
            commit: self.commit,
            texture: self.levels[0].clone(),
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
