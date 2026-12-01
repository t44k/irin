//! How the menu island and the board rail show on an output: full, compact (an icon column, the
//! clock as hour over minute) or hidden. Hovering a compact rail, or a hidden one's screen edge,
//! expands it (the peek): a full-size overlay above the canvas, whose windows stay where they are.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, Rectangle};

use super::WorkspaceId;
use super::output_geometry;
use crate::config::RailMode;
use crate::layout::stage::{StageParams, StripLayout, strip_layout};
use crate::layout::tiling::Rect;
use crate::state::Oppas;

/// The icons-only island's width (its board icons are as wide), the space between it and the
/// canvas, and between the icons (logical px).
pub const COMPACT_ISLAND: f64 = 48.0;
pub const COMPACT_MARGIN: f64 = 8.0;
const COMPACT_SPACING: f64 = 8.0;
/// A hidden rail peeks out when the pointer touches the screen's left edge, this wide.
const EDGE: f64 = 2.0;
/// How long the peek takes to open or close, and how long it stays after the pointer left.
const PEEK: Duration = Duration::from_millis(170);
const LEAVE: Duration = Duration::from_millis(350);

/// The peek opening (to 1) or closing (to 0).
#[derive(Debug, Clone, Copy)]
struct Peek {
    from: f64,
    to: f64,
    since: Instant,
}

impl Peek {
    fn at(&self, now: Instant) -> f64 {
        let t = (now.saturating_duration_since(self.since).as_secs_f64() / PEEK.as_secs_f64()).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3))
    }

    fn running(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.since) < PEEK
    }
}

#[derive(Debug, Default)]
pub struct RailState {
    /// Modes chosen at runtime, by output name (kept across a monitor coming back).
    modes: HashMap<String, RailMode>,
    peeks: HashMap<String, Peek>,
    /// The output whose rail the pointer is over.
    hover: Option<String>,
}

/// The rail's margin on the screen's side, from the work area's edge (negative: into the outer
/// gap `gaps_out` around it): so the island and the boards are as far from the screen's edge as
/// from the windows' borders, which take `border` of the `margin` between them.
fn edge_margin(margin: f64, gaps_out: f64, border: f64) -> f64 {
    (margin - border.max(0.0) - gaps_out).max(-gaps_out)
}

/// `a` to `b` by `t`.
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

impl Oppas {
    /// How the island and rail show on `output`: as chosen at runtime, else its `[[output]]
    /// rail`, else `[layout.rail] mode`.
    pub fn rail_mode(&self, output: &Output) -> RailMode {
        if let Some(mode) = self.rail.modes.get(&output.name()) {
            return *mode;
        }
        let description = crate::backend::udev::output_description(output);
        self.config.output_config(&output.name(), &description).and_then(|o| o.rail).unwrap_or(self.config.layout.stage.mode)
    }

    /// `rail <mode>` on the active output, or (`None`) the next mode.
    pub fn rail_cmd(&mut self, mode: Option<RailMode>) {
        let Some(output) = self.active_output() else { return };
        let mode = mode.unwrap_or_else(|| self.rail_mode(&output).next());
        tracing::info!(output = %output.name(), "rail: {}", mode.name());
        self.rail.modes.insert(output.name(), mode);
        // A fresh start: no peek left open from before.
        self.rail.peeks.remove(&output.name());
        if self.rail.hover.as_deref() == Some(&output.name()) {
            self.rail.hover = None;
        }
        self.arrange_output(&output);
        self.refresh_menu();
        self.queue_redraw(&output);
    }

    /// The rail's margin on the screen's side for `margin` on the canvas's (`edge_margin`).
    fn rail_edge(&self, margin: f64) -> f64 {
        edge_margin(margin, self.config.layout.gaps_out, self.config.decoration.border_width)
    }

    /// The icons-only rail's column: its margin on the screen's side, the island, and the margin
    /// to the canvas.
    pub fn compact_width(&self) -> f64 {
        (self.rail_edge(COMPACT_MARGIN) + COMPACT_ISLAND + COMPACT_MARGIN).max(1.0)
    }

    /// The full rail's layout parameters: on the screen's side only as much margin as keeps the
    /// island and the boards as far from the edge as from the windows' borders.
    pub fn full_rail_params(&self) -> StageParams {
        let stage = &self.config.layout.stage;
        StageParams { edge_margin: Some(self.rail_edge(stage.strip_margin)), ..StageParams::from(stage) }
    }

    /// The rail's layout parameters on `output` now (`None`: hidden).
    pub fn rail_params(&self, output: &Output) -> Option<StageParams> {
        let full = self.full_rail_params();
        match self.rail_mode(output) {
            RailMode::Full => Some(full),
            RailMode::Compact => Some(StageParams {
                column: Some(self.compact_width()),
                strip_margin: COMPACT_MARGIN,
                thumb_spacing: COMPACT_SPACING,
                square: true,
                edge_margin: Some(self.rail_edge(COMPACT_MARGIN)),
                ..full
            }),
            RailMode::Hidden => None,
        }
    }

    /// How wide the column is on `output` in its work `area` (0 when hidden).
    pub fn rail_width(&self, area: Rect, output: &Output) -> f64 {
        match self.rail_mode(output) {
            RailMode::Full => (area.size.w * self.config.layout.stage.strip_width).round(),
            RailMode::Compact => self.compact_width(),
            RailMode::Hidden => 0.0,
        }
    }

    /// The workspace whose rail shows on `output`: a shown special workspace with a rail of its
    /// own, else the regular one.
    pub fn rail_workspace(&self, output: &Output) -> Option<WorkspaceId> {
        let os = self.output_state(output)?;
        Some(os.special.filter(|ws| self.workspace(*ws).is_some_and(|w| w.has_strip)).unwrap_or(os.workspace))
    }

    /// The rail laid out full-size on `output`'s workspace `ws`, whatever its mode: what the peek
    /// shows (and where previews of a hidden rail's boards would be).
    pub fn full_strip_layout(&self, ws: WorkspaceId, output: &Output) -> StripLayout {
        let area = self.workspace_area(ws, output);
        let entries = self.rail_entries(ws);
        let current = self.rail_current(ws, &entries);
        let pinned = entries.iter().filter(|e| e.pinned).count();
        let tail = self.rail_tail_empty(ws, &entries);
        strip_layout(area, entries.len(), current, &self.full_rail_params(), self.full_top_reserved(), pinned, tail)
    }

    /// How far the rail has expanded over the canvas on `output`: 0 compact (or hidden), 1 full.
    pub fn peek_progress(&self, output: &Output) -> f64 {
        if self.rail_mode(output) == RailMode::Full {
            return 0.0;
        }
        self.rail.peeks.get(&output.name()).map_or(0.0, |p| p.at(Instant::now()))
    }

    /// How far the island is expanded: the peek, or all the way while it has more than the clock
    /// to show (pop-ups, copies, the clipboard list).
    pub fn island_expansion(&self, output: &Output) -> f64 {
        if self.rail_mode(output) == RailMode::Full {
            return 1.0;
        }
        let busy = self.popup_extension(output) > 0.0
            || self.clip_extension(output) > 0.0
            || self.clipboard.picker.as_ref().is_some_and(|p| p.output == output.name());
        if busy { 1.0 } else { self.peek_progress(output) }
    }

    /// The island where it would be at full size (the hub and pop-ups are laid out by it).
    pub fn menu_rect_full(&self, output: &Output) -> Option<Rect> {
        if !self.config.menu.enabled {
            return None;
        }
        let ws = self.output_state(output)?.workspace;
        let area = self.workspace_area(ws, output);
        let stage = &self.config.layout.stage;
        let column = (area.size.w * stage.strip_width).round();
        let m = stage.strip_margin;
        let edge = self.rail_edge(m);
        // As far from the top as the windows are, and from the screen's edge as from them.
        Some(Rectangle::new((area.loc.x + edge, area.loc.y).into(), ((column - edge - m).max(1.0), self.config.menu.height).into()))
    }

    /// The island as it shows now: full, compact (growing to full while expanded), or, hidden,
    /// sliding in from the left edge while expanded.
    pub fn menu_rect(&self, output: &Output) -> Option<Rect> {
        let full = self.menu_rect_full(output)?;
        let e = self.island_expansion(output);
        match self.rail_mode(output) {
            RailMode::Full => Some(full),
            RailMode::Compact => {
                let ws = self.output_state(output)?.workspace;
                let area = self.workspace_area(ws, output);
                let (x, w, h) = (area.loc.x + self.rail_edge(COMPACT_MARGIN), COMPACT_ISLAND, self.compact_island_height(output));
                Some(Rectangle::new((lerp(x, full.loc.x, e), full.loc.y).into(), (lerp(w, full.size.w, e), lerp(h, full.size.h, e)).into()))
            }
            RailMode::Hidden if e <= 0.0 => None,
            RailMode::Hidden => {
                let left = output_geometry(output).loc.x as f64;
                let away = full.loc.x - left + full.size.w;
                Some(Rectangle::new((full.loc.x - away * (1.0 - e), full.loc.y).into(), full.size))
            }
        }
    }

    /// The island is drawn compact (the clock as hour over minute) rather than full.
    pub fn island_compact(&self, output: &Output) -> bool {
        self.rail_mode(output) == RailMode::Compact && self.island_expansion(output) < 0.5
    }

    /// Where hovering keeps the rail expanded, or (`open` false) makes it expand: the compact
    /// column, a hidden rail's screen edge, or the whole full column once it's out.
    fn rail_region(&self, output: &Output, open: bool) -> Option<Rect> {
        let mode = self.rail_mode(output);
        if mode == RailMode::Full {
            return None;
        }
        let geo = output_geometry(output).to_f64();
        let ws = self.output_state(output)?.workspace;
        let area = self.workspace_area(ws, output);
        let right = if open {
            area.loc.x + (area.size.w * self.config.layout.stage.strip_width).round()
        } else if mode == RailMode::Compact {
            area.loc.x + self.compact_width()
        } else {
            geo.loc.x + EDGE
        };
        Some(Rectangle::new(geo.loc, (right - geo.loc.x, geo.size.h).into()))
    }

    /// The pointer moved to `pos`: over a compact rail (or a hidden one's edge) the rail
    /// expands, and folds back a moment after the pointer left.
    pub fn rail_motion(&mut self, pos: Point<f64, Logical>) {
        let over = self.outputs.iter().map(|o| o.output.clone()).find(|o| {
            let open = self.rail.peeks.get(&o.name()).is_some_and(|p| p.to > 0.0);
            self.rail_region(o, open).is_some_and(|r| r.contains(pos)) && !self.is_locked()
        });
        let hover = over.map(|o| o.name());
        if hover == self.rail.hover {
            return;
        }
        let before = std::mem::replace(&mut self.rail.hover, hover.clone());
        if let Some(name) = &hover {
            self.peek(name, true);
        }
        if let Some(name) = before.filter(|b| hover.as_ref() != Some(b)) {
            let _ = self.loop_handle.insert_source(Timer::from_duration(LEAVE), move |_, _, state| {
                let lb = &mut state.oppas;
                if lb.rail.hover.as_deref() != Some(&name) {
                    lb.peek(&name, false);
                }
                TimeoutAction::Drop
            });
        }
    }

    /// Opens or closes the peek on the output named `output`.
    fn peek(&mut self, output: &str, open: bool) {
        let now = Instant::now();
        let to = if open { 1.0 } else { 0.0 };
        let from = match self.rail.peeks.get(output) {
            Some(peek) if peek.to == to => return,
            Some(peek) => peek.at(now),
            None if !open => return,
            None => 0.0,
        };
        let from = if self.config.animations.enabled { from } else { to };
        self.rail.peeks.insert(output.to_string(), Peek { from, to, since: now });
        if let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == output) {
            self.refresh_menu();
            self.queue_redraw(&output);
        }
    }

    /// The island and rail are shown full over the canvas on `output` (hovered open).
    pub fn rail_peeking(&self, output: &Output) -> bool {
        self.rail.peeks.get(&output.name()).is_some_and(|p| p.to > 0.0)
    }

    /// The icons-only island's height on `output`: the clock and workspace, then the bell and
    /// the notifications staying on screen.
    pub fn compact_island_height(&self, _output: &Output) -> f64 {
        let state = &self.services_state.notifications;
        let bell = state.dnd || state.unread() > 0;
        let stationary = state.list.iter().filter(|n| n.mode == crate::services::state::NotifyMode::Stationary).count();
        self.config.menu.height + crate::oppmenu::menubar::compact_extra(bell, stationary)
    }

    /// The peek is opening or closing on `output` (keep drawing frames).
    pub fn rail_animating(&self, output: &Output) -> bool {
        self.rail.peeks.get(&output.name()).is_some_and(|p| p.running(Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StageConfig;

    fn work() -> Rect {
        Rectangle::new((8.0, 8.0).into(), (1712.0, 1064.0).into())
    }

    #[test]
    fn compact_tiles_are_square_and_leave_the_canvas_the_rest() {
        // gaps_out 8, a 2 px border: 6 from the screen's edge, as from the windows' borders.
        let edge = edge_margin(COMPACT_MARGIN, 8.0, 2.0);
        let width = edge + COMPACT_ISLAND + COMPACT_MARGIN;
        let full = StageParams::from(&StageConfig::default());
        let compact = StageParams {
            column: Some(width),
            strip_margin: COMPACT_MARGIN,
            thumb_spacing: COMPACT_SPACING,
            square: true,
            edge_margin: Some(edge),
            ..full
        };
        let layout = strip_layout(work(), 3, 0, &compact, 64.0, 0, false);
        assert_eq!(layout.stage.loc.x, 8.0 + width);
        assert_eq!(layout.stage.size.w, 1712.0 - width);
        let first = layout.slots[0].rect;
        assert_eq!(first.size.w, COMPACT_ISLAND, "the island's width");
        assert_eq!(first.size.w, first.size.h, "square");
        assert_eq!(first.loc.x, 6.0, "6 from the screen's edge");
        assert_eq!(layout.stage.loc.x - 2.0 - (first.loc.x + first.size.w), 6.0, "6 from a window's border");
        // The full rail keeps today's share.
        let layout = strip_layout(work(), 3, 0, &full, 64.0, 0, false);
        assert_eq!(layout.stage.loc.x, 8.0 + (1712.0f64 * 0.18).round());
    }

    #[test]
    fn the_full_rail_is_as_far_from_the_edge_as_from_the_windows() {
        assert_eq!(edge_margin(14.0, 8.0, 2.0), 4.0, "8 of the 14 are the outer gap, 2 the border");
        assert_eq!(edge_margin(14.0, 8.0, 0.0), 6.0, "without borders");
        assert_eq!(edge_margin(4.0, 8.0, 2.0), -6.0, "into the outer gap");
        assert_eq!(edge_margin(0.0, 8.0, 2.0), -8.0, "never past the screen's edge");
        let full = StageParams { edge_margin: Some(edge_margin(14.0, 8.0, 2.0)), ..StageParams::from(&StageConfig { strip_margin: 14.0, ..StageConfig::default() }) };
        let layout = strip_layout(work(), 3, 0, &full, 64.0, 0, false);
        let first = layout.slots[0].rect;
        assert_eq!(first.loc.x, 8.0 + 4.0, "12 from the screen's edge");
        assert_eq!(layout.stage.loc.x - 2.0 - (first.loc.x + first.size.w), 12.0, "12 from a window's border");
    }

    #[test]
    fn modes_cycle() {
        assert_eq!(RailMode::Full.next(), RailMode::Compact);
        assert_eq!(RailMode::Compact.next(), RailMode::Hidden);
        assert_eq!(RailMode::Hidden.next(), RailMode::Full);
    }
}
