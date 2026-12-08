//! How the menu island and the board rail show on an output: full, compact (an icon column, the
//! clock as hour over minute) or hidden (by default keeping a slim strip on the screen's edge,
//! over the canvas: the clock island, then the boards' icons). Hovering a compact rail, a hidden
//! one's strip or its screen edge expands it (the peek): a full-size overlay above the canvas,
//! whose windows stay where they are.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, Rectangle};

use super::WorkspaceId;
use super::output_geometry;
use crate::config::{RailMode, RailSide};
use crate::layout::SlotView;
use crate::layout::stage::{BandParams, Slot, StageParams, StripLayout, pinned_band, strip_layout};
use crate::layout::tiling::Rect;
use crate::irinmenu::popups::Height;
use crate::render::anim::VisualFrame;
use crate::state::Irin;

/// The icons-only island's width (its board icons are as wide), the space between it and the
/// canvas, and between the icons (logical px).
pub const COMPACT_ISLAND: f64 = 48.0;
pub const COMPACT_MARGIN: f64 = 8.0;
const COMPACT_SPACING: f64 = 8.0;
/// A hidden rail peeks out when the pointer touches the screen's edge on its side, this wide.
const EDGE: f64 = 2.0;
/// The slim strip a hidden rail keeps on the screen's edge: its width, the concave curves where
/// its islands meet the edge, the least space between its two islands and from the screen's
/// bottom (their curves included), how much shorter its clock island is than the compact one,
/// and around and between the board icons (logical px).
pub const STRIP_W: f64 = 32.0;
pub const STRIP_FILLET: f64 = 8.0;
pub const STRIP_TRIM: f64 = 2.0;
const STRIP_GAP: f64 = 2.0 * STRIP_FILLET + 10.0;
const STRIP_PAD: f64 = 4.0;
const STRIP_SPACING: f64 = 6.0;
/// The smallest a board's icon gets when many boards share the strip.
const STRIP_MIN_TILE: f64 = 12.0;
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
    /// How far each output's island reaches, as last drawn (sampled once a frame).
    motions: HashMap<String, IslandMotion>,
    /// The room each output's rail leaves under the island for one item (a pop-up, the latest
    /// copy), growing and shrinking with it.
    rooms: HashMap<String, Height>,
}

/// How far the parts of an island under its menubar reach (logical px), sampled once a frame
/// so the card, its pinned boards, the rail and hit-testing all go by the same numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IslandMotion {
    /// The notification list (Mod+N).
    pub notifs: f64,
    pub popups: f64,
    /// The latest copies, or the clipboard list (Mod+B).
    pub clips: f64,
    /// The toolbar and tray folding out.
    pub fold: f64,
    /// What of all that the rail makes room for: one item at most.
    pub room: f64,
}

impl IslandMotion {
    /// The lists, pop-ups and copies together.
    pub fn expansion(&self) -> f64 {
        self.notifs + self.popups + self.clips
    }

    fn close_to(&self, other: &IslandMotion) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() < 0.25;
        near(self.notifs, other.notifs)
            && near(self.popups, other.popups)
            && near(self.clips, other.clips)
            && near(self.fold, other.fold)
            && near(self.room, other.room)
    }
}

/// Where an island ends for the rail, and where its pinned boards are.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IslandExtent {
    /// What the rail keeps clear from the island's top: the menubar, the room for one item, the
    /// fold-out and the pinned boards.
    pub push: f64,
    /// The pinned boards' band, the island's last part (global logical).
    pub band: Rect,
}

/// The room the rail leaves under the island: the first pop-up, else the latest copy; never the
/// lists (Mod+B, Mod+N) nor further pop-ups, which show over the rail.
pub fn room_target(first_popup: f64, copy_strip: f64) -> f64 {
    if first_popup > 0.0 { first_popup } else { copy_strip }
}

/// The pinned boards' band in the island.
fn band_params(area: Rect) -> BandParams {
    BandParams { pad: 8.0, gap: 8.0, max_h: area.size.h * 0.35 }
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

/// The slim strip a hidden rail keeps on the screen's edge, in global logical coordinates: the
/// clock island at the top (with the menu island on), then the boards' island with an icon per
/// board in rail order. Both grow out of the edge on `side`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeStrip {
    pub side: RailSide,
    pub clock: Option<Rect>,
    pub boards: Option<Rect>,
    pub tiles: Vec<Rect>,
}

impl EdgeStrip {
    /// `pos` is on one of its islands (the curves at the edge aside).
    pub fn contains(&self, pos: Point<f64, Logical>) -> bool {
        self.clock.iter().chain(self.boards.iter()).any(|r| r.contains(pos))
    }
}

/// The strip on a screen `geo` whose bars leave it `work`: the clock island `clock_h` tall (none
/// without the menu island) `top` down from the screen's top (never under a bar), then `boards`
/// icons in the middle of the space under it, smaller when they wouldn't fit there.
pub fn edge_strip_layout(geo: Rect, work: Rect, side: RailSide, top: f64, clock_h: Option<f64>, boards: usize) -> EdgeStrip {
    let x = match side {
        RailSide::Left => geo.loc.x,
        RailSide::Right => geo.loc.x + geo.size.w - STRIP_W,
    };
    let y = (geo.loc.y + top).max(work.loc.y);
    let clock = clock_h.map(|h| Rectangle::new((x, y).into(), (STRIP_W, h).into()));
    // The space left under the clock island, and how much of it the icons may take.
    let (above, below) = (clock.map_or(y, |c| c.loc.y + c.size.h), work.loc.y + work.size.h);
    let first = clock.map_or(y, |_| above + STRIP_GAP);
    let last = below - STRIP_GAP;
    let (mut tiles, mut island) = (Vec::new(), None);
    if boards > 0 {
        let n = boards as f64;
        let natural = STRIP_W - 2.0 * STRIP_PAD;
        let k = ((last - first - 2.0 * STRIP_PAD) / (n * natural + (n - 1.0) * STRIP_SPACING)).clamp(STRIP_MIN_TILE / natural, 1.0);
        let (tile, spacing) = (natural * k, STRIP_SPACING * k);
        let h = 2.0 * STRIP_PAD + n * tile + (n - 1.0) * spacing;
        let start = ((above + below - h) / 2.0).min(last - h).max(first);
        island = Some(Rectangle::new((x, start).into(), (STRIP_W, h).into()));
        tiles = (0..boards)
            .map(|i| Rectangle::new((x + (STRIP_W - tile) / 2.0, start + STRIP_PAD + i as f64 * (tile + spacing)).into(), (tile, tile).into()))
            .collect();
    }
    EdgeStrip { side, clock, boards: island, tiles }
}

impl Irin {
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

    /// The full rail's layout parameters on `output`: its side, and on the screen's side only as
    /// much margin as keeps the island and the boards as far from the edge as from the windows'
    /// borders.
    pub fn full_rail_params(&self, output: &Output) -> StageParams {
        let stage = &self.config.layout.stage;
        StageParams { edge_margin: Some(self.rail_edge(stage.strip_margin)), side: self.rail_side(output), ..StageParams::from(stage) }
    }

    /// Which side of `output` the island and the rail are on: its `[[output]] rail_side`, else
    /// `[layout.rail] side`.
    pub fn rail_side(&self, output: &Output) -> crate::config::RailSide {
        let description = crate::backend::udev::output_description(output);
        self.config.output_config(&output.name(), &description).and_then(|o| o.rail_side).unwrap_or(self.config.layout.stage.side)
    }

    /// The slim strip a hidden rail keeps on `output`'s edge (`[layout.rail] hidden_strip`),
    /// while nothing covers it: not locked, no fullscreen or maximized window up.
    pub fn edge_strip(&self, output: &Output) -> Option<EdgeStrip> {
        if self.rail_mode(output) != RailMode::Hidden || !self.config.layout.stage.hidden_strip || self.is_locked() {
            return None;
        }
        let os = self.output_state(output)?;
        let ws = self.rail_workspace(output)?;
        if !self.workspace(ws)?.has_strip {
            return None;
        }
        let covered = |ws| self.workspace(ws).is_some_and(|w| w.set().fullscreen.or(w.set().maximized).is_some());
        if covered(os.workspace) || os.special.is_some_and(covered) {
            return None;
        }
        let geo = output_geometry(output).to_f64();
        let clock = self.config.menu.enabled.then(|| self.compact_island_height(output) - STRIP_TRIM);
        let top = self.config.layout.stage.hidden_strip_top;
        Some(edge_strip_layout(geo, os.work_area.to_f64(), self.rail_side(output), top, clock, self.rail_entries(ws).len()))
    }

    /// The rail's layout parameters on `output` now (`None`: hidden).
    pub fn rail_params(&self, output: &Output) -> Option<StageParams> {
        let full = self.full_rail_params(output);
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
    /// shows (and where previews of a hidden rail's boards would be). With the island there, the
    /// pinned boards are in its band.
    pub fn full_strip_layout(&self, ws: WorkspaceId, output: &Output) -> StripLayout {
        let area = self.workspace_area(ws, output);
        let entries = self.rail_entries(ws);
        let current = self.rail_current(ws, &entries);
        let pinned = entries.iter().filter(|e| e.pinned).count();
        let tail = self.rail_tail_empty(ws, &entries);
        let params = self.full_rail_params(output);
        if self.config.menu.enabled {
            let extent = self.island_extent(ws, output, &self.island_motion(output));
            return self.island_rail(area, entries.len(), current, &params, pinned, tail, &extent);
        }
        strip_layout(area, entries.len(), current, &params, 0.0, pinned, tail)
    }

    /// The rail with the pinned boards in the island's band: the others below `extent.push`.
    /// In rail order (pinned first), as every slot user expects.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn island_rail(
        &self,
        area: Rect,
        boards: usize,
        current: usize,
        params: &StageParams,
        pinned: usize,
        tail: bool,
        extent: &IslandExtent,
    ) -> StripLayout {
        let rest = boards.saturating_sub(pinned).max(1);
        let mut layout = strip_layout(area, rest, current.saturating_sub(pinned), params, extent.push, 0, tail);
        if boards <= pinned {
            layout.slots.clear();
        }
        let aspect = layout.stage.size.w / layout.stage.size.h.max(1.0);
        let (_, rects) = pinned_band(extent.band.loc, extent.band.size.w, pinned, aspect, &band_params(area));
        let mut slots: Vec<Slot> = rects.into_iter().map(|rect| Slot { rect, tilt: 0.0, bar: false }).collect();
        slots.append(&mut layout.slots);
        layout.slots = slots;
        layout
    }

    /// How far the parts of `output`'s island reach now.
    fn island_motion_now(&self, output: &Output) -> IslandMotion {
        let mut motion = IslandMotion {
            notifs: self.notify_pick_extension(output),
            popups: self.popup_extension(output),
            clips: self.clip_extension(output),
            fold: self.fold_extension(output),
            room: 0.0,
        };
        let room = self.rail.rooms.get(&output.name()).map_or(0.0, |r| r.at(Instant::now()));
        // Never room for what isn't showing (yet).
        motion.room = room.min(motion.expansion());
        motion
    }

    /// How far the parts of `output`'s island reach, as last drawn (now, before the first frame).
    pub fn island_motion(&self, output: &Output) -> IslandMotion {
        self.rail.motions.get(&output.name()).copied().unwrap_or_else(|| self.island_motion_now(output))
    }

    /// The pinned boards' band of the island on `output` for workspace `ws`'s rail, at its top
    /// `origin`: its height and the boards' rects. None in it without the menu, on a special
    /// workspace's own rail, or while a fullscreen or maximized window covers the island.
    pub fn island_band_layout(&self, ws: WorkspaceId, output: &Output, origin: Point<f64, Logical>) -> (f64, Vec<Rect>) {
        let Some(card) = self.menu_rect_full(output) else { return (0.0, Vec::new()) };
        let Some(workspace) = self.workspace(ws) else { return (0.0, Vec::new()) };
        let set = workspace.set();
        if set.fullscreen.or(set.maximized).is_some() {
            return (0.0, Vec::new());
        }
        let pinned = self.rail_entries(ws).iter().filter(|e| e.pinned).count();
        let area = self.workspace_area(ws, output);
        let column = (area.size.w * self.config.layout.stage.strip_width).round();
        let aspect = (area.size.w - column).max(1.0) / area.size.h.max(1.0);
        pinned_band(origin, card.size.w, pinned, aspect, &band_params(area))
    }

    /// Where `output`'s island ends for workspace `ws`'s rail and where its pinned boards are,
    /// for `motion`. The band comes last: under the lists, pop-ups, copies and the fold-out.
    pub fn island_extent(&self, ws: WorkspaceId, output: &Output, motion: &IslandMotion) -> IslandExtent {
        let Some(card) = self.menu_rect_full(output) else { return IslandExtent::default() };
        let top = card.loc.y + card.size.h + motion.expansion() + motion.fold;
        let (band_h, _) = self.island_band_layout(ws, output, (card.loc.x, top).into());
        IslandExtent {
            push: card.size.h + motion.room + motion.fold + band_h,
            band: Rectangle::new((card.loc.x, top).into(), (card.size.w, band_h).into()),
        }
    }

    /// The pinned band's height in `output`'s island as it shows now: full in a full rail, as
    /// far as the peek is out in a compact or hidden one.
    pub fn island_band_now(&self, output: &Output) -> f64 {
        let scale = match self.rail_mode(output) {
            RailMode::Full => 1.0,
            _ => self.peek_progress(output),
        };
        if scale <= 0.0 {
            return 0.0;
        }
        let Some(ws) = self.rail_workspace(output) else { return 0.0 };
        self.island_band_layout(ws, output, Point::default()).0 * scale
    }

    /// The pinned boards in `output`'s island and where they show now: the rail's own pinned
    /// slots in a full rail (gliding as they move), laid out in the card's band while a compact or
    /// hidden rail peeks out. Drawn with the island, in front of it, and hit there.
    pub fn island_pinned_frames(&self, output: &Output) -> Vec<(SlotView, VisualFrame)> {
        let Some(ws) = self.rail_workspace(output) else { return Vec::new() };
        let Some(workspace) = self.workspace(ws) else { return Vec::new() };
        if !self.config.menu.enabled || !workspace.has_strip {
            return Vec::new();
        }
        if self.rail_mode(output) == RailMode::Full {
            return workspace
                .slots
                .iter()
                .filter(|s| s.pinned)
                .map(|slot| {
                    let target = VisualFrame { rect: slot.slot, tilt: slot.tilt, thumbnail: true };
                    (*slot, self.animations.slot_frame(slot.set, target))
                })
                .collect();
        }
        let band = self.island_band_now(output);
        let Some(card) = self.menu_card_rect(output) else { return Vec::new() };
        if band <= 0.0 {
            return Vec::new();
        }
        let origin = Point::from((card.loc.x, card.loc.y + card.size.h - band));
        let (_, rects) = self.island_band_layout(ws, output, origin);
        let current = workspace.strip.current;
        self.rail_entries(ws)
            .into_iter()
            .enumerate()
            .filter(|(_, e)| e.pinned)
            .zip(rects)
            .filter_map(|((position, entry), rect)| {
                let ghost = (entry.owner != ws).then_some(entry.owner);
                let set = self.workspace(entry.owner)?.strip.sets.get(entry.index)?;
                let view = SlotView {
                    set: entry.set,
                    index: position,
                    slot: rect,
                    tilt: 0.0,
                    current: ghost.is_none() && entry.index == current,
                    empty: set.is_empty(),
                    pinned: true,
                    ghost,
                    bar: false,
                };
                Some((view, VisualFrame { rect, tilt: 0.0, thumbnail: true }))
            })
            .collect()
    }

    /// Once a frame, before drawing `output`: samples its island, and when that moved the
    /// pinned boards or the rail's room, lays the rail out again (following it frame by frame,
    /// without starting slot animations of its own).
    pub fn follow_island(&mut self, output: &Output) {
        let motion = self.island_motion_now(output);
        let before = self.rail.motions.insert(output.name(), motion);
        if before.is_some_and(|b| b.close_to(&motion)) {
            return;
        }
        if !self.config.menu.enabled || self.rail_mode(output) != RailMode::Full {
            return;
        }
        let Some(ws) = self.rail_workspace(output) else { return };
        let new = self.island_extent(ws, output, &motion);
        if let Some(before) = before {
            let old = self.island_extent(ws, output, &before);
            let near = |a: f64, b: f64| (a - b).abs() < 0.25;
            if near(old.push, new.push) && near(old.band.loc.y, new.band.loc.y) {
                return;
            }
        }
        tracing::trace!(output = %output.name(), push = new.push, band = new.band.loc.y, "the rail follows the island");
        self.arrange_output_as(output, super::ops::SlotMotion::Follow);
    }

    /// Sizes each output's room under its island: the first pop-up, else the latest copy.
    pub fn plan_room(&mut self) {
        let now = Instant::now();
        let animate = self.config.animations.enabled;
        let showing = self.popups_showing();
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            let first = if showing.as_ref() == Some(&output) { self.notify_popups.first } else { 0.0 };
            let target = room_target(first, self.copy_strip(&output));
            let room = self.rail.rooms.entry(output.name()).or_default();
            let before = room.to;
            room.set(target, now, animate);
            if (before - target).abs() >= 0.5 {
                self.queue_redraw(&output);
            }
        }
    }

    /// What `irin msg outputs` says of the island: the card, what the rail keeps clear, the
    /// pinned band and the room for one item.
    pub fn island_snapshot(&self, output: &Output) -> serde_json::Value {
        let card = self.menu_card_rect(output);
        let motion = self.island_motion(output);
        let extent = self.rail_workspace(output).map(|ws| self.island_extent(ws, output, &motion));
        let rect = |r: Rect| [r.loc.x, r.loc.y, r.size.w, r.size.h];
        serde_json::json!({
            "card": card.map(rect),
            "push": extent.map(|e| e.push),
            "band": extent.map(|e| rect(e.band)),
            "room": motion.room,
            "expansion": motion.expansion(),
            "fold": motion.fold,
        })
    }

    /// The room under `output`'s island is growing or shrinking (keep drawing frames).
    pub fn room_animating(&self, output: &Output) -> bool {
        self.rail.rooms.get(&output.name()).is_some_and(|r| r.running(Instant::now()))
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
            || self.notify_pick_extension(output) > 0.0
            || self.clipboard.picker.as_ref().is_some_and(|p| p.output == output.name())
            || self.notify_popups.pick.as_ref().is_some_and(|p| p.output == output.name());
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
        let w = (column - edge - m).max(1.0);
        // As far from the top as the windows are, and from the screen's edge as from them (the
        // left edge, or the right).
        let x = match self.rail_side(output) {
            crate::config::RailSide::Left => area.loc.x + edge,
            crate::config::RailSide::Right => area.loc.x + area.size.w - edge - w,
        };
        Some(Rectangle::new((x, area.loc.y).into(), (w, self.config.menu.height).into()))
    }

    /// The island as it shows now: full, compact (growing to full while expanded), or, hidden,
    /// sliding in from the screen's edge on its side while expanded.
    pub fn menu_rect(&self, output: &Output) -> Option<Rect> {
        let full = self.menu_rect_full(output)?;
        let e = self.island_expansion(output);
        match self.rail_mode(output) {
            RailMode::Full => Some(full),
            RailMode::Compact => {
                let ws = self.output_state(output)?.workspace;
                let area = self.workspace_area(ws, output);
                let (w, h) = (COMPACT_ISLAND, self.compact_island_height(output));
                let x = match self.rail_side(output) {
                    crate::config::RailSide::Left => area.loc.x + self.rail_edge(COMPACT_MARGIN),
                    crate::config::RailSide::Right => area.loc.x + area.size.w - self.rail_edge(COMPACT_MARGIN) - w,
                };
                // Growing toward the canvas as it expands (its outer edge stays).
                let (wide, high) = (lerp(w, full.size.w, e), lerp(h, full.size.h, e));
                let x = match self.rail_side(output) {
                    crate::config::RailSide::Left => lerp(x, full.loc.x, e),
                    crate::config::RailSide::Right => lerp(x + w, full.loc.x + full.size.w, e) - wide,
                };
                Some(Rectangle::new((x, full.loc.y).into(), (wide, high).into()))
            }
            RailMode::Hidden => {
                // Growing out of the strip's clock island: wider and taller at once, and past
                // halfway (drawn full by then) leaving the screen's edge for its place.
                if let Some(clock) = self.edge_strip(output).and_then(|s| s.clock) {
                    let (wide, high) = (lerp(clock.size.w, full.size.w, e), lerp(clock.size.h, full.size.h, e));
                    let off = ((e - 0.5) * 2.0).clamp(0.0, 1.0);
                    let x = match self.rail_side(output) {
                        RailSide::Left => lerp(clock.loc.x, full.loc.x, off),
                        RailSide::Right => lerp(clock.loc.x + clock.size.w, full.loc.x + full.size.w, off) - wide,
                    };
                    return Some(Rectangle::new((x, lerp(clock.loc.y, full.loc.y, e)).into(), (wide, high).into()));
                }
                if e <= 0.0 {
                    return None;
                }
                let geo = output_geometry(output).to_f64();
                let x = match self.rail_side(output) {
                    crate::config::RailSide::Left => {
                        let away = full.loc.x - geo.loc.x + full.size.w;
                        full.loc.x - away * (1.0 - e)
                    }
                    crate::config::RailSide::Right => {
                        let away = geo.loc.x + geo.size.w - full.loc.x;
                        full.loc.x + away * (1.0 - e)
                    }
                };
                Some(Rectangle::new((x, full.loc.y).into(), full.size))
            }
        }
    }

    /// The island is drawn compact (the clock as hour over minute) rather than full.
    pub fn island_compact(&self, output: &Output) -> bool {
        self.island_icons_only(output) && self.island_expansion(output) < 0.5
    }

    /// The island is drawn as the strip's clock island, growing out of the screen's edge.
    pub fn island_strip(&self, output: &Output) -> bool {
        self.rail_mode(output) == RailMode::Hidden && self.island_compact(output)
    }

    /// Folded, the island is icons-only (the clock as hour over minute, the bell, what stays on
    /// screen): compact, or a hidden rail's strip.
    pub fn island_icons_only(&self, output: &Output) -> bool {
        match self.rail_mode(output) {
            RailMode::Compact => true,
            RailMode::Hidden => self.edge_strip(output).is_some_and(|s| s.clock.is_some()),
            RailMode::Full => false,
        }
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
        // How far in from the screen's edge on the rail's side the region reaches.
        let reach = if open {
            (area.size.w * self.config.layout.stage.strip_width).round()
        } else if mode == RailMode::Compact {
            self.compact_width()
        } else {
            EDGE
        };
        Some(match self.rail_side(output) {
            crate::config::RailSide::Left => {
                let right = if open || mode == RailMode::Compact { area.loc.x + reach } else { geo.loc.x + reach };
                Rectangle::new(geo.loc, (right - geo.loc.x, geo.size.h).into())
            }
            crate::config::RailSide::Right => {
                let geo_right = geo.loc.x + geo.size.w;
                let left = if open || mode == RailMode::Compact { area.loc.x + area.size.w - reach } else { geo_right - reach };
                Rectangle::new((left, geo.loc.y).into(), (geo_right - left, geo.size.h).into())
            }
        })
    }

    /// The pointer moved to `pos`: over a compact rail (or a hidden one's strip or edge) the
    /// rail expands, and folds back a moment after the pointer left.
    pub fn rail_motion(&mut self, pos: Point<f64, Logical>) {
        let over = self.outputs.iter().map(|o| o.output.clone()).find(|o| {
            let open = self.rail.peeks.get(&o.name()).is_some_and(|p| p.to > 0.0);
            let strip = || self.edge_strip(o).is_some_and(|s| s.contains(pos));
            (self.rail_region(o, open).is_some_and(|r| r.contains(pos)) || strip()) && !self.is_locked()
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
                let lb = &mut state.irin;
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
        crate::irinmenu::menubar::compact_base(self.config.menu.height) + crate::irinmenu::menubar::compact_extra(bell, stationary)
    }

    /// The peek is opening or closing on `output` (keep drawing frames).
    pub fn rail_animating(&self, output: &Output) -> bool {
        self.rail.peeks.get(&output.name()).is_some_and(|p| p.running(Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn the_strip_sits_on_the_edge_its_icons_in_the_middle_under_the_clock() {
        let geo = rect(0.0, 0.0, 1920.0, 1080.0);
        let strip = edge_strip_layout(geo, geo, RailSide::Left, 100.0, Some(74.0), 3);
        // The clock island 100 px down, against the left edge, 32 px wide.
        assert_eq!(strip.clock, Some(rect(0.0, 100.0, 32.0, 74.0)));
        // Three 24 px icons, centred, 6 apart, padded, in the middle of what's under the clock.
        let boards = strip.boards.unwrap();
        assert_eq!(boards.size.h, 4.0 + 3.0 * 24.0 + 2.0 * 6.0 + 4.0);
        let middle = (174.0 + 1080.0) / 2.0;
        assert!((boards.loc.y + boards.size.h / 2.0 - middle).abs() < 1e-9);
        assert_eq!(strip.tiles.len(), 3);
        assert_eq!(strip.tiles[0], rect(4.0, boards.loc.y + 4.0, 24.0, 24.0));
        assert_eq!(strip.tiles[1].loc.y - strip.tiles[0].loc.y, 30.0);
        assert!(strip.contains((10.0, 110.0).into()) && strip.contains((10.0, boards.loc.y + 1.0).into()));
        assert!(!strip.contains((40.0, 110.0).into()) && !strip.contains((10.0, 300.0).into()));
        // The top margin as configured.
        assert_eq!(edge_strip_layout(geo, geo, RailSide::Left, 60.0, Some(74.0), 1).clock.unwrap().loc.y, 60.0);
    }

    #[test]
    fn the_strip_keeps_clear_of_bars_and_mirrors_on_the_right() {
        // A 120 px bar on top and a 40 px one at the bottom of the right-hand monitor.
        let geo = rect(1920.0, 0.0, 2560.0, 1440.0);
        let work = rect(1920.0, 120.0, 2560.0, 1280.0);
        let strip = edge_strip_layout(geo, work, RailSide::Right, 100.0, Some(74.0), 1);
        assert_eq!(strip.clock, Some(rect(1920.0 + 2560.0 - 32.0, 120.0, 32.0, 74.0)));
        assert_eq!(strip.tiles[0].loc.x, 1920.0 + 2560.0 - 32.0 + 4.0);
        let boards = strip.boards.unwrap();
        assert!((boards.loc.y + boards.size.h / 2.0 - (194.0 + 1400.0) / 2.0).abs() < 1e-9, "the middle above the bottom bar");
        // Without the menu island the icons go in the middle under the top margin; no boards, no island.
        let geo = rect(0.0, 0.0, 1920.0, 1080.0);
        let strip = edge_strip_layout(geo, geo, RailSide::Left, 100.0, None, 0);
        assert_eq!((strip.clock, strip.boards, strip.tiles.len()), (None, None, 0));
        let boards = edge_strip_layout(geo, geo, RailSide::Left, 100.0, None, 2).boards.unwrap();
        assert!((boards.loc.y + boards.size.h / 2.0 - 590.0).abs() < 1e-9);
    }

    #[test]
    fn many_boards_shrink_to_fit_the_strip() {
        let geo = rect(0.0, 0.0, 1280.0, 720.0);
        let strip = edge_strip_layout(geo, geo, RailSide::Left, 100.0, Some(74.0), 20);
        let boards = strip.boards.unwrap();
        // Between the islands' gap under the clock and as much above the bottom.
        assert!(boards.loc.y >= 174.0 + STRIP_GAP - 1e-9);
        assert!(boards.loc.y + boards.size.h <= 720.0 - STRIP_GAP + 1e-9);
        let side = strip.tiles[0].size.w;
        assert!((STRIP_MIN_TILE..24.0).contains(&side));
        // Still centred and in order.
        assert!((strip.tiles[0].loc.x - (32.0 - side) / 2.0).abs() < 1e-9);
        assert!(strip.tiles.windows(2).all(|w| w[1].loc.y > w[0].loc.y + side));
        // Past the smallest they stay that size, from under the clock island down.
        let strip = edge_strip_layout(geo, geo, RailSide::Left, 100.0, Some(74.0), 200);
        assert_eq!(strip.tiles[0].size.w, STRIP_MIN_TILE);
        assert_eq!(strip.boards.unwrap().loc.y, 174.0 + STRIP_GAP);
    }

    #[test]
    fn the_rail_makes_room_for_one_item() {
        // The first pop-up, else the latest copy; the lists never (they come in as 0 here).
        assert_eq!(room_target(120.0, 70.0), 120.0);
        assert_eq!(room_target(0.0, 70.0), 70.0);
        assert_eq!(room_target(0.0, 0.0), 0.0);
        let motion = IslandMotion { popups: 300.0, room: 120.0, ..IslandMotion::default() };
        // Three pop-ups showing: the rail moves for the first only.
        assert!(motion.room < motion.expansion());
        assert!(motion.close_to(&IslandMotion { popups: 300.1, ..motion }));
        assert!(!motion.close_to(&IslandMotion { fold: 2.0, ..motion }));
    }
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
