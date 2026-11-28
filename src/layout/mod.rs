//! Layouts turn a workspace's tiled windows into placements. Rendering, hit-testing and the
//! protocols only look at placements, so new layouts slot in without touching them.

pub mod set;
pub mod stage;
pub mod tiling;
pub mod tilt;

use smithay::utils::{Logical, Rectangle, Size};

use crate::config::StageConfig;
use crate::config::action::StageCmd;
use crate::wm::WindowId;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Visual {
    /// Drawn at `Placement::rect`.
    Normal,
    /// Not drawn at `rect`, only as a thumbnail in `slot`, tilted by `tilt` radians about the
    /// slot's horizontal axis (positive tilts bring the bottom edge toward the viewer).
    Thumbnail { slot: Rectangle<f64, Logical>, tilt: f64 },
    /// Drawn at `rect`, plus an upright copy with the active border in `slot`.
    StagedWithCopy { slot: Rectangle<f64, Logical> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub id: WindowId,
    /// Where the window lives; its size is what the client gets configured to.
    pub rect: Rectangle<f64, Logical>,
    pub visual: Visual,
}

impl Placement {
    pub fn configure_size(&self) -> Size<i32, Logical> {
        Size::from((self.rect.size.w.round() as i32, self.rect.size.h.round() as i32))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveDir {
    Up,
    Down,
}

/// A tiling layout for one workspace.
pub trait Layout: std::fmt::Debug {
    fn name(&self) -> &'static str;
    /// Tiled windows in layout order.
    fn windows(&self) -> &[WindowId];
    /// Adds a window and makes it the focused one.
    fn add(&mut self, id: WindowId);
    /// Removes a window, returning the window that should get focus now.
    fn remove(&mut self, id: WindowId) -> Option<WindowId>;
    /// Called whenever focus lands on `id` by any route.
    fn focus(&mut self, id: WindowId);
    fn focused(&self) -> Option<WindowId>;
    fn arrange(&self, area: Rectangle<f64, Logical>) -> Vec<Placement>;
    /// Size a window added now would be configured to.
    fn predict_size(&self, area: Rectangle<f64, Logical>) -> Size<i32, Logical>;
    /// Returns whether anything changed.
    fn stage_cmd(&mut self, cmd: StageCmd) -> bool;
    fn move_window(&mut self, id: WindowId, dir: MoveDir) -> bool;
    fn set_config(&mut self, config: &StageConfig);
}

pub fn new_layout(name: &str, config: &StageConfig) -> Box<dyn Layout> {
    match name {
        "stage" => Box::new(stage::StageLayout::new(config)),
        other => {
            tracing::warn!("unknown layout `{other}`, using stage");
            Box::new(stage::StageLayout::new(config))
        }
    }
}
