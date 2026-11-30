//! The oppas logo, drawn in a theme colour: `resources/logo/oppas-mark.png` is its shape, white
//! over transparency (`scripts/logo-assets.py` makes it from the light logo).

use std::cell::OnceCell;

use crate::config::Color;

const MARK: &[u8] = include_bytes!("../../resources/logo/oppas-mark.png");

thread_local! {
    /// The shape as an alpha-only surface, decoded once (cairo surfaces stay on their thread).
    static SHAPE: OnceCell<Option<cairo::ImageSurface>> = const { OnceCell::new() };
}

fn decode() -> Option<cairo::ImageSurface> {
    let image = image::load_from_memory_with_format(MARK, image::ImageFormat::Png).ok()?.to_rgba8();
    let (w, h) = image.dimensions();
    let mut surface = cairo::ImageSurface::create(cairo::Format::A8, w as i32, h as i32).ok()?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface.data().ok()?;
        for (y, row) in image.rows().enumerate() {
            for (x, pixel) in row.enumerate() {
                data[y * stride + x] = pixel[3];
            }
        }
    }
    Some(surface)
}

fn with_shape<T>(f: impl FnOnce(&cairo::ImageSurface) -> T) -> Option<T> {
    SHAPE.with(|cell| cell.get_or_init(decode).as_ref().map(f))
}

/// The logo's width over its height.
pub fn aspect() -> f64 {
    with_shape(|s| f64::from(s.width()) / f64::from(s.height().max(1))).unwrap_or(1.0)
}

/// Draws the logo `width` wide with its top left at `x`, `y`, in `color`.
pub fn draw(cr: &cairo::Context, x: f64, y: f64, width: f64, color: Color) {
    with_shape(|shape| {
        let scale = width / f64::from(shape.width().max(1));
        cr.save().ok();
        cr.translate(x, y);
        cr.scale(scale, scale);
        super::set_color(cr, color);
        let pattern = cairo::SurfacePattern::create(shape);
        pattern.set_filter(cairo::Filter::Good);
        let _ = cr.mask(&pattern);
        cr.restore().ok();
    });
}

/// The logo in `color`, centred in a transparent square of `size` px (for an image node).
pub fn square(size: u32, color: Color) -> Option<cairo::ImageSurface> {
    let size = size.max(1) as i32;
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        let side = f64::from(size);
        let aspect = aspect();
        let (w, h) = if aspect >= 1.0 { (side, side / aspect) } else { (side * aspect, side) };
        draw(&cr, (side - w) / 2.0, (side - h) / 2.0, w, color);
    }
    surface.flush();
    Some(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_decodes_and_draws() {
        let aspect = aspect();
        assert!(aspect > 1.0 && aspect < 1.5, "{aspect}");
        let mut surface = square(64, Color([1.0, 0.0, 0.0, 1.0])).unwrap();
        let data = surface.data().unwrap();
        // Some of it is drawn, in red, and the corners stay clear.
        assert!(data.chunks(4).any(|p| p[2] > 200 && p[3] > 200), "nothing drawn");
        assert_eq!(&data[0..4], &[0, 0, 0, 0]);
    }
}
