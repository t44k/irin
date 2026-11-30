//! Layout: the strip of sets (`set`, `stage`), the tiling inside a set (`tiling`), the bands of
//! windows pinned to every set (`pin`) and the cover-flow math (`tilt`). Arranging a workspace
//! produces placements; rendering, hit-testing and the protocols only look at those.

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
    pub index: usize,
    pub slot: Rect,
    pub tilt: f64,
    pub current: bool,
    pub empty: bool,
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
