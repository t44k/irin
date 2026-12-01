//! Expanding a tile over its neighbours (`expand <dir>`), as geometry: the layout is a
//! partition of the tiling area into cells (tiles and empty space), and the tile's cover grows
//! a step at a time, an edge at a time.
//!
//! A step pushes the cover's edge over the neighbours that way by the nearest one's extent in
//! that direction. A neighbour reaching past the cover's span loses the part under it (it's
//! cut); one that would be covered whole keeps half instead (the cover goes halfway). Tiles
//! never vanish or end up other than rectangles, and empty space is simply taken.
//!
//! Where the cover can't grow that way (the area's edge, or no way that keeps every tile a
//! rectangle), it shrinks toward it instead: the edge behind follows halfway. The tiles behind
//! take the space it leaves when they line up along a side of it; otherwise it stays empty.
//! So shrinking one way and growing another turns a tile around (two side by side, Up then
//! Right: one over the other).

use super::tiling::{Cell, Rect, TileId, buildable};
use crate::config::action::Direction;

/// Tiles aren't made smaller than this (logical px) across the way they shrink.
pub const MIN: f64 = 48.0;
/// How close two edges have to be to count as one.
const EDGE: f64 = 1.0;

fn right(r: &Rect) -> f64 {
    r.loc.x + r.size.w
}

fn bottom(r: &Rect) -> f64 {
    r.loc.y + r.size.h
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= EDGE
}

pub fn opposite(dir: Direction) -> Direction {
    match dir {
        Direction::Left => Direction::Right,
        Direction::Right => Direction::Left,
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
    }
}

/// Where `a` and `b` overlap (by more than an edge's width both ways).
fn overlap(a: &Rect, b: &Rect) -> Option<Rect> {
    let (x0, y0) = (a.loc.x.max(b.loc.x), a.loc.y.max(b.loc.y));
    let (x1, y1) = (right(a).min(right(b)), bottom(a).min(bottom(b)));
    (x1 - x0 > EDGE && y1 - y0 > EDGE).then(|| Rect::new((x0, y0).into(), (x1 - x0, y1 - y0).into()))
}

/// What's left of `r` without `cut` (a part of it), if that's a rectangle: `cut` spans it all
/// the way across and lies against one of its sides.
fn remainder(r: &Rect, cut: &Rect) -> Option<Rect> {
    let full_height = near(cut.loc.y, r.loc.y) && near(bottom(cut), bottom(r));
    let full_width = near(cut.loc.x, r.loc.x) && near(right(cut), right(r));
    if full_height && near(cut.loc.x, r.loc.x) {
        Some(Rect::new((right(cut), r.loc.y).into(), (right(r) - right(cut), r.size.h).into()))
    } else if full_height && near(right(cut), right(r)) {
        Some(Rect::new(r.loc, (cut.loc.x - r.loc.x, r.size.h).into()))
    } else if full_width && near(cut.loc.y, r.loc.y) {
        Some(Rect::new((r.loc.x, bottom(cut)).into(), (r.size.w, bottom(r) - bottom(cut)).into()))
    } else if full_width && near(bottom(cut), bottom(r)) {
        Some(Rect::new(r.loc, (r.size.w, cut.loc.y - r.loc.y).into()))
    } else {
        None
    }
}

/// `r` without `cover`: the bands above and below it, then beside it.
fn subtract(r: &Rect, cover: &Rect) -> Vec<Rect> {
    let Some(i) = overlap(r, cover) else { return vec![*r] };
    let band = |x: f64, y: f64, w: f64, h: f64| (w > EDGE && h > EDGE).then(|| Rect::new((x, y).into(), (w, h).into()));
    [
        band(r.loc.x, r.loc.y, r.size.w, i.loc.y - r.loc.y),
        band(r.loc.x, bottom(&i), r.size.w, bottom(r) - bottom(&i)),
        band(r.loc.x, i.loc.y, i.loc.x - r.loc.x, i.size.h),
        band(right(&i), i.loc.y, right(r) - right(&i), i.size.h),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The tiles (other than `tile`) on `side` of `space` that line up along that whole side: each
/// within it, together all of it. Their indexes in `cells`.
fn lined_up(cells: &[(Cell, Rect)], tile: TileId, space: &Rect, side: Direction) -> Option<Vec<usize>> {
    let (from, to) = match side {
        Direction::Left | Direction::Right => (space.loc.y, bottom(space)),
        Direction::Up | Direction::Down => (space.loc.x, right(space)),
    };
    let mut covered = 0.0;
    let mut found = Vec::new();
    for (i, (cell, r)) in cells.iter().enumerate() {
        let (touches, start, end) = match side {
            Direction::Left => (near(right(r), space.loc.x), r.loc.y, bottom(r)),
            Direction::Right => (near(r.loc.x, right(space)), r.loc.y, bottom(r)),
            Direction::Up => (near(bottom(r), space.loc.y), r.loc.x, right(r)),
            Direction::Down => (near(r.loc.y, bottom(space)), r.loc.x, right(r)),
        };
        if !touches || end.min(to) - start.max(from) <= EDGE {
            continue;
        }
        // Reaching past the side (it would stop being a rectangle), empty space, or the tile
        // that made the space: no taking it this way.
        if start < from - EDGE || end > to + EDGE || !matches!(cell, Cell::Tile(t) if *t != tile) {
            return None;
        }
        covered += end - start;
        found.push(i);
    }
    (!found.is_empty() && near(covered, to - from)).then_some(found)
}

/// Gives the empty space `tile` left (inside `freed_from`) to the tiles lining up along one of
/// its sides, the longer sides first: each grows across it. Space no one can take stays.
fn absorb(cells: &mut Vec<(Cell, Rect)>, tile: TileId, freed_from: Rect) {
    while let Some((space, takers, side)) = cells.iter().enumerate().find_map(|(i, (cell, s))| {
        if *cell != Cell::Space || overlap(s, &freed_from).is_none() {
            return None;
        }
        let mut sides = [Direction::Left, Direction::Right, Direction::Up, Direction::Down];
        let length = |d: &Direction| if matches!(d, Direction::Left | Direction::Right) { s.size.h } else { s.size.w };
        sides.sort_by(|a, b| length(b).total_cmp(&length(a)));
        sides.into_iter().find_map(|side| lined_up(cells, tile, s, side).map(|takers| (i, takers, side)))
    }) {
        let s = cells[space].1;
        for j in takers {
            let r = &mut cells[j].1;
            *r = match side {
                Direction::Left => Rect::new(r.loc, (right(&s) - r.loc.x, r.size.h).into()),
                Direction::Right => Rect::new((s.loc.x, r.loc.y).into(), (right(r) - s.loc.x, r.size.h).into()),
                Direction::Up => Rect::new(r.loc, (r.size.w, bottom(&s) - r.loc.y).into()),
                Direction::Down => Rect::new((r.loc.x, s.loc.y).into(), (r.size.w, bottom(r) - s.loc.y).into()),
            };
        }
        cells.remove(space);
    }
}

/// The layout with `tile` grown (or shrunk) to `cover` (inside `area`): every other cell without
/// the part under it, and the space it left (if it shrank) taken by the tiles beside it where
/// they line up. None when a tile would be covered whole, left other than a rectangle, or made
/// thinner than `MIN` (empty space may go entirely).
pub fn carve(cells: &[(Cell, Rect)], tile: TileId, cover: Rect, area: Rect) -> Option<Vec<(Cell, Rect)>> {
    let inside = cover.loc.x >= area.loc.x - EDGE
        && cover.loc.y >= area.loc.y - EDGE
        && right(&cover) <= right(&area) + EDGE
        && bottom(&cover) <= bottom(&area) + EDGE;
    if !inside {
        return None;
    }
    let mut out = Vec::with_capacity(cells.len());
    let mut freed_from = None;
    for &(cell, r) in cells {
        if cell == Cell::Tile(tile) {
            out.push((cell, cover));
            // Where it shrank, empty space for now.
            out.extend(subtract(&r, &cover).into_iter().map(|f| (Cell::Space, f)));
            freed_from = Some(r);
            continue;
        }
        let Some(cut) = overlap(&r, &cover) else {
            out.push((cell, r));
            continue;
        };
        let whole = near(cut.loc.x, r.loc.x) && near(cut.loc.y, r.loc.y) && near(right(&cut), right(&r)) && near(bottom(&cut), bottom(&r));
        match (cell, whole) {
            (Cell::Space, true) => continue,
            (Cell::Tile(_), true) => return None,
            _ => (),
        }
        let rest = remainder(&r, &cut)?;
        let thin = rest.size.w < MIN.min(r.size.w) || rest.size.h < MIN.min(r.size.h);
        if matches!(cell, Cell::Tile(_)) && thin {
            return None;
        }
        if rest.size.w > EDGE && rest.size.h > EDGE {
            out.push((cell, rest));
        }
    }
    if let Some(freed_from) = freed_from {
        absorb(&mut out, tile, freed_from);
    }
    Some(out)
}

/// `cover` with its `dir` edge moved out by `by`.
fn grown(cover: Rect, dir: Direction, by: f64) -> Rect {
    let (mut x, mut y, mut w, mut h) = (cover.loc.x, cover.loc.y, cover.size.w, cover.size.h);
    match dir {
        Direction::Left => {
            x -= by;
            w += by;
        }
        Direction::Right => w += by,
        Direction::Up => {
            y -= by;
            h += by;
        }
        Direction::Down => h += by,
    }
    Rect::new((x, y).into(), (w, h).into())
}

/// `cover` with the edge behind `dir` moved toward it by `by`.
fn shrunk(cover: Rect, dir: Direction, by: f64) -> Rect {
    let (mut x, mut y, mut w, mut h) = (cover.loc.x, cover.loc.y, cover.size.w, cover.size.h);
    match dir {
        Direction::Left => w -= by,
        Direction::Right => {
            x += by;
            w -= by;
        }
        Direction::Up => h -= by,
        Direction::Down => {
            y += by;
            h -= by;
        }
    }
    Rect::new((x, y).into(), (w, h).into())
}

/// The cover after one step toward `dir`: grown that way, or where it can't, shrunk toward it
/// (the edge behind it halfway over). None when neither works.
pub fn step(cells: &[(Cell, Rect)], tile: TileId, cover: Rect, dir: Direction, area: Rect) -> Option<Rect> {
    grow_step(cells, tile, cover, dir, area).or_else(|| shrink_step(cells, tile, cover, dir, area))
}

/// Shrinking toward `dir`: the edge behind moves halfway over, keeping at least `MIN`.
fn shrink_step(cells: &[(Cell, Rect)], tile: TileId, cover: Rect, dir: Direction, area: Rect) -> Option<Rect> {
    let extent = if matches!(dir, Direction::Left | Direction::Right) { cover.size.w } else { cover.size.h };
    let by = (extent / 2.0).round();
    if by < EDGE || extent - by < MIN {
        return None;
    }
    let next = shrunk(cover, dir, by);
    let carved = carve(cells, tile, next, area)?;
    buildable(&carved, area).then_some(next)
}

/// Growing toward `dir`, over the neighbours that way (None at the area's edge, or with no
/// way to go that leaves every tile a rectangle the layout can hold).
fn grow_step(cells: &[(Cell, Rect)], tile: TileId, cover: Rect, dir: Direction, area: Rect) -> Option<Rect> {
    let now = carve(cells, tile, cover, area)?;
    // The neighbours: against the cover's edge that way, beside it on the other axis. How far
    // each reaches that way from the edge.
    let depths = now.iter().filter(|(cell, _)| *cell != Cell::Tile(tile)).filter_map(|(_, r)| {
        let (touches, beside, depth) = match dir {
            Direction::Right => (near(r.loc.x, right(&cover)), (r.loc.y, bottom(r)), right(r) - right(&cover)),
            Direction::Left => (near(right(r), cover.loc.x), (r.loc.y, bottom(r)), cover.loc.x - r.loc.x),
            Direction::Down => (near(r.loc.y, bottom(&cover)), (r.loc.x, right(r)), bottom(r) - bottom(&cover)),
            Direction::Up => (near(bottom(r), cover.loc.y), (r.loc.x, right(r)), cover.loc.y - r.loc.y),
        };
        let span = match dir {
            Direction::Left | Direction::Right => (cover.loc.y, bottom(&cover)),
            Direction::Up | Direction::Down => (cover.loc.x, right(&cover)),
        };
        let shared = beside.1.min(span.1) - beside.0.max(span.0);
        (touches && shared > EDGE && depth > EDGE).then_some(depth)
    });
    let nearest = depths.min_by(f64::total_cmp)?;
    // All of it (cutting a neighbour that reaches past the cover), else halfway.
    [nearest, (nearest / 2.0).round()].into_iter().filter(|by| *by >= EDGE).find_map(|by| {
        let next = grown(cover, dir, by);
        let carved = carve(cells, tile, next, area)?;
        buildable(&carved, area).then_some(next)
    })
}

/// The cover after `dirs` from `start`, and the steps of them that could be taken.
pub fn replay(cells: &[(Cell, Rect)], tile: TileId, start: Rect, dirs: &[Direction], area: Rect) -> (Rect, Vec<Direction>) {
    let mut cover = start;
    let mut kept = Vec::new();
    for &dir in dirs {
        if let Some(next) = step(cells, tile, cover, dir, area) {
            cover = next;
            kept.push(dir);
        }
    }
    (cover, kept)
}

/// Pressing `dir` during a round (`dirs`: the steps so far): the opposite way takes back the
/// last step that way; otherwise a step that way, when it can go. Returns the cover.
pub fn press(cells: &[(Cell, Rect)], tile: TileId, start: Rect, dirs: &mut Vec<Direction>, dir: Direction, area: Rect) -> Rect {
    if let Some(i) = dirs.iter().rposition(|d| *d == opposite(dir)) {
        dirs.remove(i);
        let (cover, kept) = replay(cells, tile, start, dirs, area);
        *dirs = kept;
        return cover;
    }
    let (cover, _) = replay(cells, tile, start, dirs, area);
    match step(cells, tile, cover, dir, area) {
        Some(next) => {
            dirs.push(dir);
            next
        }
        None => cover,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    const AREA: (f64, f64) = (1600.0, 1000.0);

    fn area() -> Rect {
        rect(0.0, 0.0, AREA.0, AREA.1)
    }

    fn t(n: u64) -> TileId {
        TileId(n)
    }

    fn tile(n: u64, r: Rect) -> (Cell, Rect) {
        (Cell::Tile(t(n)), r)
    }

    fn rect_of(cells: &[(Cell, Rect)], n: u64) -> Rect {
        cells.iter().find(|(c, _)| *c == Cell::Tile(t(n))).map(|(_, r)| *r).unwrap()
    }

    #[test]
    fn a_neighbour_that_would_vanish_gives_up_half() {
        // A | B over C.
        let cells = [tile(1, rect(0.0, 0.0, 800.0, 1000.0)), tile(2, rect(800.0, 0.0, 800.0, 500.0)), tile(3, rect(800.0, 500.0, 800.0, 500.0))];
        let start = rect_of(&cells, 1);
        let once = step(&cells, t(1), start, Direction::Right, area()).unwrap();
        assert_eq!(once, rect(0.0, 0.0, 1200.0, 1000.0));
        let twice = step(&cells, t(1), once, Direction::Right, area()).unwrap();
        assert_eq!(twice, rect(0.0, 0.0, 1400.0, 1000.0));
        let carved = carve(&cells, t(1), twice, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(1400.0, 0.0, 200.0, 500.0));
        assert_eq!(rect_of(&carved, 3), rect(1400.0, 500.0, 200.0, 500.0));
        // Nothing left of the area's edge: A shrinks toward it, B and C (lined up along the
        // space it leaves) take it.
        let left = step(&cells, t(1), start, Direction::Left, area()).unwrap();
        assert_eq!(left, rect(0.0, 0.0, 400.0, 1000.0));
        let carved = carve(&cells, t(1), left, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(400.0, 0.0, 1200.0, 500.0));
        assert_eq!(rect_of(&carved, 3), rect(400.0, 500.0, 1200.0, 500.0));
        assert!(!carved.iter().any(|(c, _)| *c == Cell::Space));
    }

    #[test]
    fn a_neighbour_reaching_past_is_cut() {
        // A over D | B.
        let cells = [tile(1, rect(0.0, 0.0, 800.0, 500.0)), tile(4, rect(0.0, 500.0, 800.0, 500.0)), tile(2, rect(800.0, 0.0, 800.0, 1000.0))];
        let cover = step(&cells, t(1), rect_of(&cells, 1), Direction::Right, area()).unwrap();
        assert_eq!(cover, rect(0.0, 0.0, 1600.0, 500.0));
        let carved = carve(&cells, t(1), cover, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(800.0, 500.0, 800.0, 500.0));
        assert_eq!(rect_of(&carved, 4), rect(0.0, 500.0, 800.0, 500.0));
        assert!(buildable(&carved, area()));
    }

    #[test]
    fn again_goes_through_window_after_window() {
        // A over D | B | C, B and C full height.
        let cells = [
            tile(1, rect(0.0, 0.0, 600.0, 500.0)),
            tile(4, rect(0.0, 500.0, 600.0, 500.0)),
            tile(2, rect(600.0, 0.0, 500.0, 1000.0)),
            tile(3, rect(1100.0, 0.0, 500.0, 1000.0)),
        ];
        let mut dirs = Vec::new();
        let start = rect_of(&cells, 1);
        press(&cells, t(1), start, &mut dirs, Direction::Right, area());
        let cover = press(&cells, t(1), start, &mut dirs, Direction::Right, area());
        assert_eq!(cover, rect(0.0, 0.0, 1600.0, 500.0));
        let carved = carve(&cells, t(1), cover, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(600.0, 500.0, 500.0, 500.0));
        assert_eq!(rect_of(&carved, 3), rect(1100.0, 500.0, 500.0, 500.0));
    }

    #[test]
    fn the_opposite_way_takes_a_step_back() {
        // A | B on top, C across the bottom.
        let cells = [tile(1, rect(0.0, 0.0, 800.0, 500.0)), tile(2, rect(800.0, 0.0, 800.0, 500.0)), tile(3, rect(0.0, 500.0, 1600.0, 500.0))];
        let start = rect_of(&cells, 1);
        let mut dirs = Vec::new();
        let right = press(&cells, t(1), start, &mut dirs, Direction::Right, area());
        assert_eq!(right, rect(0.0, 0.0, 1200.0, 500.0));
        // C reaches past: cut.
        let down = press(&cells, t(1), start, &mut dirs, Direction::Down, area());
        assert_eq!(dirs, [Direction::Right, Direction::Down]);
        assert_eq!(down, rect(0.0, 0.0, 1200.0, 1000.0));
        // Left takes back the step right, the one down stays.
        let back = press(&cells, t(1), start, &mut dirs, Direction::Left, area());
        assert_eq!(dirs, [Direction::Down]);
        assert_eq!(back, rect(0.0, 0.0, 800.0, 1000.0));
        // Up takes back the step down: never up and down in one round.
        let home = press(&cells, t(1), start, &mut dirs, Direction::Up, area());
        assert_eq!((home, dirs.len()), (start, 0));
    }

    #[test]
    fn no_corner_bites() {
        // Four quarters: after going right, down would bite a corner off the bottom right one.
        let cells = [
            tile(1, rect(0.0, 0.0, 800.0, 500.0)),
            tile(2, rect(800.0, 0.0, 800.0, 500.0)),
            tile(3, rect(0.0, 500.0, 800.0, 500.0)),
            tile(4, rect(800.0, 500.0, 800.0, 500.0)),
        ];
        let start = rect_of(&cells, 1);
        let mut dirs = Vec::new();
        let right = press(&cells, t(1), start, &mut dirs, Direction::Right, area());
        let still = press(&cells, t(1), start, &mut dirs, Direction::Down, area());
        assert_eq!((still, dirs.as_slice()), (right, [Direction::Right].as_slice()));
    }

    #[test]
    fn empty_space_is_taken_whole() {
        let cells = [(Cell::Space, rect(0.0, 0.0, 400.0, 1000.0)), tile(1, rect(400.0, 0.0, 1200.0, 1000.0))];
        let cover = step(&cells, t(1), rect_of(&cells, 1), Direction::Left, area()).unwrap();
        assert_eq!(cover, area());
        let carved = carve(&cells, t(1), cover, area()).unwrap();
        assert_eq!(carved, [tile(1, area())]);
    }

    #[test]
    fn no_step_that_would_leave_a_hole_in_a_neighbour() {
        // A middle tile on the left, a full-height one on the right reaching past both its ends.
        let cells = [
            tile(1, rect(0.0, 0.0, 800.0, 300.0)),
            tile(2, rect(0.0, 300.0, 800.0, 400.0)),
            tile(3, rect(0.0, 700.0, 800.0, 300.0)),
            tile(4, rect(800.0, 0.0, 800.0, 1000.0)),
        ];
        // It can't grow right, so it shrinks toward the right instead; no one lines up along
        // the space it leaves (1 and 3 are wider), so that stays empty.
        let shrunk = step(&cells, t(2), rect_of(&cells, 2), Direction::Right, area()).unwrap();
        assert_eq!(shrunk, rect(400.0, 300.0, 400.0, 400.0));
        let carved = carve(&cells, t(2), shrunk, area()).unwrap();
        assert!(carved.contains(&(Cell::Space, rect(0.0, 300.0, 400.0, 400.0))));
        assert_eq!(rect_of(&carved, 4), rect(800.0, 0.0, 800.0, 1000.0));
        // A bite out of a corner is no good either.
        assert_eq!(carve(&cells, t(1), rect(0.0, 0.0, 1000.0, 300.0), area()), None);
    }

    #[test]
    fn neighbours_of_different_depths_go_to_the_nearest_edge() {
        // A | (B over (C | D)): to the right, C's far edge is the nearest. Going all the way
        // would cover C whole, so the cover goes halfway into it; B gives up as much.
        let cells = [
            tile(1, rect(0.0, 0.0, 800.0, 1000.0)),
            tile(2, rect(800.0, 0.0, 800.0, 500.0)),
            tile(3, rect(800.0, 500.0, 400.0, 500.0)),
            tile(4, rect(1200.0, 500.0, 400.0, 500.0)),
        ];
        let cover = step(&cells, t(1), rect_of(&cells, 1), Direction::Right, area()).unwrap();
        assert_eq!(cover, rect(0.0, 0.0, 1000.0, 1000.0));
        let carved = carve(&cells, t(1), cover, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(1000.0, 0.0, 600.0, 500.0));
        assert_eq!(rect_of(&carved, 3), rect(1000.0, 500.0, 200.0, 500.0));
    }

    #[test]
    fn tiles_stay_wide_enough() {
        let cells = [tile(1, rect(0.0, 0.0, 1520.0, 1000.0)), tile(2, rect(1520.0, 0.0, 80.0, 1000.0))];
        // Halfway into B would leave it 40 px: A shrinks toward it instead.
        assert_eq!(step(&cells, t(1), rect_of(&cells, 1), Direction::Right, area()), Some(rect(760.0, 0.0, 760.0, 1000.0)));
        // And no shrinking under `MIN` either.
        let narrow = [tile(1, rect(0.0, 0.0, 90.0, 1000.0)), tile(2, rect(90.0, 0.0, 1510.0, 1000.0))];
        assert_eq!(step(&narrow, t(1), rect_of(&narrow, 1), Direction::Left, area()), None);
    }

    #[test]
    fn shrinking_one_way_and_growing_another_turns_it_around() {
        // A | B, focus A: Up (A can't grow up: it shrinks to the top half, the space under it
        // stays empty as B reaches past it), then Right (B reaches past A now: cut, and B takes
        // the empty space beside it). One over the other, as toggling the split did.
        let cells = [tile(1, rect(0.0, 0.0, 800.0, 1000.0)), tile(2, rect(800.0, 0.0, 800.0, 1000.0))];
        let start = rect_of(&cells, 1);
        let mut dirs = Vec::new();
        let up = press(&cells, t(1), start, &mut dirs, Direction::Up, area());
        assert_eq!(up, rect(0.0, 0.0, 800.0, 500.0));
        let carved = carve(&cells, t(1), up, area()).unwrap();
        assert!(carved.contains(&(Cell::Space, rect(0.0, 500.0, 800.0, 500.0))));
        let turned = press(&cells, t(1), start, &mut dirs, Direction::Right, area());
        assert_eq!(turned, rect(0.0, 0.0, 1600.0, 500.0));
        let carved = carve(&cells, t(1), turned, area()).unwrap();
        assert_eq!(carved.len(), 2);
        assert_eq!(rect_of(&carved, 2), rect(0.0, 500.0, 1600.0, 500.0));
        // Down takes back the shrink.
        let back = press(&cells, t(1), start, &mut dirs, Direction::Down, area());
        assert_eq!((dirs.as_slice(), back.size.h), ([Direction::Right].as_slice(), 1000.0));
    }

    #[test]
    fn a_stack_turns_into_columns() {
        // A | (B over C), focus C: Right (shrinks toward the right), then Up (B reaches past:
        // cut, and B takes the space under it). A | B | C.
        let cells = [tile(1, rect(0.0, 0.0, 800.0, 1000.0)), tile(2, rect(800.0, 0.0, 800.0, 500.0)), tile(3, rect(800.0, 500.0, 800.0, 500.0))];
        let start = rect_of(&cells, 3);
        let mut dirs = Vec::new();
        press(&cells, t(3), start, &mut dirs, Direction::Right, area());
        let cover = press(&cells, t(3), start, &mut dirs, Direction::Up, area());
        assert_eq!(cover, rect(1200.0, 0.0, 400.0, 1000.0));
        let carved = carve(&cells, t(3), cover, area()).unwrap();
        assert_eq!(rect_of(&carved, 2), rect(800.0, 0.0, 400.0, 1000.0));
        assert_eq!(rect_of(&carved, 1), rect(0.0, 0.0, 800.0, 1000.0));
        assert_eq!(carved.len(), 3);
    }

    #[test]
    fn a_lone_tile_leaves_empty_space() {
        let cells = [tile(1, area())];
        let cover = step(&cells, t(1), area(), Direction::Right, area()).unwrap();
        assert_eq!(cover, rect(800.0, 0.0, 800.0, 1000.0));
        let carved = carve(&cells, t(1), cover, area()).unwrap();
        assert!(carved.contains(&(Cell::Space, rect(0.0, 0.0, 800.0, 1000.0))));
        assert!(buildable(&carved, area()));
    }
}
