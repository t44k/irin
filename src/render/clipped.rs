//! Window surfaces with rounded corners, or cut off at their tile: the surface is drawn through
//! a texture shader that masks everything outside the window's (rounded) geometry. What's
//! masked is removed from the opaque regions so damage tracking still culls correctly.

use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformValue};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Transform};

#[derive(Debug)]
pub struct ClippedSurfaceElement {
    inner: WaylandSurfaceRenderElement<GlesRenderer>,
    program: GlesTexProgram,
    /// Window geometry in output-local physical pixels.
    geometry: Rectangle<i32, Physical>,
    /// Logical corner radii: top-left, top-right, bottom-right, bottom-left.
    radii: [f64; 4],
    scale: f64,
}

impl ClippedSurfaceElement {
    pub fn new(
        inner: WaylandSurfaceRenderElement<GlesRenderer>,
        program: GlesTexProgram,
        geometry: Rectangle<i32, Physical>,
        radii: [f64; 4],
        scale: f64,
    ) -> Self {
        ClippedSurfaceElement { inner, program, geometry, radii, scale }
    }

    /// Whether this element reaches past the geometry or into a rounded corner (otherwise it can
    /// be drawn as is).
    pub fn needs_clipping(
        element: &WaylandSurfaceRenderElement<GlesRenderer>,
        geometry: Rectangle<i32, Physical>,
        radii: [f64; 4],
        scale: f64,
    ) -> bool {
        let elem = element.geometry(Scale::from(scale));
        !geometry.contains_rect(elem) || corners(geometry, radii, scale).into_iter().any(|corner| corner.overlaps(elem))
    }

    fn uniforms(&self, dst: Rectangle<i32, Physical>) -> Vec<Uniform<'static>> {
        // Maps the shader's texture coordinates (spanning `dst`) to normalised window geometry,
        // taken into the space `dst` is drawn in: the output's, unless the surface is drawn
        // rescaled (shrunk, for the blur behind special workspaces).
        let natural = self.inner.geometry(Scale::from(self.scale)).to_f64();
        let d = dst.to_f64();
        let kx = if natural.size.w > 0.0 { d.size.w / natural.size.w } else { 1.0 };
        let ky = if natural.size.h > 0.0 { d.size.h / natural.size.h } else { 1.0 };
        let clip = self.geometry.to_f64();
        let g = Rectangle::<f64, Physical>::new(
            (d.loc.x + (clip.loc.x - natural.loc.x) * kx, d.loc.y + (clip.loc.y - natural.loc.y) * ky).into(),
            (clip.size.w * kx, clip.size.h * ky).into(),
        );
        let sx = d.size.w / g.size.w;
        let sy = d.size.h / g.size.h;
        let tx = (d.loc.x - g.loc.x) / g.size.w;
        let ty = (d.loc.y - g.loc.y) / g.size.h;
        let matrix = [sx as f32, 0.0, 0.0, 0.0, sy as f32, 0.0, tx as f32, ty as f32, 1.0];
        // The corners keep their shape: radii are against the window's own size.
        let geo_size_logical = (clip.size.w / self.scale, clip.size.h / self.scale);
        vec![
            Uniform::new("input_to_geo", UniformValue::Matrix3x3 { matrices: vec![matrix], transpose: false }),
            Uniform::new("geo_size", UniformValue::_2f(geo_size_logical.0 as f32, geo_size_logical.1 as f32)),
            Uniform::new("radii", UniformValue::_4f(
                self.radii[0] as f32,
                self.radii[1] as f32,
                self.radii[2] as f32,
                self.radii[3] as f32,
            )),
            // Edges are smoothed over a pixel of what's drawn.
            Uniform::new("scale", UniformValue::_1f((self.scale * kx) as f32)),
        ]
    }
}

/// The squares of the rounded corners (empty ones are skipped).
fn corners(geometry: Rectangle<i32, Physical>, radii: [f64; 4], scale: f64) -> Vec<Rectangle<i32, Physical>> {
    let (x, y, w, h) = (geometry.loc.x, geometry.loc.y, geometry.size.w, geometry.size.h);
    let [tl, tr, br, bl] = radii.map(|r| (r * scale).ceil() as i32);
    [
        (tl, Rectangle::new((x, y).into(), (tl, tl).into())),
        (tr, Rectangle::new((x + w - tr, y).into(), (tr, tr).into())),
        (br, Rectangle::new((x + w - br, y + h - br).into(), (br, br).into())),
        (bl, Rectangle::new((x, y + h - bl).into(), (bl, bl).into())),
    ]
    .into_iter()
    .filter(|(r, _)| *r > 0)
    .map(|(_, rect)| rect)
    .collect()
}

impl Element for ClippedSurfaceElement {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn damage_since(&self, scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let elem_loc = self.inner.geometry(scale).loc;
        // The geometry and its corners relative to the element.
        let inside = Rectangle::new(self.geometry.loc - elem_loc, self.geometry.size);
        let cut: Vec<Rectangle<i32, Physical>> = corners(self.geometry, self.radii, self.scale)
            .into_iter()
            .map(|c| Rectangle::new(c.loc - elem_loc, c.size))
            .collect();
        self.inner
            .opaque_regions(scale)
            .iter()
            .filter_map(|region| region.intersection(inside))
            .flat_map(|region| region.subtract_rects(cut.iter().copied()))
            .collect()
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl RenderElement<GlesRenderer> for ClippedSurfaceElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.override_default_tex_program(self.program.clone(), self.uniforms(dst));
        let res = RenderElement::<GlesRenderer>::draw(&self.inner, frame, src, dst, damage, opaque_regions, cache);
        frame.clear_tex_program_override();
        res
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        // Clipped content can't be scanned out directly.
        let _ = renderer;
        None
    }
}
