//! Layout: the strip of sets (`set`, `stage`), the tiling inside a set (`tiling`), the bands of
//! windows pinned to every set (`pin`) and the cover-flow math (`tilt`). Arranging a workspace
//! produces placements; rendering, hit-testing and the protocols only look at those.

pub mod expand;
pub mod pin;
pub mod set;
pub mod stage;
pub mod tiling;
pub mod tilt;

use smithay::utils::{Logical, Size};

use self::set::SetId;
use self::tiling::{Rect, TileId};
use crate::wm::WindowId;

/// Where a window shows up inside a strip slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripView {
    pub set: SetId,
    pub slot: Rect,
    pub tilt: f64,
    /// Bounding box of the stage-shaped plane drawn in the slot.
    pub plane: Rect,
    /// The window's rect inside its set, normalised to the stage (0..1 on both axes).
    pub sub: Rect,
}

impl StripView {
    /// Bounding box of the window's part of the (foreshortened) plane.
    pub fn window_box(&self) -> Rect {
        let p = self.plane;
        smithay::utils::Rectangle::new(
            (p.loc.x + self.sub.loc.x * p.size.w, p.loc.y + self.sub.loc.y * p.size.h).into(),
            (self.sub.size.w * p.size.w, self.sub.size.h * p.size.h).into(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Visual {
    /// Drawn live at `Placement::rect`; also mirrored into its set's slot when there is a strip.
    Live { strip: Option<StripView> },
    /// Only drawn inside its set's strip slot.
    Strip(StripView),
    /// Not drawn: an inactive tab.
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub id: WindowId,
    /// Where the window lives; its size is what the client gets configured to.
    pub rect: Rect,
    pub visual: Visual,
}

impl Placement {
    pub fn configure_size(&self) -> Size<i32, Logical> {
        Size::from((self.rect.size.w.round() as i32, self.rect.size.h.round() as i32))
    }

    pub fn strip(&self) -> Option<&StripView> {
        match &self.visual {
            Visual::Live { strip } => strip.as_ref(),
            Visual::Strip(view) => Some(view),
            Visual::Hidden => None,
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self.visual, Visual::Live { .. })
    }
}

/// One slot of the strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotView {
    pub set: SetId,
    /// Its place in the rail (pinned boards first).
    pub index: usize,
    pub slot: Rect,
    pub tilt: f64,
    pub current: bool,
    pub empty: bool,
    /// Pinned to every workspace.
    pub pinned: bool,
    /// A pinned board living in this other workspace.
    pub ghost: Option<crate::wm::WorkspaceId>,
    /// The empty board as a thin bar.
    pub bar: bool,
}

/// The tab bar of a grouped tile on the stage.
#[derive(Debug, Clone, PartialEq)]
pub struct TitlebarView {
    pub set: SetId,
    pub tile: TileId,
    pub rect: Rect,
    pub tabs: Vec<WindowId>,
    pub active: usize,
}

/// One axis of `resize_floating`: the edge toward `toward_end` (or the start) moves `px` that way
/// while there is room in `lo..hi` and below `max`; at the bound, the opposite edge moves the
/// same way instead and the window shrinks (to `min`).
fn resize_axis(start: i32, len: i32, (lo, hi): (i32, i32), px: i32, toward_end: bool, (min, max): (i32, i32)) -> (i32, i32) {
    let min = min.max(50).min(len);
    let max = if max > 0 { max.max(len) } else { i32::MAX };
    if px < 0 {
        // A negative step pulls the facing edge back in.
        let take = (-px).min(len - min);
        return if toward_end { (start, len - take) } else { (start + take, len - take) };
    }
    let room = if toward_end { hi - (start + len) } else { start - lo };
    let grow = px.min(room).min(max - len);
    if grow > 0 {
        return if toward_end { (start, len + grow) } else { (start - grow, len + grow) };
    }
    let take = px.min(len - min);
    if toward_end { (start + take, len - take) } else { (start, len - take) }
}

/// A floating window's rect after a keyboard resize toward `dir`, within `bounds` (the work
/// area) and the app's size `hints`: the same edge rule as tiles.
pub fn resize_floating(
    rect: smithay::utils::Rectangle<i32, Logical>,
    dir: crate::config::action::Direction,
    px: i32,
    bounds: smithay::utils::Rectangle<i32, Logical>,
    hints: pin::SizeHints,
) -> smithay::utils::Rectangle<i32, Logical> {
    use crate::config::action::Direction;
    let mut out = rect;
    match dir {
        Direction::Left | Direction::Right => {
            let span = (bounds.loc.x, bounds.loc.x + bounds.size.w);
            let limits = (hints.min.0 as i32, hints.max.0 as i32);
            (out.loc.x, out.size.w) =
                resize_axis(rect.loc.x, rect.size.w, span, px, dir == Direction::Right, limits);
        }
        Direction::Up | Direction::Down => {
            let span = (bounds.loc.y, bounds.loc.y + bounds.size.h);
            let limits = (hints.min.1 as i32, hints.max.1 as i32);
            (out.loc.y, out.size.h) =
                resize_axis(rect.loc.y, rect.size.h, span, px, dir == Direction::Down, limits);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::action::Direction;
    use smithay::utils::Rectangle;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn floating_resize_grows_then_shrinks_at_the_work_area() {
        let bounds = rect(0, 0, 1000, 800);
        let none = pin::SizeHints::default();
        // Room on the right: the right edge moves out.
        assert_eq!(resize_floating(rect(100, 100, 400, 300), Direction::Right, 40, bounds, none), rect(100, 100, 440, 300));
        // Only 10 px left: it stops at the edge.
        assert_eq!(resize_floating(rect(590, 100, 400, 300), Direction::Right, 40, bounds, none), rect(590, 100, 410, 300));
        // At the edge: the left edge follows and the window narrows.
        assert_eq!(resize_floating(rect(600, 100, 400, 300), Direction::Right, 40, bounds, none), rect(640, 100, 360, 300));
        // Up at the top: the bottom edge comes up.
        assert_eq!(resize_floating(rect(100, 0, 400, 300), Direction::Up, 40, bounds, none), rect(100, 0, 400, 260));
        assert_eq!(resize_floating(rect(100, 50, 400, 300), Direction::Up, 40, bounds, none), rect(100, 10, 400, 340));
    }

    #[test]
    fn floating_resize_keeps_the_app_limits() {
        let bounds = rect(0, 0, 1000, 800);
        let hints = pin::SizeHints { min: (380.0, 0.0), max: (420.0, 0.0) };
        assert_eq!(resize_floating(rect(100, 100, 400, 300), Direction::Right, 40, bounds, hints), rect(100, 100, 420, 300));
        assert_eq!(resize_floating(rect(600, 100, 400, 300), Direction::Right, 40, bounds, hints), rect(620, 100, 380, 300));
        // Never below 50 px, whatever the app says.
        let tiny = resize_floating(rect(0, 0, 60, 60), Direction::Left, 40, bounds, pin::SizeHints::default());
        assert_eq!(tiny, rect(0, 0, 50, 60));
    }
}
