//! Live stage thumbnails.
//!
//! A thumbnail is an offscreen copy of the window's surface tree with a full mipmap chain, so the
//! heavy downscale is a single trilinear lookup. It is re-rendered only when the window committed
//! since the last copy, and at most `thumbnail_fps` times per second.

use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexture, Uniform, UniformValue, ffi,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions, draw_render_elements};
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer, Texture};
use smithay::desktop::Window;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::seat::WaylandFocus;

use crate::layout::stage::thumbnail_box;
use crate::layout::tilt::Tilt;

#[derive(Debug)]
pub struct Thumbnail {
    pub texture: GlesTexture,
    /// Window commit count the copy was made at.
    pub commits: u64,
    pub rendered_at: Duration,
    pub scale: f64,
    pub id: Id,
    pub commit: CommitCounter,
}

/// Renders `window` (without popups) into a mipmapped texture at `scale`.
pub fn render_window(
    renderer: &mut GlesRenderer,
    window: &Window,
    scale: f64,
    reuse: Option<GlesTexture>,
) -> Result<GlesTexture, GlesError> {
    let geo = window.geometry();
    let size: Size<i32, Physical> = geo.size.to_f64().to_physical_precise_round(scale);
    let size = Size::from((size.w.max(1), size.h.max(1)));
    let surface = window.wl_surface().ok_or(GlesError::FramebufferBindingError)?;
    let location: Point<i32, Physical> =
        Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_f64().to_physical_precise_round(scale);
    let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        render_elements_from_surface_tree(renderer, &surface, location, scale, 1.0, Kind::Unspecified);

    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut texture = match reuse {
        Some(texture) if texture.size() == buffer_size => texture,
        _ => Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer_size)?,
    };
    {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        let full = [Rectangle::from_size(size)];
        frame.clear(Color32F::TRANSPARENT, &full)?;
        draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &elements, &full)?;
        let _ = frame.finish()?;
    }
    let tex_id = texture.tex_id();
    renderer.with_context(|gl| unsafe {
        gl.BindTexture(ffi::TEXTURE_2D, tex_id);
        gl.GenerateMipmap(ffi::TEXTURE_2D);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR_MIPMAP_LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE as i32);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
    })?;
    Ok(texture)
}

/// Draws a thumbnail texture into a stage slot, tilted and rounded.
#[derive(Debug, Clone)]
pub struct ThumbnailElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    /// Bounding box of the projected quad, output-local physical pixels.
    geometry: Rectangle<i32, Physical>,
    program: GlesPixelProgram,
    uniforms: Vec<Uniform<'static>>,
    alpha: f32,
}

pub struct ThumbnailParams {
    pub slot: Rectangle<f64, Logical>,
    pub tilt: f64,
    pub focal: f64,
    pub window_size: Size<f64, Logical>,
    pub radius: f64,
    pub border_width: f64,
    pub border_color: [f32; 4],
    pub alpha: f32,
}

impl ThumbnailElement {
    pub fn new(
        thumbnail: &Thumbnail,
        program: GlesPixelProgram,
        params: &ThumbnailParams,
        output_loc: Point<f64, Logical>,
        scale: f64,
    ) -> ThumbnailElement {
        let quad = thumbnail_box(params.slot, params.tilt, params.window_size);
        let local = Rectangle::new(quad.loc - output_loc, quad.size);
        let geometry = local.to_physical_precise_round(scale);
        let t = Tilt::new(params.tilt, params.focal);
        // Plane (upright, un-foreshortened) size in physical pixels, for rounding and borders.
        let plane = Size::<f64, Physical>::from((
            quad.size.w * scale,
            quad.size.h * scale / params.tilt.cos().max(1e-3),
        ));
        let f = |v: f64| UniformValue::_1f(v as f32);
        let uniforms = vec![
            Uniform::new("tilt_sin", f(t.sin)),
            Uniform::new("tilt_cos", f(t.cos)),
            Uniform::new("focal", f(t.f)),
            Uniform::new("sx_max", f(t.sx_max)),
            Uniform::new("sy_min", f(t.sy_min)),
            Uniform::new("sy_range", f(t.sy_range)),
            Uniform::new("plane_size", UniformValue::_2f(plane.w as f32, plane.h as f32)),
            Uniform::new("radius", f(params.radius * scale)),
            Uniform::new("border_width", f(params.border_width * scale)),
            Uniform::new("border_color", UniformValue::_4f(
                params.border_color[0],
                params.border_color[1],
                params.border_color[2],
                params.border_color[3],
            )),
            Uniform::new("flip_y", f(0.0)),
            Uniform::new("thumb_tex", UniformValue::_1i(1)),
        ];
        ThumbnailElement {
            id: thumbnail.id.clone(),
            commit: thumbnail.commit,
            texture: thumbnail.texture.clone(),
            geometry,
            program,
            uniforms,
            alpha: params.alpha,
        }
    }

    /// The staged window's strip copy needs an id distinct from its main thumbnail.
    pub fn with_id(mut self, id: Id) -> Self {
        self.id = id;
        self
    }
}

impl Element for ThumbnailElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(Size::from((self.geometry.size.w as f64, self.geometry.size.h as f64)))
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn damage_since(&self, scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        if commit == Some(self.commit) {
            DamageSet::default()
        } else {
            DamageSet::from_slice(&[Rectangle::from_size(self.geometry(scale).size)])
        }
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for ThumbnailElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let tex_id = self.texture.tex_id();
        frame.with_context(|gl| unsafe {
            gl.ActiveTexture(ffi::TEXTURE1);
            gl.BindTexture(ffi::TEXTURE_2D, tex_id);
            gl.ActiveTexture(ffi::TEXTURE0);
        })?;
        let size: Size<i32, Buffer> = Size::from((dst.size.w, dst.size.h));
        let res = frame.render_pixel_shader_to(
            &self.program,
            Rectangle::from_size(size.to_f64()),
            dst,
            size,
            Some(damage),
            self.alpha,
            &self.uniforms,
        );
        frame.with_context(|gl| unsafe {
            gl.ActiveTexture(ffi::TEXTURE1);
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            gl.ActiveTexture(ffi::TEXTURE0);
        })?;
        res
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
