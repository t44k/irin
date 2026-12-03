//! Live window thumbnails, and the tilted planes they are drawn on.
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

use crate::layout::tilt::Tilt;

#[derive(Debug)]
pub struct Thumbnail {
    pub texture: GlesTexture,
    /// Window commit count the copy was made at.
    pub commits: u64,
    pub rendered_at: Duration,
    pub scale: f64,
    pub commit: CommitCounter,
}

/// Whether a window's copy should be made again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Due {
    /// None yet, another size, or the window drew since and the interval has passed.
    Now,
    /// The window drew since, but the last copy is too recent: in this long.
    Later(Duration),
    /// Nothing new.
    Fresh,
}

/// Whether the copy `thumbnail` of a window at `commits` should be re-rendered at `scale`, at
/// most every `interval`.
pub fn due(thumbnail: Option<&Thumbnail>, commits: u64, scale: f64, interval: Duration, now: Duration) -> Due {
    due_after(thumbnail.map(|t| (t.scale, t.commits, t.rendered_at)), commits, scale, interval, now)
}

/// `due` for a copy made at `(scale, commits, rendered_at)`.
fn due_after(last: Option<(f64, u64, Duration)>, commits: u64, scale: f64, interval: Duration, now: Duration) -> Due {
    match last {
        None => Due::Now,
        // Another size (a morph starting or ending): now.
        Some((s, _, _)) if (s - scale).abs() > 1e-6 => Due::Now,
        Some((_, c, _)) if c == commits => Due::Fresh,
        Some((_, _, at)) => {
            let since = now.saturating_sub(at);
            if since >= interval { Due::Now } else { Due::Later(interval - since) }
        }
    }
}

/// Makes `slot` a fresh copy of `window` at `scale` (reusing its texture when the size allows).
pub fn refresh(
    renderer: &mut GlesRenderer,
    slot: &mut Option<Thumbnail>,
    window: &Window,
    commits: u64,
    scale: f64,
    now: Duration,
) {
    let reuse = slot.as_ref().map(|t| t.texture.clone());
    match render_window(renderer, window, scale, reuse) {
        Ok(texture) => match slot {
            Some(t) => {
                t.texture = texture;
                t.commits = commits;
                t.rendered_at = now;
                t.scale = scale;
                t.commit.increment();
            }
            None => {
                *slot = Some(Thumbnail { texture, commits, rendered_at: now, scale, commit: CommitCounter::default() });
            }
        },
        Err(err) => tracing::debug!("thumbnail render failed: {err:?}"),
    }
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
    mipmap(renderer, &texture)?;
    Ok(texture)
}

/// Renders a whole output's `elements` (front to back, as composed for it) into a mipmapped
/// texture `size` big: the share picker's picture of a screen.
pub fn render_elements_copy(
    renderer: &mut GlesRenderer,
    elements: &[&super::OutputElements],
    size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    reuse: Option<GlesTexture>,
) -> Result<GlesTexture, GlesError> {
    let size = Size::from((size.w.max(1), size.h.max(1)));
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut texture = match reuse {
        Some(texture) if texture.size() == buffer_size => texture,
        _ => Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer_size)?,
    };
    {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        let full = Rectangle::from_size(size);
        frame.clear(clear, &[full])?;
        crate::capture::draw_elements(&mut frame, scale, elements, full, &mut std::collections::HashMap::new())?;
        let _ = frame.finish()?;
    }
    mipmap(renderer, &texture)?;
    Ok(texture)
}

/// Gives `texture` its mipmap chain, so a much smaller drawing of it is one smooth lookup.
fn mipmap(renderer: &mut GlesRenderer, texture: &GlesTexture) -> Result<(), GlesError> {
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
    Ok(())
}

/// What fills a plane: a window's offscreen copy, or a flat colour.
pub enum Fill<'a> {
    Texture(&'a Thumbnail),
    /// `plus` draws a "+" in the middle (empty strip slots).
    Plate { color: [f32; 4], plus: bool },
}

/// Draws part of a tilted plane in perspective: a window thumbnail, a set preview piece or a
/// slot plate, rounded and optionally outlined.
#[derive(Debug, Clone)]
pub struct ThumbnailElement {
    id: Id,
    commit: CommitCounter,
    texture: Option<GlesTexture>,
    /// Bounding box of the drawn part, output-local physical pixels.
    geometry: Rectangle<i32, Physical>,
    program: GlesPixelProgram,
    uniforms: Vec<Uniform<'static>>,
    alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneParams {
    /// Bounding box of the whole projected plane, global logical.
    pub plane: Rectangle<f64, Logical>,
    pub tilt: f64,
    pub focal: f64,
    /// The part of the plane to fill, normalised to the plane.
    pub sub: Rectangle<f64, Logical>,
    /// Corner radius of the filled part, logical.
    pub radius: f64,
    pub border_width: f64,
    pub border_color: [f32; 4],
    pub alpha: f32,
}

impl ThumbnailElement {
    pub fn new(
        id: Id,
        commit: CommitCounter,
        fill: Fill<'_>,
        program: GlesPixelProgram,
        params: &PlaneParams,
        output_loc: Point<f64, Logical>,
        scale: f64,
    ) -> ThumbnailElement {
        let t = Tilt::new(params.tilt, params.focal);
        let plane = params.plane;
        let sub = params.sub;
        // Only the projected bounding box of `sub` gets drawn.
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (u, v) in [
            (sub.loc.x, sub.loc.y),
            (sub.loc.x + sub.size.w, sub.loc.y),
            (sub.loc.x, sub.loc.y + sub.size.h),
            (sub.loc.x + sub.size.w, sub.loc.y + sub.size.h),
        ] {
            let (nx, ny) = t.forward(u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
            x0 = x0.min(nx);
            y0 = y0.min(ny);
            x1 = x1.max(nx);
            y1 = y1.max(ny);
        }
        let box_loc = (plane.loc - output_loc).to_physical(scale);
        let box_size = plane.size.to_physical(scale);
        let gx0 = (box_loc.x + x0.clamp(0.0, 1.0) * box_size.w).floor();
        let gy0 = (box_loc.y + y0.clamp(0.0, 1.0) * box_size.h).floor();
        let gx1 = (box_loc.x + x1.clamp(0.0, 1.0) * box_size.w).ceil();
        let gy1 = (box_loc.y + y1.clamp(0.0, 1.0) * box_size.h).ceil();
        let geometry = Rectangle::new(
            (gx0 as i32, gy0 as i32).into(),
            (((gx1 - gx0) as i32).max(1), ((gy1 - gy0) as i32).max(1)).into(),
        );
        let (bw, bh) = (box_size.w.max(1e-3), box_size.h.max(1e-3));
        let view = [
            (gx0 - box_loc.x) / bw,
            (gy0 - box_loc.y) / bh,
            f64::from(geometry.size.w) / bw,
            f64::from(geometry.size.h) / bh,
        ];
        // Upright, un-foreshortened plane size in physical pixels, for rounding and borders.
        let plane_size = (box_size.w, box_size.h / params.tilt.cos().max(1e-3));
        let (texture, mode, color) = match fill {
            Fill::Texture(thumbnail) => (Some(thumbnail.texture.clone()), 0.0, [0.0; 4]),
            Fill::Plate { color, plus } => (None, if plus { 2.0 } else { 1.0 }, color),
        };
        let f = |v: f64| UniformValue::_1f(v as f32);
        let v4 = |v: [f32; 4]| UniformValue::_4f(v[0], v[1], v[2], v[3]);
        let uniforms = vec![
            Uniform::new("tilt_sin", f(t.sin)),
            Uniform::new("tilt_cos", f(t.cos)),
            Uniform::new("focal", f(t.f)),
            Uniform::new("sx_max", f(t.sx_max)),
            Uniform::new("sy_min", f(t.sy_min)),
            Uniform::new("sy_range", f(t.sy_range)),
            Uniform::new("plane_size", UniformValue::_2f(plane_size.0 as f32, plane_size.1 as f32)),
            Uniform::new("view", v4(view.map(|v| v as f32))),
            Uniform::new("sub", v4([sub.loc.x, sub.loc.y, sub.size.w, sub.size.h].map(|v| v as f32))),
            Uniform::new("radius", f(params.radius * scale)),
            Uniform::new("border_width", f(params.border_width * scale)),
            Uniform::new("border_color", v4(params.border_color)),
            Uniform::new("fill_color", v4(color)),
            Uniform::new("mode", f(mode)),
            Uniform::new("flip_y", f(0.0)),
            Uniform::new("thumb_tex", UniformValue::_1i(1)),
        ];
        ThumbnailElement { id, commit, texture, geometry, program, uniforms, alpha: params.alpha }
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
        let tex_id = self.texture.as_ref().map_or(0, |t| t.tex_id());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_rules() {
        let ms = Duration::from_millis;
        let every = ms(33);
        assert_eq!(due(None, 0, 1.0, every, ms(0)), Due::Now);
        // Another size: now, drawn since or not.
        assert_eq!(due_after(Some((0.5, 5, ms(0))), 5, 1.0, every, ms(1)), Due::Now);
        // Nothing drawn since.
        assert_eq!(due_after(Some((1.0, 5, ms(0))), 5, 1.0, every, ms(100)), Due::Fresh);
        // Drawn since: once the interval has passed.
        assert_eq!(due_after(Some((1.0, 4, ms(0))), 5, 1.0, every, ms(10)), Due::Later(ms(23)));
        assert_eq!(due_after(Some((1.0, 4, ms(0))), 5, 1.0, every, ms(40)), Due::Now);
    }
}
