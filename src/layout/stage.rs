//! Strip geometry, ported from the hypr-stage Hyprland plugin (`~/.custom/hypr-stage/main.cpp`,
//! v0.4).
//!
//! The left column of the work area holds one slot per set: the staged set's slot is upright at
//! its natural height, and the others tilt further the farther they are from it (cover flow), so
//! that every slot always fits. The rest of the work area is the stage.

use smithay::utils::{Logical, Rectangle, Size};

use crate::config::StageConfig;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageParams {
    pub strip_width: f64,
    pub strip_margin: f64,
    pub thumb_spacing: f64,
    /// Radians.
    pub max_tilt: f64,
    /// The column's width in logical px, instead of `strip_width` of the work area (the compact
    /// rail).
    pub column: Option<f64>,
    /// Square slots (the compact rail's icon tiles) instead of the canvas's shape.
    pub square: bool,
    /// The margin on the column's screen-edge side, instead of `strip_margin` (the compact rail
    /// leaves that side to the outer gap).
    pub edge_margin: Option<f64>,
}

impl From<&StageConfig> for StageParams {
    fn from(config: &StageConfig) -> Self {
        StageParams {
            strip_width: config.strip_width,
            strip_margin: config.strip_margin,
            thumb_spacing: config.thumb_spacing,
            max_tilt: config.max_tilt.to_radians(),
            column: None,
            square: false,
            edge_margin: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    /// Bounding box of the (possibly tilted) slot.
    pub rect: Rectangle<f64, Logical>,
    pub tilt: f64,
    /// The empty board squeezed into a thin bar (the rail ran out of room).
    pub bar: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StripLayout {
    pub stage: Rectangle<f64, Logical>,
    /// The left column, below the reserved band.
    pub column: Rectangle<f64, Logical>,
    /// In strip order.
    pub slots: Vec<Slot>,
}

/// Stage and strip slots for `n` sets anchored on `current` (`stripLayout()` in main.cpp), with
/// the top `top_reserved` px of the column kept free (for oppmenu).
///
/// The anchor slot sits upright at its natural height. Slots further from it are tilted so that
/// their projected height is `natural·cos(θ)`, with `θ = min(k·d, max_tilt)` for distance `d`.
/// A binary search picks the smallest common growth rate `k` for which the whole stack fits; the
/// stack is then centred vertically in the column.
///
/// The first `pinned` slots (boards pinned to every workspace) sit upright at the top in their
/// natural height (shrunk together when they would take more than 60% of the column); the rest
/// fit below them as above. With `tail`, the last slot is the empty board: when the others
/// wouldn't fit upright, it gives way first and shrinks to a thin bar (unless it's current).
pub fn strip_layout(
    work: Rectangle<f64, Logical>,
    n: usize,
    current: usize,
    p: &StageParams,
    top_reserved: f64,
    pinned: usize,
    tail: bool,
) -> StripLayout {
    let n = n.max(1);
    let strip_w = p.column.unwrap_or_else(|| (work.size.w * p.strip_width).round()).min(work.size.w);
    let stage = Rectangle::new(
        (work.loc.x + strip_w, work.loc.y).into(),
        ((work.size.w - strip_w).max(1.0), work.size.h).into(),
    );
    let reserved = top_reserved.clamp(0.0, work.size.h * 0.5);
    let column = Rectangle::new(
        (work.loc.x, work.loc.y + reserved).into(),
        (strip_w, (work.size.h - reserved).max(1.0)).into(),
    );

    let edge = p.edge_margin.unwrap_or(p.strip_margin);
    let slot_w = (strip_w - edge - p.strip_margin).max(1.0);
    let natural_ideal = if p.square { slot_w } else { slot_w * stage.size.h / stage.size.w };
    let x = column.loc.x + edge;
    let pinned = pinned.min(n);
    let mut slots = Vec::with_capacity(n);
    let mut rest = column;
    if pinned > 0 {
        let share = (column.size.h - 2.0 * p.strip_margin).max(1.0) * 0.6;
        let h = natural_ideal.min((share - p.thumb_spacing * (pinned - 1) as f64) / pinned as f64).max(10.0);
        let mut y = column.loc.y + p.strip_margin;
        for _ in 0..pinned {
            slots.push(Slot { rect: Rectangle::new((x, y).into(), (slot_w, h).into()), tilt: 0.0, bar: false });
            y += h + p.thumb_spacing;
        }
        // The rest of the column: its first slot a gap below the last pinned one.
        let top = y - p.strip_margin;
        rest = Rectangle::new((column.loc.x, top).into(), (column.size.w, (column.loc.y + column.size.h - top).max(1.0)).into());
    }
    let rest_n = n.saturating_sub(pinned);
    let budget = (rest.size.h - 2.0 * p.strip_margin).max(1.0);
    let upright = rest_n as f64 * natural_ideal + rest_n.saturating_sub(1) as f64 * p.thumb_spacing;
    if tail && rest_n >= 2 && current < n - 1 && upright > budget {
        // The empty board as a thin bar at the bottom; the others share what's left.
        let bar_h = bar_height(natural_ideal);
        let above = Rectangle::new(rest.loc, (rest.size.w, (rest.size.h - bar_h - p.thumb_spacing).max(1.0)).into());
        let mut boards = stack(above, rest_n - 1, current.saturating_sub(pinned), p, x, slot_w, natural_ideal);
        let y = boards.iter().map(|s| s.rect.loc.y + s.rect.size.h).fold(above.loc.y + p.strip_margin, f64::max) + p.thumb_spacing;
        boards.push(Slot { rect: Rectangle::new((x, y).into(), (slot_w, bar_h).into()), tilt: 0.0, bar: true });
        slots.extend(boards);
    } else if rest_n > 0 {
        slots.extend(stack(rest, rest_n, current.saturating_sub(pinned), p, x, slot_w, natural_ideal));
    }
    StripLayout { stage, column, slots }
}

/// How tall the empty board's bar is: a third of a slot, between 18 and 32 px.
fn bar_height(natural: f64) -> f64 {
    (natural * 0.35).clamp(18.0, 32.0).min(natural)
}

/// `n` slots anchored on `current`, fitted into `column` with the cover-flow tilt and centred in
/// it.
fn stack(column: Rectangle<f64, Logical>, n: usize, current: usize, p: &StageParams, x: f64, slot_w: f64, natural_ideal: f64) -> Vec<Slot> {
    let budget = (column.size.h - 2.0 * p.strip_margin).max(1.0);

    // Cap the anchor height so the stack still fits with every other slot at max tilt.
    let cm = p.max_tilt.cos();
    let others = (n - 1) as f64;
    let fit_natural = (budget - others * p.thumb_spacing * cm) / (1.0 + others * cm);
    let natural = natural_ideal.min(fit_natural).max(10.0);

    let cur = current.min(n - 1);
    let above = cur;
    let below = n - 1 - cur;

    // Vertical usage for growth rate k: the anchor, plus each other slot's projected height and
    // its proportionally shrunk spacing.
    let usage = |k: f64| {
        let side = |count: usize| {
            (1..=count)
                .map(|d| (natural + p.thumb_spacing) * (k * d as f64).min(p.max_tilt).cos())
                .sum::<f64>()
        };
        natural + side(above) + side(below)
    };

    // usage(k) never increases with k; find the smallest k that fits.
    let mut k = 0.0;
    if usage(0.0) > budget {
        let (mut lo, mut hi) = (0.0, p.max_tilt);
        for _ in 0..24 {
            let mid = (lo + hi) / 2.0;
            if usage(mid) > budget {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        k = hi;
    }

    let mut slots = vec![
        Slot { rect: Rectangle::new((x, 0.0).into(), (slot_w, natural).into()), tilt: 0.0, bar: false };
        n
    ];

    // Upward from the anchor: positive tilt brings the inner (bottom) edge toward the viewer.
    let mut y_prev = 0.0;
    for d in 1..=above {
        let theta = (k * d as f64).min(p.max_tilt);
        let h = natural * theta.cos();
        let spacing = p.thumb_spacing * theta.cos();
        let y = y_prev - spacing - h;
        slots[cur - d] = Slot { rect: Rectangle::new((x, y).into(), (slot_w, h).into()), tilt: theta, bar: false };
        y_prev = y;
    }
    let top = y_prev;

    // Downward: negative tilt brings the inner (top) edge toward the viewer.
    y_prev = natural;
    for d in 1..=below {
        let theta = (k * d as f64).min(p.max_tilt);
        let h = natural * theta.cos();
        let spacing = p.thumb_spacing * theta.cos();
        let y = y_prev + spacing;
        slots[cur + d] = Slot { rect: Rectangle::new((x, y).into(), (slot_w, h).into()), tilt: -theta, bar: false };
        y_prev = y + h;
    }
    let bottom = y_prev;

    let shift = column.loc.y + (column.size.h - (bottom - top)) / 2.0 - top;
    for slot in &mut slots {
        slot.rect.loc.y += shift;
    }
    slots
}

/// Largest box with the aspect ratio of `size` centred in `slot` (`fitInto()` in main.cpp).
pub fn fit_into(slot: Rectangle<f64, Logical>, size: Size<f64, Logical>) -> Rectangle<f64, Logical> {
    if size.w <= 0.0 || size.h <= 0.0 {
        return slot;
    }
    let s = (slot.size.w / size.w).min(slot.size.h / size.h);
    let (w, h) = (size.w * s, size.h * s);
    Rectangle::new(
        (slot.loc.x + (slot.size.w - w) / 2.0, slot.loc.y + (slot.size.h - h) / 2.0).into(),
        (w, h).into(),
    )
}

/// The box a thumbnail plane is drawn in: `size` aspect-fit into the upright slot (`slot`
/// un-tilted), then foreshortened by the tilt and centred in the slot.
pub fn thumbnail_box(
    slot: Rectangle<f64, Logical>,
    tilt: f64,
    size: Size<f64, Logical>,
) -> Rectangle<f64, Logical> {
    let cos = tilt.cos().max(1e-3);
    let upright = Rectangle::new(slot.loc, (slot.size.w, slot.size.h / cos).into());
    let fitted = fit_into(upright, size);
    let h = fitted.size.h * cos;
    Rectangle::new(
        (fitted.loc.x, slot.loc.y + (slot.size.h - h) / 2.0).into(),
        (fitted.size.w, h).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> StageParams {
        (&StageConfig::default()).into()
    }

    fn work() -> Rectangle<f64, Logical> {
        Rectangle::new((0.0, 0.0).into(), (1728.0, 1080.0).into())
    }

    #[test]
    fn the_empty_board_gives_way_first() {
        let p = params();
        // Few boards: everything upright, the empty one full-sized.
        let layout = strip_layout(work(), 3, 0, &p, 72.0, 0, true);
        assert!(layout.slots.iter().all(|s| !s.bar && s.tilt == 0.0));
        // Crowded: the empty one is a thin bar at the bottom, untilted.
        let layout = strip_layout(work(), 6, 0, &p, 72.0, 0, true);
        let bar = layout.slots.last().unwrap();
        assert!(bar.bar && bar.tilt == 0.0);
        assert!(bar.rect.size.h <= 32.0);
        let above = &layout.slots[layout.slots.len() - 2];
        assert!(bar.rect.loc.y >= above.rect.loc.y + above.rect.size.h);
        assert!(bar.rect.loc.y + bar.rect.size.h <= 1080.0 - p.strip_margin + 1e-6);
        // The empty board up on the canvas stays a board.
        let layout = strip_layout(work(), 6, 5, &p, 72.0, 0, true);
        assert!(!layout.slots[5].bar);
    }

    #[test]
    fn pinned_boards_stay_upright_on_top() {
        let p = params();
        let layout = strip_layout(work(), 12, 6, &p, 72.0, 2, false);
        assert_eq!(layout.slots.len(), 12);
        assert_eq!((layout.slots[0].tilt, layout.slots[1].tilt), (0.0, 0.0));
        assert_eq!(layout.slots[0].rect.loc.y, 72.0 + p.strip_margin);
        assert_eq!(layout.slots[1].rect.loc.y, layout.slots[0].rect.loc.y + layout.slots[0].rect.size.h + p.thumb_spacing);
        // The others fit below them, tilting as they must.
        let below = layout.slots[1].rect.loc.y + layout.slots[1].rect.size.h;
        for slot in &layout.slots[2..] {
            assert!(slot.rect.loc.y >= below + p.thumb_spacing - 1e-6);
            assert!(slot.rect.loc.y + slot.rect.size.h <= 1080.0 - p.strip_margin + 1e-6);
        }
        assert_eq!(layout.slots[6].tilt, 0.0, "the current board is upright");
        assert!(layout.slots[11].tilt > 0.0 || layout.slots[11].tilt < 0.0);
    }

    #[test]
    fn one_set_still_gets_a_strip() {
        let layout = strip_layout(work(), 1, 0, &params(), 0.0, 0, false);
        assert_eq!(layout.slots.len(), 1);
        assert_eq!(layout.stage.loc.x, (1728.0f64 * 0.18).round());
        assert_eq!(layout.slots[0].tilt, 0.0);
    }

    #[test]
    fn the_reserved_band_stays_free() {
        let p = params();
        let layout = strip_layout(work(), 12, 3, &p, 90.0, 0, false);
        assert_eq!(layout.column.loc.y, 90.0);
        assert_eq!(layout.stage.loc.y, 0.0, "the stage keeps the full height");
        for slot in &layout.slots {
            assert!(slot.rect.loc.y >= 90.0 + p.strip_margin - 1e-6);
        }
    }

    #[test]
    fn stack_always_fits_and_is_centred() {
        let p = params();
        let w = work();
        for n in 1..=40 {
            for current in [0, n / 2, n - 1] {
                let layout = strip_layout(w, n, current, &p, 72.0, 0, false);
                let col = layout.column;
                assert_eq!(layout.slots.len(), n);
                let top = layout.slots.iter().map(|s| s.rect.loc.y).fold(f64::MAX, f64::min);
                let bottom = layout.slots.iter().map(|s| s.rect.loc.y + s.rect.size.h).fold(f64::MIN, f64::max);
                assert!(top >= col.loc.y + p.strip_margin - 1e-6, "n={n} cur={current} top={top}");
                assert!(bottom <= col.loc.y + col.size.h - p.strip_margin + 1e-6, "n={n} cur={current}");
                assert!(((top + bottom) / 2.0 - (col.loc.y + col.size.h / 2.0)).abs() < 1e-6);
                for pair in layout.slots.windows(2) {
                    assert!(pair[0].rect.loc.y + pair[0].rect.size.h <= pair[1].rect.loc.y + 1e-6);
                }
            }
        }
    }

    #[test]
    fn anchor_is_upright_and_tilt_grows_with_distance() {
        let p = params();
        let layout = strip_layout(work(), 12, 5, &p, 0.0, 0, false);
        assert_eq!(layout.slots[5].tilt, 0.0);
        for d in 1..=5 {
            let above = layout.slots[5 - d].tilt;
            assert!(above > 0.0 && above <= p.max_tilt + 1e-9);
            if d > 1 {
                assert!(above >= layout.slots[6 - d].tilt - 1e-12);
            }
        }
        for d in 1..=6 {
            let below = layout.slots[5 + d].tilt;
            assert!(below < 0.0 && -below <= p.max_tilt + 1e-9);
        }
    }

    #[test]
    fn few_sets_stay_upright_with_the_stage_aspect() {
        let layout = strip_layout(work(), 3, 1, &params(), 0.0, 0, false);
        assert!(layout.slots.iter().all(|s| s.tilt == 0.0));
        let s = layout.slots[1].rect;
        let stage_ratio = layout.stage.size.w / layout.stage.size.h;
        assert!((s.size.w / s.size.h - stage_ratio).abs() < 1e-9);
    }

    #[test]
    fn thumbnail_box_keeps_aspect() {
        let slot = Rectangle::new((14.0, 100.0).into(), (283.0, 100.0).into());
        let b = thumbnail_box(slot, 0.0, Size::from((1400.0, 1000.0)));
        assert!((b.size.w / b.size.h - 1.4).abs() < 1e-9);
        assert!(b.size.h <= slot.size.h + 1e-9);
    }
}
