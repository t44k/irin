//! Window surfaces with rounded corners: the surface is drawn through a texture shader that
//! masks everything outside the window's rounded geometry. The corners are removed from the
//! opaque regions so damage tracking still culls correctly.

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
    radius: f64,
    scale: f64,
}

impl ClippedSurfaceElement {
    pub fn new(
        inner: WaylandSurfaceRenderElement<GlesRenderer>,
        program: GlesTexProgram,
        geometry: Rectangle<i32, Physical>,
        radius: f64,
        scale: f64,
    ) -> Self {
        ClippedSurfaceElement { inner, program, geometry, radius, scale }
    }

    /// Whether this element reaches into a rounded corner (otherwise it can be drawn as is).
    pub fn needs_clipping(
        element: &WaylandSurfaceRenderElement<GlesRenderer>,
        geometry: Rectangle<i32, Physical>,
        radius: f64,
        scale: f64,
    ) -> bool {
        let r = (radius * scale).ceil() as i32;
        if r <= 0 {
            return false;
        }
        let elem = element.geometry(Scale::from(scale));
        corners(geometry, r).into_iter().any(|corner| corner.overlaps(elem))
    }

    fn uniforms(&self, dst: Rectangle<i32, Physical>) -> Vec<Uniform<'static>> {
        // Maps the shader's texture coordinates (spanning `dst`) to normalised window geometry.
        let g = self.geometry.to_f64();
        let d = dst.to_f64();
        let sx = d.size.w / g.size.w;
        let sy = d.size.h / g.size.h;
        let tx = (d.loc.x - g.loc.x) / g.size.w;
        let ty = (d.loc.y - g.loc.y) / g.size.h;
        let matrix = [sx as f32, 0.0, 0.0, 0.0, sy as f32, 0.0, tx as f32, ty as f32, 1.0];
        let geo_size_logical = (g.size.w / self.scale, g.size.h / self.scale);
        vec![
            Uniform::new("input_to_geo", UniformValue::Matrix3x3 { matrices: vec![matrix], transpose: false }),
            Uniform::new("geo_size", UniformValue::_2f(geo_size_logical.0 as f32, geo_size_logical.1 as f32)),
            Uniform::new("radius", UniformValue::_1f(self.radius as f32)),
            Uniform::new("scale", UniformValue::_1f(self.scale as f32)),
        ]
    }
}

fn corners(geometry: Rectangle<i32, Physical>, r: i32) -> [Rectangle<i32, Physical>; 4] {
    let (x, y, w, h) = (geometry.loc.x, geometry.loc.y, geometry.size.w, geometry.size.h);
    [
        Rectangle::new((x, y).into(), (r, r).into()),
        Rectangle::new((x + w - r, y).into(), (r, r).into()),
        Rectangle::new((x, y + h - r).into(), (r, r).into()),
        Rectangle::new((x + w - r, y + h - r).into(), (r, r).into()),
    ]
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
        let r = (self.radius * self.scale).ceil() as i32;
        // Corners relative to the element.
        let cut: Vec<Rectangle<i32, Physical>> = corners(self.geometry, r)
            .into_iter()
            .map(|c| Rectangle::new(c.loc - elem_loc, c.size))
            .collect();
        self.inner
            .opaque_regions(scale)
            .iter()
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
