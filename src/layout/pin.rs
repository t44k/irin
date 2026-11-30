//! Pinned tiles: windows shown in every set of a workspace. Each gets a band along an edge of the
//! stage that the sets leave free, and keeps its own size inside it as far as it can; the sets tile
//! the rest, which stays a rectangle, so any tiling works unchanged and nothing overlaps.

use smithay::utils::Rectangle;

use super::tiling::Rect;
use crate::config::action::Direction;
use crate::wm::WindowId;

/// A band is at least this share of the stage across, and at most `MAX_SHARE` of what's left
/// (unless the app needs more).
const MIN_SHARE: f64 = 0.15;
const MAX_SHARE: f64 = 0.5;
/// What a band may never take of what's left, the app's needs or not, should the stage shrink.
const MAX_TAKEN: f64 = 0.75;
/// Edges this share of the stage further than the nearest one count as near too.
const NEAR: f64 = 0.1;
/// How much thinner a top or bottom band must be than a left or right one to be chosen.
const ACROSS_BIAS: f64 = 1.25;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinnedTile {
    pub id: WindowId,
    /// The stage edge its band runs along.
    pub side: Direction,
    /// The band's width across: the window's width for a left or right band, its height for a top
    /// or bottom one.
    pub thickness: f64,
    /// The window's size along the band.
    pub length: f64,
    /// Where it sits along the band: 0 at the start (top or left), 1 at the end.
    pub offset: f64,
}

/// An app's size limits (0: none).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SizeHints {
    pub min: (f64, f64),
    pub max: (f64, f64),
}

fn across(side: Direction) -> bool {
    matches!(side, Direction::Left | Direction::Right)
}

/// `value` within the app's `min` and `max` (0: none) on one axis.
fn hinted(value: f64, min: f64, max: f64) -> f64 {
    let value = if max > 0.0 { value.min(max) } else { value };
    value.max(min)
}

/// The band for a window at `rect` in `area` (what the sets have now): along the edge it's
/// nearest to, as wide as the window is across that edge and as long as it is along it, as far as
/// `area` and the app allow.
pub fn dock(id: WindowId, rect: Rect, area: Rect, hints: SizeHints) -> PinnedTile {
    let right = area.loc.x + area.size.w;
    let bottom = area.loc.y + area.size.h;
    let distances = [
        (Direction::Left, rect.loc.x - area.loc.x),
        (Direction::Right, right - (rect.loc.x + rect.size.w)),
        (Direction::Up, rect.loc.y - area.loc.y),
        (Direction::Down, bottom - (rect.loc.y + rect.size.h)),
    ];
    let nearest = distances.iter().map(|(_, d)| d.max(0.0)).fold(f64::INFINITY, f64::min);
    // Of the edges it's near (a tile touches several, a corner window two), the one it makes the
    // thinnest band against; screens being wide, top and bottom only when clearly thinner.
    let near = nearest + NEAR * area.size.w.min(area.size.h);
    let share = |side: Direction| {
        if across(side) { rect.size.w / area.size.w.max(1.0) } else { rect.size.h / area.size.h.max(1.0) * ACROSS_BIAS }
    };
    let side = distances
        .iter()
        .filter(|(_, d)| d.max(0.0) <= near)
        .map(|(side, _)| *side)
        .min_by(|a, b| share(*a).total_cmp(&share(*b)))
        .unwrap_or(Direction::Right);
    dock_to(id, rect, area, hints, side)
}

/// `dock`, onto a given side.
pub fn dock_to(id: WindowId, rect: Rect, area: Rect, hints: SizeHints, side: Direction) -> PinnedTile {
    let (size_across, size_along, area_along, start, pos) = if across(side) {
        (rect.size.w, rect.size.h, area.size.h, area.loc.y, rect.loc.y)
    } else {
        (rect.size.h, rect.size.w, area.size.w, area.loc.x, rect.loc.x)
    };
    let (lo, hi) = thickness_limits(side, area, hints);
    let (min_along, max_along) = along_hints(side, hints);
    let thickness = size_across.clamp(lo, hi);
    let length = hinted(size_along, min_along, max_along).min(area_along);
    let slack = area_along - length;
    let offset = if slack > 0.5 { ((pos - start) / slack).clamp(0.0, 1.0) } else { 0.0 };
    PinnedTile { id, side, thickness, length, offset }
}

pub fn opposite(side: Direction) -> Direction {
    match side {
        Direction::Left => Direction::Right,
        Direction::Right => Direction::Left,
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
    }
}

/// How wide a band on `side` of `area` may be: a share of it, within the app's limits.
fn thickness_limits(side: Direction, area: Rect, hints: SizeHints) -> (f64, f64) {
    let (room, min, max) = if across(side) {
        (area.size.w, hints.min.0, hints.max.0)
    } else {
        (area.size.h, hints.min.1, hints.max.1)
    };
    let lo = (room * MIN_SHARE).max(min);
    let hi = if max > 0.0 { (room * MAX_SHARE).min(max) } else { room * MAX_SHARE };
    (lo, hi.max(lo))
}

/// The app's limits along a band on `side`.
fn along_hints(side: Direction, hints: SizeHints) -> (f64, f64) {
    if across(side) { (hints.min.1, hints.max.1) } else { (hints.min.0, hints.max.0) }
}

/// The band's length: all of `area` along its side.
pub fn band_length(side: Direction, area: Rect) -> f64 {
    if across(side) { area.size.h } else { area.size.w }
}

/// The area the band of `pins[index]` is taken from: what the bands before it left.
pub fn area_before(stage: Rect, pins: &[PinnedTile], index: usize, gap: f64) -> Rect {
    carve(stage, &pins[..index.min(pins.len())], gap).0
}

/// Moves a band's inner edge `delta` toward `dir`, as a split line moves: toward the band's side
/// it narrows, away from it it widens, within the limits. False when `dir` runs along the band
/// or nothing changes.
pub fn push_edge(pin: &mut PinnedTile, dir: Direction, delta: f64, area: Rect, hints: SizeHints) -> bool {
    if across(pin.side) != across(dir) {
        return false;
    }
    let (lo, hi) = thickness_limits(pin.side, area, hints);
    let grown = if dir == pin.side { pin.thickness - delta } else { pin.thickness + delta };
    let thickness = grown.clamp(lo, hi);
    let changed = (thickness - pin.thickness).abs() > 0.01;
    pin.thickness = thickness;
    changed
}

/// Resizes the window along its band the way a tile resizes: the edge facing `dir` moves `delta`
/// that way, or the other edge when that one is at the end of the band. False when `dir` runs
/// across the band or nothing changes.
pub fn resize_along(pin: &mut PinnedTile, dir: Direction, delta: f64, band: f64, hints: SizeHints) -> bool {
    if across(pin.side) == across(dir) {
        return false;
    }
    let (min, max) = along_hints(pin.side, hints);
    let min = min.max(band * MIN_SHARE).min(band);
    let length = pin.length.min(band);
    let start = pin.offset * (band - length);
    let end = start + length;
    let toward_end = matches!(dir, Direction::Right | Direction::Down);
    // The edge that moves, and whether it's the end one.
    let moves_end = if toward_end { end < band - 0.5 } else { start <= 0.5 };
    let (start, end) = if moves_end { (start, (end + if toward_end { delta } else { -delta }).min(band)) } else {
        ((start + if toward_end { delta } else { -delta }).max(0.0), end)
    };
    let new_length = hinted(end - start, min, max).clamp(min, band);
    let start = if moves_end { start } else { end - new_length };
    let slack = band - new_length;
    let offset = if slack > 0.5 { (start / slack).clamp(0.0, 1.0) } else { 0.0 };
    let changed = (new_length - pin.length).abs() > 0.01 || (offset - pin.offset).abs() > 1e-4;
    pin.length = new_length;
    pin.offset = offset;
    changed
}

/// Where `move <dir>` takes a pinned tile showing at `window` in `area` (what its band is taken
/// from): across to the other side keeps its size; along the band it slides to the end, and from
/// there onto that side.
pub fn moved(pin: PinnedTile, dir: Direction, window: Rect, area: Rect, hints: SizeHints) -> Option<PinnedTile> {
    if dir == pin.side {
        return None;
    }
    if dir == opposite(pin.side) {
        return Some(PinnedTile { side: dir, ..pin });
    }
    let end = if matches!(dir, Direction::Right | Direction::Down) { 1.0 } else { 0.0 };
    if band_length(pin.side, area) - pin.length > 0.5 && (pin.offset - end).abs() > 1e-4 {
        return Some(PinnedTile { offset: end, ..pin });
    }
    Some(dock_to(pin.id, window, area, hints, dir))
}

/// Takes the pinned tiles' bands off `stage`, in order, each from what the ones before left.
/// Returns the rectangle left for the sets and each pinned window's rectangle in its band.
pub fn carve(stage: Rect, pins: &[PinnedTile], gap: f64) -> (Rect, Vec<(WindowId, Rect)>) {
    let mut rest = stage;
    let mut windows = Vec::with_capacity(pins.len());
    for pin in pins {
        let room = if across(pin.side) { rest.size.w } else { rest.size.h };
        let thickness = pin.thickness.min(room * MAX_TAKEN).max(1.0);
        let taken = (thickness + gap).min(room);
        let band = match pin.side {
            Direction::Left => {
                let band = Rectangle::new(rest.loc, (thickness, rest.size.h).into());
                rest.loc.x += taken;
                rest.size.w -= taken;
                band
            }
            Direction::Right => {
                rest.size.w -= taken;
                Rectangle::new((rest.loc.x + rest.size.w + taken - thickness, rest.loc.y).into(), (thickness, rest.size.h).into())
            }
            Direction::Up => {
                let band = Rectangle::new(rest.loc, (rest.size.w, thickness).into());
                rest.loc.y += taken;
                rest.size.h -= taken;
                band
            }
            Direction::Down => {
                rest.size.h -= taken;
                Rectangle::new((rest.loc.x, rest.loc.y + rest.size.h + taken - thickness).into(), (rest.size.w, thickness).into())
            }
        };
        // The window keeps its length, where it was along the band.
        let window = if across(pin.side) {
            let length = pin.length.min(band.size.h);
            let y = band.loc.y + pin.offset * (band.size.h - length);
            Rectangle::new((band.loc.x, y).into(), (band.size.w, length).into())
        } else {
            let length = pin.length.min(band.size.w);
            let x = band.loc.x + pin.offset * (band.size.w - length);
            Rectangle::new((x, band.loc.y).into(), (length, band.size.h).into())
        };
        windows.push((pin.id, window));
    }
    (rest, windows)
}

/// `rect` cut back so it stays clear of the bands of `pins` (as `carve` lays them out on
/// `stage`): a maximized window beside pinned ones.
pub fn clear_of(rect: Rect, stage: Rect, pins: &[PinnedTile], gap: f64) -> Rect {
    let (rest, _) = carve(stage, pins, gap);
    let mut out = rect;
    let (left, top) = (rest.loc.x.max(out.loc.x), rest.loc.y.max(out.loc.y));
    let right = (rest.loc.x + rest.size.w).min(out.loc.x + out.size.w);
    let bottom = (rest.loc.y + rest.size.h).min(out.loc.y + out.size.h);
    // Only the sides that have a band move in; the others keep `rect`'s reach (past the stage).
    let has = |side: Direction| pins.iter().any(|p| p.side == side);
    if has(Direction::Left) {
        out.size.w -= left - out.loc.x;
        out.loc.x = left;
    }
    if has(Direction::Up) {
        out.size.h -= top - out.loc.y;
        out.loc.y = top;
    }
    if has(Direction::Right) {
        out.size.w = right - out.loc.x;
    }
    if has(Direction::Down) {
        out.size.h = bottom - out.loc.y;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    const STAGE: (f64, f64, f64, f64) = (300.0, 0.0, 1400.0, 1000.0);

    fn stage() -> Rect {
        rect(STAGE.0, STAGE.1, STAGE.2, STAGE.3)
    }

    #[test]
    fn docks_to_the_nearest_edge_keeping_its_size() {
        // The top right tile of a dwindle split: right, as wide and as tall as it is.
        let pin = dock(WindowId(1), rect(1000.0, 0.0, 700.0, 500.0), stage(), SizeHints::default());
        assert_eq!((pin.side, pin.thickness, pin.length, pin.offset), (Direction::Right, 700.0, 500.0, 0.0));
        // A wide window along the bottom: a bottom band.
        let pin = dock(WindowId(1), rect(300.0, 800.0, 1400.0, 200.0), stage(), SizeHints::default());
        assert_eq!((pin.side, pin.thickness, pin.length), (Direction::Down, 200.0, 1400.0));
        // A small one in the bottom left corner: a left band (thinner than a bottom one), the
        // window at its bottom.
        let pin = dock(WindowId(1), rect(320.0, 700.0, 300.0, 300.0), stage(), SizeHints::default());
        assert_eq!((pin.side, pin.thickness, pin.offset), (Direction::Left, 300.0, 1.0));
        // A quarter in the bottom right corner (dwindle's third window): right, not bottom, though
        // a bottom band would be a hair thinner.
        let pin = dock(WindowId(1), rect(1004.0, 536.0, 696.0, 464.0), stage(), SizeHints::default());
        assert_eq!((pin.side, pin.offset), (Direction::Right, 1.0));
        // A wide, short one along the top: a top band.
        let pin = dock(WindowId(1), rect(500.0, 0.0, 1200.0, 400.0), stage(), SizeHints::default());
        assert_eq!((pin.side, pin.thickness), (Direction::Up, 400.0));
    }

    #[test]
    fn band_width_stays_within_limits() {
        let thin = dock(WindowId(1), rect(1650.0, 0.0, 50.0, 1000.0), stage(), SizeHints::default());
        assert_eq!(thin.thickness, 1400.0 * MIN_SHARE);
        let wide = dock(WindowId(1), rect(500.0, 0.0, 1200.0, 1000.0), stage(), SizeHints::default());
        assert_eq!((wide.side, wide.thickness), (Direction::Right, 700.0));
        // The app's own limits win, and its maximum height keeps it short.
        let hints = SizeHints { min: (360.0, 0.0), max: (0.0, 600.0) };
        let calc = dock(WindowId(1), rect(1650.0, 0.0, 50.0, 1000.0), stage(), hints);
        assert_eq!((calc.thickness, calc.length), (360.0, 600.0));
    }

    #[test]
    fn carving_leaves_a_rectangle_and_keeps_the_length() {
        let pin = PinnedTile { id: WindowId(1), side: Direction::Right, thickness: 400.0, length: 500.0, offset: 1.0 };
        let (rest, windows) = carve(stage(), &[pin], 10.0);
        assert_eq!(rest, rect(300.0, 0.0, 990.0, 1000.0));
        assert_eq!(windows, vec![(WindowId(1), rect(1300.0, 500.0, 400.0, 500.0))]);
        // A second one goes into what's left; neither overlaps the rest.
        let top = PinnedTile { id: WindowId(2), side: Direction::Up, thickness: 200.0, length: 2000.0, offset: 0.0 };
        let (rest, windows) = carve(stage(), &[pin, top], 10.0);
        assert_eq!(rest, rect(300.0, 210.0, 990.0, 790.0));
        assert_eq!(windows[1], (WindowId(2), rect(300.0, 0.0, 990.0, 200.0)));
        assert!(windows.iter().all(|(_, w)| !w.overlaps(rest)));
    }

    #[test]
    fn an_apps_minimum_beats_the_share() {
        // Taller than half the stage at least: the band is as tall as that.
        let hints = SizeHints { min: (0.0, 616.0), max: (0.0, 0.0) };
        let pin = dock_to(WindowId(1), rect(1300.0, 0.0, 400.0, 900.0), stage(), hints, Direction::Up);
        assert_eq!(pin.thickness, 616.0);
        let (rest, windows) = carve(stage(), &[pin], 0.0);
        assert_eq!((rest.size.h, windows[0].1.size.h), (384.0, 616.0));
    }

    #[test]
    fn bands_never_take_everything() {
        let pins: Vec<PinnedTile> = (0..4)
            .map(|i| PinnedTile { id: WindowId(i), side: Direction::Left, thickness: 5000.0, length: 1.0, offset: 0.0 })
            .collect();
        let (rest, _) = carve(stage(), &pins, 0.0);
        assert!(rest.size.w > 0.0 && rest.size.w < 1400.0 / 8.0);
    }

    fn right(thickness: f64, length: f64, offset: f64) -> PinnedTile {
        PinnedTile { id: WindowId(1), side: Direction::Right, thickness, length, offset }
    }

    #[test]
    fn the_inner_edge_moves_like_a_split_line() {
        let hints = SizeHints::default();
        let mut pin = right(400.0, 500.0, 0.0);
        // Away from its side it widens, toward it it narrows; up and down aren't across it.
        assert!(push_edge(&mut pin, Direction::Left, 40.0, stage(), hints));
        assert_eq!(pin.thickness, 440.0);
        assert!(push_edge(&mut pin, Direction::Right, 100.0, stage(), hints));
        assert_eq!(pin.thickness, 340.0);
        assert!(!push_edge(&mut pin, Direction::Up, 40.0, stage(), hints));
        // Within a share of the stage.
        push_edge(&mut pin, Direction::Left, 5000.0, stage(), hints);
        assert_eq!(pin.thickness, 700.0);
        assert!(!push_edge(&mut pin, Direction::Left, 10.0, stage(), hints), "already as wide as it gets");
    }

    #[test]
    fn along_the_band_it_resizes_like_a_tile() {
        let hints = SizeHints::default();
        // At the top of a 1000 long band: down grows the bottom edge, up (the top being at the
        // end of the band) pulls the bottom edge up.
        let mut pin = right(400.0, 500.0, 0.0);
        assert!(resize_along(&mut pin, Direction::Down, 100.0, 1000.0, hints));
        assert_eq!((pin.length, pin.offset), (600.0, 0.0));
        assert!(resize_along(&mut pin, Direction::Up, 200.0, 1000.0, hints));
        assert_eq!((pin.length, pin.offset), (400.0, 0.0));
        // At the bottom: up grows the top edge, keeping the bottom where it is.
        let mut pin = right(400.0, 500.0, 1.0);
        assert!(resize_along(&mut pin, Direction::Up, 100.0, 1000.0, hints));
        assert_eq!((pin.length, pin.offset), (600.0, 1.0));
        assert!(!resize_along(&mut pin, Direction::Left, 100.0, 1000.0, hints));
    }

    #[test]
    fn moving_goes_across_or_along_then_onto_the_next_side() {
        let hints = SizeHints::default();
        let window = rect(1300.0, 0.0, 400.0, 500.0);
        let pin = right(400.0, 500.0, 0.0);
        assert_eq!(moved(pin, Direction::Right, window, stage(), hints), None);
        assert_eq!(moved(pin, Direction::Left, window, stage(), hints), Some(PinnedTile { side: Direction::Left, ..pin }));
        // Down the band to its end first.
        assert_eq!(moved(pin, Direction::Down, window, stage(), hints), Some(right(400.0, 500.0, 1.0)));
        // Already at the top: onto the top edge, as tall as it is and as wide, at the right.
        let top = moved(pin, Direction::Up, window, stage(), hints).unwrap();
        assert_eq!((top.side, top.thickness, top.length, top.offset), (Direction::Up, 500.0, 400.0, 1.0));
    }

    #[test]
    fn maximized_windows_stay_clear_of_the_bands() {
        let pin = PinnedTile { id: WindowId(1), side: Direction::Right, thickness: 400.0, length: 500.0, offset: 0.0 };
        let work = rect(0.0, 0.0, 1700.0, 1000.0);
        assert_eq!(clear_of(work, stage(), &[pin], 10.0), rect(0.0, 0.0, 1290.0, 1000.0));
        assert_eq!(clear_of(work, stage(), &[], 10.0), work);
    }
}
