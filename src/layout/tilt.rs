//! Cover-flow perspective: a plane rotated about its horizontal centre line, seen through a
//! pinhole at focal length `f` (in units of the plane height). The math matches hypr-stage's
//! tessellated mesh, but is inverted per pixel so the renderer and hit-testing need no mesh.
//!
//! Plane coordinates `(u, v)` span the window, `[0, 1]²`. Normalised coordinates `(nx, ny)`
//! span the bounding box of the projected trapezoid, also `[0, 1]²`.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    pub sin: f64,
    pub cos: f64,
    pub f: f64,
    pub sx_max: f64,
    pub sy_min: f64,
    pub sy_range: f64,
}

impl Tilt {
    pub fn new(tilt: f64, f: f64) -> Tilt {
        let (sin, cos) = tilt.sin_cos();
        // Half-width and y of a projected scanline; both are monotonic in `yl`, so the
        // extremes sit at the top and bottom edges.
        let row = |yl: f64| {
            let d = (1.0 - yl * sin / f).max(1e-3);
            (0.5 / d, yl * cos / d)
        };
        let (sx_top, sy_top) = row(-0.5);
        let (sx_bottom, sy_bottom) = row(0.5);
        Tilt {
            sin,
            cos,
            f,
            sx_max: sx_top.max(sx_bottom),
            sy_min: sy_top.min(sy_bottom),
            sy_range: (sy_top.max(sy_bottom) - sy_top.min(sy_bottom)).max(1e-6),
        }
    }

    pub fn forward(&self, u: f64, v: f64) -> (f64, f64) {
        let yl = v - 0.5;
        let d = (1.0 - yl * self.sin / self.f).max(1e-3);
        let sx = (u - 0.5) / d;
        let sy = yl * self.cos / d;
        (0.5 + sx / (2.0 * self.sx_max), (sy - self.sy_min) / self.sy_range)
    }

    /// Maps a point of the bounding box back onto the plane, or `None` outside the trapezoid.
    pub fn inverse(&self, nx: f64, ny: f64) -> Option<(f64, f64)> {
        let sy = self.sy_min + ny * self.sy_range;
        let yl = sy / (self.cos + sy * self.sin / self.f);
        let d = 1.0 - yl * self.sin / self.f;
        if d <= 0.0 {
            return None;
        }
        let u = (nx - 0.5) * 2.0 * self.sx_max * d + 0.5;
        let v = yl + 0.5;
        const EPS: f64 = 1e-9;
        ((-EPS..=1.0 + EPS).contains(&u) && (-EPS..=1.0 + EPS).contains(&v)).then_some((u, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_is_identity() {
        let t = Tilt::new(0.0, 4.0);
        for (u, v) in [(0.0, 0.0), (0.3, 0.7), (1.0, 1.0)] {
            let (nx, ny) = t.forward(u, v);
            assert!((nx - u).abs() < 1e-9 && (ny - v).abs() < 1e-9);
        }
    }

    #[test]
    fn inverse_round_trips() {
        for tilt in [-1.4, -0.7, -0.1, 0.2, 0.9, 1.43] {
            let t = Tilt::new(tilt, 4.0);
            for u in [0.0, 0.25, 0.5, 0.9, 1.0] {
                for v in [0.0, 0.1, 0.5, 0.8, 1.0] {
                    let (nx, ny) = t.forward(u, v);
                    assert!((0.0..=1.0 + 1e-9).contains(&nx) && (-1e-9..=1.0 + 1e-9).contains(&ny));
                    let (u2, v2) = t.inverse(nx, ny).expect("inside");
                    assert!((u - u2).abs() < 1e-6 && (v - v2).abs() < 1e-6, "tilt {tilt} u {u} v {v}");
                }
            }
        }
    }

    #[test]
    fn positive_tilt_is_wider_at_the_bottom() {
        let t = Tilt::new(1.0, 4.0);
        // The bottom corners reach the bounding box edge; the top ones are inset.
        assert!(t.forward(0.0, 1.0).0.abs() < 1e-9);
        assert!(t.forward(0.0, 0.0).0 > 0.01);
        // Outside the trapezoid near a top corner.
        assert!(t.inverse(0.001, 0.001).is_none());
        assert!(t.inverse(0.5, 0.5).is_some());
    }
}
