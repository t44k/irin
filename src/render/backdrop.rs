//! The blur behind translucent surfaces that ask for one (ext-background-effect, KDE blur: kitty's
//! `background_blur`), as a smithay framebuffer effect drawn just behind the surface. Whenever
//! what's under it changed, the damage tracker redraws that and has the element copy it from the
//! framebuffer, halved on the way (a GPU blit); the dual-Kawase passes of the special workspace
//! blur spread it, and the result is kept for the frames in between, so a translucent terminal
//! that only changes itself costs no blurring at all. Everything stays on the GPU. The strip's
//! empty slot gets the same blur behind its plate.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexture, Uniform, UniformValue};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet};
use smithay::backend::renderer::{Frame, FrameContext, Offscreen, Texture};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::with_states;

use super::blur::{OFFSET, bind_source, unbind_source};
use super::blur_gl::BlurGl;
use crate::protocols::background_blur::{BlurArea, blur_of};

/// Sets the blur's element ids apart from the surface's own.
const NAMESPACE: usize = 0xb1e5;

/// How a surface's blur was last cut out, kept with the surface: its commit moves when that
/// changes, so the damage tracker redraws it.
#[derive(Default)]
struct Shape {
    commit: CommitCounter,
    cut: (Vec<Rectangle<i32, Physical>>, [f32; 4], u32),
}

/// What a surface's blur keeps between copies, in the damage tracker's cache for the element.
struct Copy {
    /// The copy, at half the copied size, then each level half the one before; the passes end
    /// back in the first.
    levels: Vec<GlesTexture>,
    /// What `levels` were made for: the copied size and the passes.
    made_for: (Size<i32, Physical>, u32),
    /// Maps the element's texture coordinates to the copy's.
    map: [f32; 9],
}

type Cached = RefCell<Option<Copy>>;

impl Copy {
    fn new(renderer: &mut GlesRenderer, size: Size<i32, Physical>, passes: u32) -> Result<Copy, GlesError> {
        let mut levels = Vec::new();
        let (mut w, mut h) = (size.w, size.h);
        for _ in 0..passes.max(1) {
            (w, h) = ((w + 1) / 2, (h + 1) / 2);
            let size = Size::<i32, Buffer>::from((w.max(1), h.max(1)));
            levels.push(Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, size)?);
        }
        Ok(Copy { levels, made_for: (size, passes), map: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] })
    }
}

/// Where the transform takes a point of an area, as the rectangle mapping does it (smithay's
/// point and rectangle mappings disagree on the flipped quarter turns).
fn transform_point(transform: Transform, point: Point<f64, Physical>, area: Size<f64, Physical>) -> Point<f64, Physical> {
    transform.transform_rect_in(Rectangle::new(point, Size::from((0.0, 0.0))), &area).loc
}

/// The affine map (column-major) from the element's texture coordinates (0..1 across it, as
/// drawn) to the copy's: through the output's transform, the copy being of the part of
/// `fb_dst` inside the framebuffer.
fn copy_map(transform: Transform, fb_dst: Rectangle<i32, Physical>, copied: Rectangle<i32, Physical>) -> [f32; 9] {
    let unit = Size::from((1.0, 1.0));
    let o = transform_point(transform, Point::from((0.0, 0.0)), unit);
    let ex = transform_point(transform, Point::from((1.0, 0.0)), unit) - o;
    let ey = transform_point(transform, Point::from((0.0, 1.0)), unit) - o;
    let kx = f64::from(fb_dst.size.w) / f64::from(copied.size.w.max(1));
    let ky = f64::from(fb_dst.size.h) / f64::from(copied.size.h.max(1));
    let ox = f64::from(fb_dst.loc.x - copied.loc.x) / f64::from(copied.size.w.max(1));
    let oy = f64::from(fb_dst.loc.y - copied.loc.y) / f64::from(copied.size.h.max(1));
    [
        (kx * ex.x) as f32,
        (ky * ex.y) as f32,
        0.0,
        (kx * ey.x) as f32,
        (ky * ey.y) as f32,
        0.0,
        (kx * o.x + ox) as f32,
        (ky * o.y + oy) as f32,
        1.0,
    ]
}

fn scaled(rect: Rectangle<i32, Physical>, kx: f64, ky: f64) -> Rectangle<i32, Physical> {
    let x0 = (f64::from(rect.loc.x) * kx).floor() as i32;
    let y0 = (f64::from(rect.loc.y) * ky).floor() as i32;
    let x1 = (f64::from(rect.loc.x + rect.size.w) * kx).ceil() as i32;
    let y1 = (f64::from(rect.loc.y + rect.size.h) * ky).ceil() as i32;
    Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into())
}

/// What a blur needs from the renderer and the config.
#[derive(Clone)]
pub struct Blurring {
    pub gl: Rc<BlurGl>,
    pub program: GlesPixelProgram,
    /// Halvings, 1 to 8.
    pub passes: u32,
}

/// Where a surface is drawn, for its blur.
pub struct Placed {
    /// The surface's origin, output-local physical pixels.
    pub surface_loc: Point<i32, Physical>,
    /// What can be blurred: the window's geometry, or the whole surface.
    pub area: Rectangle<i32, Physical>,
    /// Corner radii in physical pixels: top-left, top-right, bottom-right, bottom-left.
    pub radii: [f32; 4],
    /// Shrunk or grown about a point (windows opening).
    pub zoom: Option<(Point<i32, Physical>, f64)>,
    pub alpha: f32,
}

impl Blurring {
    /// The blur behind `surface`, if it asked for one, cut to what it asked for and to `placed`.
    pub fn element(&self, surface: &WlSurface, placed: &Placed, scale: f64) -> Option<BackdropElement> {
        let wanted = blur_of(surface)?;
        let area = placed.area;
        let rects: Vec<Rectangle<i32, Physical>> = match wanted {
            BlurArea::Whole => vec![area],
            BlurArea::Rects(rects) => rects
                .iter()
                .map(|r| {
                    let r = r.to_f64().to_physical_precise_round(scale);
                    Rectangle::new(placed.surface_loc + r.loc, r.size)
                })
                .collect(),
        };
        // Relative to the area, inside it, without overlaps (each part is drawn once).
        let mut cut: Vec<Rectangle<i32, Physical>> = Vec::new();
        for rect in rects.into_iter().filter_map(|r| r.intersection(area)) {
            let parts = Rectangle::new(rect.loc - area.loc, rect.size).subtract_rects(cut.iter().copied());
            cut.extend(parts);
        }
        if cut.is_empty() {
            return None;
        }
        let (mut area, mut radii) = (area, placed.radii);
        if let Some((center, s)) = placed.zoom {
            let loc = center.to_f64() + (area.loc - center).to_f64().upscale(s);
            area = Rectangle::new(loc.to_i32_round(), area.size.to_f64().upscale(s).to_i32_round());
            cut = cut.into_iter().map(|r| scaled(r, s, s)).collect();
            radii = radii.map(|r| r * s as f32);
        }
        let commit = with_states(surface, |states| {
            states.data_map.insert_if_missing(|| RefCell::new(Shape::default()));
            let mut shape = states.data_map.get::<RefCell<Shape>>()?.borrow_mut();
            let now = (cut.clone(), radii, self.passes);
            if shape.cut != now {
                shape.cut = now;
                shape.commit.increment();
            }
            Some(shape.commit)
        })?;
        Some(self.area_element(Id::from_wayland_resource(surface).namespaced(NAMESPACE), commit, area, cut, radii, placed.alpha))
    }

    /// The blur behind something that isn't a surface (the strip's empty slot): `id` and
    /// `commit` are the caller's, and the commit must move whenever the rest does. `cut` is
    /// relative to `area`, without overlaps.
    pub fn area_element(
        &self,
        id: Id,
        commit: CommitCounter,
        area: Rectangle<i32, Physical>,
        cut: Vec<Rectangle<i32, Physical>>,
        radii: [f32; 4],
        alpha: f32,
    ) -> BackdropElement {
        BackdropElement {
            id,
            commit,
            geometry: area,
            cut,
            radii,
            notch: [0.0; 2],
            alpha,
            passes: self.passes,
            gl: self.gl.clone(),
            program: self.program.clone(),
        }
    }
}

/// A surface's blurred backdrop.
#[derive(Debug, Clone)]
pub struct BackdropElement {
    id: Id,
    commit: CommitCounter,
    /// Output-local physical pixels.
    geometry: Rectangle<i32, Physical>,
    /// The parts to show, relative to `geometry`, not overlapping.
    cut: Vec<Rectangle<i32, Physical>>,
    radii: [f32; 4],
    /// Growing out of the screen's edge: -1 the left, 1 the right, 0 not; and the radius of the
    /// concave curves where it meets the edge (physical px), `geometry` reaching that far above
    /// and below the body.
    notch: [f32; 2],
    alpha: f32,
    passes: u32,
    gl: Rc<BlurGl>,
    program: GlesPixelProgram,
}

impl BackdropElement {
    /// Cut as an island growing out of the screen's edge (`left` or right) rather than a rounded
    /// rectangle: the radii's edge side should be 0, and the area reach `fillet` (physical px)
    /// above and below the body, the cut leaving out what's beside the curves.
    pub fn with_notch(mut self, left: bool, fillet: f32) -> Self {
        self.notch = [if left { -1.0 } else { 1.0 }, fillet];
        self
    }
}

/// Says once that blurring failed, rather than every frame.
fn warn_once(what: &str, err: impl std::fmt::Debug) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!("blur behind windows: {what}: {err:?}");
    }
}

impl Element for BackdropElement {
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

    // No opaque regions: they would keep what's behind from being drawn for the copy.

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }

    fn is_framebuffer_effect(&self) -> bool {
        true
    }
}

impl RenderElement<GlesRenderer> for BackdropElement {
    fn capture_framebuffer(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), GlesError> {
        if !self.gl.blit {
            return Ok(());
        }
        // Into the framebuffer's own coordinates, keeping to what's in it.
        let transform = frame.transformation();
        let area = frame.output_size();
        let fb_dst = transform.transform_rect_in(dst, &area);
        let Some(copied) = fb_dst.intersection(Rectangle::from_size(transform.transform_size(area))) else {
            return Ok(());
        };
        cache.insert_if_missing(|| Cached::new(None));
        let Some(cell) = cache.get::<Cached>() else { return Ok(()) };
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|c| c.made_for != (copied.size, self.passes)) {
            *slot = None;
            // The guard puts the frame's target and state back when it goes.
            let mut guard = frame.renderer();
            match Copy::new(guard.as_mut(), copied.size, self.passes) {
                Ok(copy) => *slot = Some(copy),
                Err(err) => {
                    warn_once("no textures", err);
                    return Ok(());
                }
            }
        }
        let Some(copy) = slot.as_mut() else { return Ok(()) };
        copy.map = copy_map(transform, fb_dst, copied);
        let levels: Vec<(u32, (i32, i32))> = copy.levels.iter().map(|t| (t.tex_id(), (t.size().w, t.size().h))).collect();
        let gl = self.gl.clone();
        if let Err(err) = frame.with_context(|ctx| unsafe { gl.copy_and_blur(ctx, copied, &levels, OFFSET) })? {
            warn_once("copying failed", err);
            *slot = None;
        }
        Ok(())
    }

    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let Some(cell) = cache.and_then(|c| c.get::<Cached>()) else { return Ok(()) };
        let slot = cell.borrow();
        let Some(copy) = slot.as_ref() else { return Ok(()) };
        // Drawn shrunk too, inside the special workspace blur.
        let kx = f64::from(dst.size.w) / f64::from(self.geometry.size.w.max(1));
        let ky = f64::from(dst.size.h) / f64::from(self.geometry.size.h.max(1));
        let cut: Vec<Rectangle<i32, Physical>> = self.cut.iter().map(|r| scaled(*r, kx, ky)).collect();
        let damage: Vec<Rectangle<i32, Physical>> =
            damage.iter().flat_map(|d| cut.iter().filter_map(move |c| d.intersection(*c))).collect();
        if damage.is_empty() {
            return Ok(());
        }
        frame.with_context(|gl| unsafe { bind_source(gl, &copy.levels[0]) })?;
        let size: Size<i32, Buffer> = Size::from((dst.size.w, dst.size.h));
        let r = self.radii.map(|r| r * kx as f32);
        let uniforms = [
            Uniform::new("src_tex", UniformValue::_1i(1)),
            Uniform::new("blur_map", UniformValue::Matrix3x3 { matrices: vec![copy.map], transpose: false }),
            Uniform::new("radii", UniformValue::_4f(r[0], r[1], r[2], r[3])),
            Uniform::new("notch", UniformValue::_2f(self.notch[0], self.notch[1] * kx as f32)),
        ];
        let drawn = frame.render_pixel_shader_to(&self.program, Rectangle::from_size(size.to_f64()), dst, size, Some(&damage), self.alpha, &uniforms);
        frame.with_context(|gl| unsafe { unbind_source(gl) })?;
        drawn
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: [f32; 9], u: f32, v: f32) -> (f32, f32) {
        (m[0] * u + m[3] * v + m[6], m[1] * u + m[4] * v + m[7])
    }

    #[test]
    fn copy_map_follows_the_copy() {
        let dst = Rectangle::new((100, 50).into(), (200, 100).into());
        // All of it copied, upright: the identity.
        let m = copy_map(Transform::Normal, dst, dst);
        assert_eq!(apply(m, 0.25, 0.75), (0.25, 0.75));
        // Its left half off the output: the copy starts at its middle.
        let copied = Rectangle::new((200, 50).into(), (100, 100).into());
        let m = copy_map(Transform::Normal, dst, copied);
        assert_eq!(apply(m, 0.5, 0.0), (0.0, 0.0));
        assert_eq!(apply(m, 1.0, 1.0), (1.0, 1.0));
        // Upside down: the element's top left is the copy's bottom right.
        let m = copy_map(Transform::_180, dst, dst);
        assert_eq!(apply(m, 0.0, 0.0), (1.0, 1.0));
    }

    #[test]
    fn scaled_rects_cover_what_they_scale() {
        let r = Rectangle::<i32, Physical>::new((3, 5).into(), (7, 9).into());
        assert_eq!(scaled(r, 1.0, 1.0), r);
        assert_eq!(scaled(r, 0.5, 0.5), Rectangle::new((1, 2).into(), (4, 5).into()));
    }
}
