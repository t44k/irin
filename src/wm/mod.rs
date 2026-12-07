//! The window-management model: windows, workspaces and per-output state.

pub mod ops;
pub mod boards;
pub mod expand;
pub mod interactions;
pub mod overlay;
pub mod overview;
pub mod placing;
pub mod rail;
pub mod share;
pub mod swipe;
pub mod switcher;
mod sets;

use std::time::Duration;

use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::session_lock::LockSurface;

use crate::layout::pin::PinnedTile;
use crate::layout::set::{Set, Strip};
use crate::layout::tiling::Rect;
use crate::layout::{Placement, SlotView, TitlebarView};
use crate::render::thumbnail::Thumbnail;

pub use ops::FocusTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspaceId(pub u64);

/// A toplevel that has a buffer and lives in a workspace.
#[derive(Debug)]
pub struct Mapped {
    pub id: WindowId,
    pub window: Window,
    pub workspace: WorkspaceId,
    pub floating: bool,
    /// Global logical geometry while floating.
    pub float_rect: Option<Rectangle<i32, Logical>>,
    pub fullscreen: bool,
    pub maximized: bool,
    pub urgent: bool,
    pub app_id: String,
    pub title: String,
    /// The client's process, to tell its windows when it plays media (MPRIS).
    pub pid: Option<u32>,
    /// Bumped on every commit to the window's surface tree; thumbnails compare against it.
    pub commits: u64,
    pub thumbnail: Option<Thumbnail>,
    /// When the window last got a frame callback while shown only as a thumbnail.
    pub last_thumbnail_frame: Option<Duration>,
    pub border: bool,
    /// When it opened: a title or app id that comes soon after still gets the window rules.
    pub opened: std::time::Instant,
    /// Floated, tiled, pinned, moved or resized by hand: the rules leave it alone from then on.
    pub by_hand: bool,
    /// How opaque it is while it floats and isn't focused (`opacity` action, a rule).
    pub opacity: f32,
}

impl Mapped {
    pub fn toplevel(&self) -> &smithay::wayland::shell::xdg::ToplevelSurface {
        self.window.toplevel().expect("oppas only maps xdg toplevels")
    }
}

/// A toplevel that has not committed a buffer yet (or was unmapped by the client).
#[derive(Debug)]
pub struct Unmapped {
    pub window: Window,
    /// Placement decided when the initial configure was sent.
    pub target: Option<MapTarget>,
}

#[derive(Debug, Clone)]
pub struct MapTarget {
    pub workspace: WorkspaceId,
    pub floating: bool,
    pub fullscreen: bool,
    pub silent: bool,
    pub size: Option<[i32; 2]>,
    /// Open in the strip's empty set instead of the current one.
    pub new_set: bool,
    /// Show it in every set and workspace: floating above them (picture-in-picture), or tiled
    /// in a band.
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceKind {
    Regular(u32),
    Special(String),
}

#[derive(Debug)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub kind: WorkspaceKind,
    /// The output a regular workspace lives on, or where a special one was last shown.
    pub output: Option<Output>,
    /// The sets of this workspace; the current one is on the stage.
    pub strip: Strip,
    /// Floating windows kept above every set (picture-in-picture), bottom to top. They go along
    /// to whatever workspace their output shows.
    pub pinned_floating: Vec<WindowId>,
    /// Windows tiled in every set, each in a band of the stage the sets leave free. They go along
    /// to whatever regular workspace their output shows.
    pub pinned_tiles: Vec<PinnedTile>,
    /// Whether the strip column is shown (specials can turn it off).
    pub has_strip: bool,
    /// Results of the last arrange, in global logical coordinates.
    pub placements: Vec<Placement>,
    pub slots: Vec<SlotView>,
    /// Pinned boards living in other workspaces, as this rail shows them.
    pub ghosts: Vec<boards::GhostView>,
    pub titlebars: Vec<TitlebarView>,
    pub stage: Rect,
    /// The part of the stage the sets tile: all of it but the pinned tiles' bands.
    pub tiling_area: Rect,
    /// The window alone on the canvas, filling it to the screen's edges without a border
    /// (`[layout] smart_gaps`).
    pub solo: Option<WindowId>,
}

impl Workspace {
    pub fn is_special(&self) -> bool {
        matches!(self.kind, WorkspaceKind::Special(_))
    }

    pub fn is_empty(&self) -> bool {
        self.strip.is_empty() && self.pinned_floating.is_empty() && self.pinned_tiles.is_empty()
    }

    /// Whether `id` is pinned here, floating or tiled.
    pub fn is_pinned(&self, id: WindowId) -> bool {
        self.pinned_floating.contains(&id) || self.pinned_tiles.iter().any(|p| p.id == id)
    }

    /// The staged set.
    pub fn set(&self) -> &Set {
        self.strip.current()
    }

    pub fn set_mut(&mut self) -> &mut Set {
        self.strip.current_mut()
    }

    /// The set holding `id`.
    pub fn set_of(&self, id: WindowId) -> Option<&Set> {
        self.strip.sets.iter().find(|s| s.contains(id))
    }

    pub fn set_of_mut(&mut self, id: WindowId) -> Option<&mut Set> {
        self.strip.sets.iter_mut().find(|s| s.contains(id))
    }

    pub fn name(&self) -> String {
        match &self.kind {
            WorkspaceKind::Regular(index) => index.to_string(),
            WorkspaceKind::Special(name) => format!("special:{name}"),
        }
    }

    pub fn placement(&self, id: WindowId) -> Option<&Placement> {
        self.placements.iter().find(|p| p.id == id)
    }
}

/// Redraw scheduling per output. Rendering happens at most once per event-loop iteration and
/// once per refresh cycle; when nothing changed, frame callbacks are paced by a timer at the
/// estimated vblank instead of submitting identical frames.
#[derive(Debug, Default)]
pub enum RedrawState {
    #[default]
    Idle,
    Queued,
    /// A frame was submitted and we wait for its vblank.
    WaitingForVBlank { redraw_needed: bool },
    /// Nothing was submitted; a timer fires at the estimated vblank.
    WaitingForEstimatedVBlank(RegistrationToken),
    WaitingForEstimatedVBlankAndQueued(RegistrationToken),
}

impl RedrawState {
    pub fn queue(self) -> Self {
        match self {
            RedrawState::Idle => RedrawState::Queued,
            RedrawState::WaitingForEstimatedVBlank(token) => {
                RedrawState::WaitingForEstimatedVBlankAndQueued(token)
            }
            RedrawState::WaitingForVBlank { .. } => RedrawState::WaitingForVBlank { redraw_needed: true },
            queued @ (RedrawState::Queued | RedrawState::WaitingForEstimatedVBlankAndQueued(_)) => queued,
        }
    }

    pub fn is_queued(&self) -> bool {
        matches!(self, RedrawState::Queued | RedrawState::WaitingForEstimatedVBlankAndQueued(_))
    }
}

/// Predicts when the next frame will hit the screen, from the last presentation time and the
/// refresh interval. Animations are sampled at that time so motion stays even.
#[derive(Debug, Clone, Copy)]
pub struct FrameClock {
    last_presentation: Option<Duration>,
    refresh: Option<Duration>,
}

impl FrameClock {
    pub fn new(refresh: Option<Duration>) -> Self {
        FrameClock { last_presentation: None, refresh: refresh.filter(|r| !r.is_zero()) }
    }

    pub fn refresh_interval(&self) -> Option<Duration> {
        self.refresh
    }

    pub fn presented(&mut self, time: Duration) {
        if !time.is_zero() {
            self.last_presentation = Some(time);
        }
    }

    pub fn next_presentation_time(&self, now: Duration) -> Duration {
        let (Some(refresh), Some(last)) = (self.refresh, self.last_presentation) else {
            return now;
        };
        let now = if now <= last { last } else { now };
        let since = (now - last).as_nanos();
        let refresh_ns = refresh.as_nanos().max(1);
        let cycles = since / refresh_ns + 1;
        last + Duration::from_nanos((cycles * refresh_ns) as u64)
    }
}

#[derive(Debug)]
pub struct OutputState {
    pub output: Output,
    pub workspace: WorkspaceId,
    pub previous_workspace: Option<WorkspaceId>,
    pub special: Option<WorkspaceId>,
    /// Global logical area left for windows after layer-shell exclusive zones.
    pub work_area: Rectangle<i32, Logical>,
    pub redraw: RedrawState,
    pub frame_clock: FrameClock,
    /// Bumped once per refresh cycle; each surface gets at most one frame callback per value.
    pub frame_callback_sequence: u32,
    pub animations_running: bool,
    pub lock_surface: Option<LockSurface>,
    /// Whether the last frame shown on this output was a locked one.
    pub lock_rendered: bool,
    /// Turned off because the lid is closed.
    pub lid_off: bool,
    /// The frame waiting for its vblank shows the lock screen.
    pub submitted_locked: bool,
    /// A locked frame reached the screen since we started waiting for one (before sleep).
    pub lock_presented: bool,
}

/// Geometry of an output in the global logical space.
pub fn output_geometry(output: &Output) -> Rectangle<i32, Logical> {
    let loc = output.current_location();
    let size = output
        .current_mode()
        .map(|mode| {
            output
                .current_transform()
                .transform_size(mode.size)
                .to_f64()
                .to_logical(output.current_scale().fractional_scale())
                .to_i32_round()
        })
        .unwrap_or_default();
    Rectangle::new(loc, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_clock_predicts_next_vblank() {
        let mut clock = FrameClock::new(Some(Duration::from_millis(10)));
        assert_eq!(clock.next_presentation_time(Duration::from_millis(3)), Duration::from_millis(3));
        clock.presented(Duration::from_millis(100));
        assert_eq!(clock.next_presentation_time(Duration::from_millis(104)), Duration::from_millis(110));
        assert_eq!(clock.next_presentation_time(Duration::from_millis(125)), Duration::from_millis(130));
        // Asked right at the presentation time: the next one.
        assert_eq!(clock.next_presentation_time(Duration::from_millis(100)), Duration::from_millis(110));
        // Called slightly before the vblank we already know about.
        assert_eq!(clock.next_presentation_time(Duration::from_millis(99)), Duration::from_millis(110));
    }

    #[test]
    fn redraw_state_queues_once() {
        let state = RedrawState::Idle.queue();
        assert!(state.is_queued());
        let state = RedrawState::WaitingForVBlank { redraw_needed: false }.queue();
        assert!(matches!(state, RedrawState::WaitingForVBlank { redraw_needed: true }));
    }
}
