//! In-compositor UI drawn with cairo and pango: titlebars, rinimenu, the launcher and the lock
//! screen.
//!
//! Each piece draws into a [`UiBuffer`] at the output's physical resolution and is shown 1:1 by
//! a [`UiElement`], so text stays sharp at fractional scales. A buffer only redraws when the
//! key of its content changes, so a UI that doesn't change costs nothing per frame.

pub mod apps;
pub mod icons;
pub mod launcher;
pub mod lock;
pub mod logo;
pub mod media;
pub mod node;
pub mod procs;
pub mod sysinfo;
pub mod titlebar;

use std::hash::{DefaultHasher, Hash, Hasher};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Frame, ImportMem, Texture};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

use crate::config::Color;

/// A cairo-drawn texture that is redrawn only when its content key changes.
#[derive(Debug)]
pub struct UiBuffer {
    id: Id,
    commit: CommitCounter,
    key: Option<u64>,
    texture: Option<GlesTexture>,
}

impl Default for UiBuffer {
    fn default() -> Self {
        UiBuffer { id: Id::new(), commit: CommitCounter::default(), key: None, texture: None }
    }
}

impl UiBuffer {
    /// Makes the buffer show `key` at `size` physical pixels, calling `draw` to repaint it when
    /// either changed. `draw` gets a context in physical pixels.
    pub fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        key: u64,
        size: Size<i32, Physical>,
        draw: impl FnOnce(&cairo::Context),
    ) {
        let size = Size::<i32, Physical>::from((size.w.max(1), size.h.max(1)));
        let same_size = self.texture.as_ref().is_some_and(|t| t.size() == Size::from((size.w, size.h)));
        if self.key == Some(key) && same_size {
            return;
        }
        match paint(size, draw) {
            Ok(data) => {
                let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
                let texture = match self.texture.take() {
                    Some(texture) if same_size => renderer
                        .update_memory(&texture, &data, Rectangle::from_size(buffer_size))
                        .map(|()| texture),
                    _ => renderer.import_memory(&data, Fourcc::Argb8888, buffer_size, false),
                };
                match texture {
                    Ok(texture) => {
                        self.texture = Some(texture);
                        self.key = Some(key);
                        self.commit.increment();
                    }
                    Err(err) => tracing::warn!("ui upload failed: {err:?}"),
                }
            }
            Err(err) => tracing::warn!("ui drawing failed: {err:?}"),
        }
    }

    /// The buffer drawn with its top-left corner at `location` (output-local physical).
    pub fn element(&self, location: Point<i32, Physical>, alpha: f32) -> Option<UiElement> {
        let texture = self.texture.clone()?;
        let size = texture.size();
        Some(UiElement {
            id: self.id.clone(),
            commit: self.commit,
            geometry: Rectangle::new(location, (size.w, size.h).into()),
            texture,
            alpha,
            opaque: false,
        })
    }
}

fn paint(size: Size<i32, Physical>, draw: impl FnOnce(&cairo::Context)) -> anyhow::Result<Vec<u8>> {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size.w, size.h)?;
    {
        let cr = cairo::Context::new(&surface)?;
        draw(&cr);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let row = size.w as usize * 4;
    let data = surface.data()?;
    // Cairo pads rows to its stride; textures want them packed.
    Ok(if stride == row {
        data.to_vec()
    } else {
        data.chunks(stride).flat_map(|r| &r[..row]).copied().collect()
    })
}

/// A texture drawn 1:1 at a physical position.
#[derive(Debug, Clone)]
pub struct UiElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    geometry: Rectangle<i32, Physical>,
    alpha: f32,
    /// Fully opaque content (lets damage tracking skip what's below).
    opaque: bool,
}

impl UiElement {
    pub fn from_texture(
        id: Id,
        commit: CommitCounter,
        texture: GlesTexture,
        location: Point<i32, Physical>,
        alpha: f32,
        opaque: bool,
    ) -> UiElement {
        let size = texture.size();
        let geometry = Rectangle::new(location, (size.w, size.h).into());
        UiElement { id, commit, texture, geometry, alpha, opaque }
    }
}

impl Element for UiElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        let size = self.texture.size();
        Rectangle::from_size((f64::from(size.w), f64::from(size.h)).into())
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
        if self.opaque && self.alpha >= 1.0 {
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

impl RenderElement<GlesRenderer> for UiElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        Frame::render_texture_from_to(
            frame,
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// A content key from anything hashable.
pub fn key_of(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// The parts of `[ui]` that change how things are drawn besides colors (those are covered by
/// the theme's generation).
pub fn style_key(ui: &crate::config::UiConfig) -> u64 {
    key_of((&ui.font, &ui.icon_font, ui.radius.to_bits()))
}

pub fn set_color(cr: &cairo::Context, color: Color) {
    let [r, g, b, a] = color.0;
    cr.set_source_rgba(f64::from(r), f64::from(g), f64::from(b), f64::from(a));
}

/// A rectangle path with per-corner radii (top-left, top-right, bottom-right, bottom-left).
pub fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radii: [f64; 4]) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let max = (w.min(h) / 2.0).max(0.0);
    let [tl, tr, br, bl] = radii.map(|r| r.clamp(0.0, max));
    cr.new_sub_path();
    cr.arc(x + w - tr, y + tr, tr, -FRAC_PI_2, 0.0);
    cr.arc(x + w - br, y + h - br, br, 0.0, FRAC_PI_2);
    cr.arc(x + bl, y + h - bl, bl, FRAC_PI_2, PI);
    cr.arc(x + tl, y + tl, tl, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

/// An island growing out of the screen's edge on `side` (at `x` for the left, at `x + w` for
/// the right): flat against the edge, rounded by `radius` away from it, and where it meets the
/// edge a concave curve of `fillet` above and below, so the path reaches from `y - fillet` to
/// `y + h + fillet`. Left open (`closed` false), it leaves out the stretch along the edge: an
/// outline that doesn't run along the screen's edge.
pub fn edge_island(
    cr: &cairo::Context,
    side: crate::config::RailSide,
    (x, y, w, h): (f64, f64, f64, f64),
    radius: f64,
    fillet: f64,
    closed: bool,
) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let r = radius.clamp(0.0, (w.min(h) / 2.0).max(0.0));
    let f = fillet.clamp(0.0, (w - r).max(0.0));
    // Laid out for the left edge, mirrored for the right (the path keeps where it was put).
    let matrix = cr.matrix();
    if side == crate::config::RailSide::Right {
        cr.translate(2.0 * x + w, 0.0);
        cr.scale(-1.0, 1.0);
    }
    cr.new_sub_path();
    cr.move_to(x, y - f);
    cr.arc_negative(x + f, y - f, f, PI, FRAC_PI_2);
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc_negative(x + f, y + h + f, f, -FRAC_PI_2, -PI);
    if closed {
        cr.close_path();
    }
    cr.set_matrix(matrix);
}

/// A pango layout for `text` in `font`, ellipsized to `width` (cairo units) when given.
pub fn text_layout(cr: &cairo::Context, font: &str, text: &str, width: Option<f64>) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut options = cairo::FontOptions::new().ok();
    if let Some(options) = &mut options {
        options.set_antialias(cairo::Antialias::Gray);
        options.set_hint_style(cairo::HintStyle::Slight);
        pangocairo::functions::context_set_font_options(&layout.context(), Some(options));
        layout.context_changed();
    }
    layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
    layout.set_text(text);
    if let Some(width) = width {
        layout.set_width((width.max(0.0) * f64::from(pango::SCALE)) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
    }
    layout.set_single_paragraph_mode(true);
    layout
}

/// Logical size of a layout in cairo units.
pub fn layout_size(layout: &pango::Layout) -> (f64, f64) {
    let (_, logical) = layout.pixel_extents();
    (f64::from(logical.width()), f64::from(logical.height()))
}
