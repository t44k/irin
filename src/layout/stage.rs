//! The command center: a port of the hypr-stage Hyprland plugin
//! (`~/.custom/hypr-stage/main.cpp`, v0.4).
//!
//! One window sits on the stage (the right part of the work area). Every window, the staged one
//! included, has a live thumbnail in a strip on the left, in a fixed order. The strip is a single
//! column: the staged window's thumbnail is upright at its natural height, and the others tilt
//! further the farther they are from it (cover flow), so that every thumbnail always fits.

use smithay::utils::{Logical, Rectangle, Size};

use super::{Layout, MoveDir, Placement, Visual};
use crate::config::StageConfig;
use crate::config::action::StageCmd;
use crate::wm::WindowId;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageParams {
    pub strip_width: f64,
    pub strip_margin: f64,
    pub thumb_spacing: f64,
    /// Radians.
    pub max_tilt: f64,
}

impl From<&StageConfig> for StageParams {
    fn from(config: &StageConfig) -> Self {
        StageParams {
            strip_width: config.strip_width,
            strip_margin: config.strip_margin,
            thumb_spacing: config.thumb_spacing,
            max_tilt: config.max_tilt.to_radians(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    /// Bounding box of the (possibly tilted) thumbnail.
    pub rect: Rectangle<f64, Logical>,
    pub tilt: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StripLayout {
    pub stage: Rectangle<f64, Logical>,
    /// In strip order; empty when there is no strip.
    pub slots: Vec<Slot>,
}

/// Stage and strip slots for `n` windows anchored on `current` (`stripLayout()` in main.cpp).
///
/// The anchor thumbnail sits upright at its natural height. Thumbnails further from it are tilted
/// so that their projected height is `natural·cos(θ)`, with `θ = min(k·d, max_tilt)` for distance
/// `d`. A binary search picks the smallest common growth rate `k` for which the whole stack fits;
/// the stack is then centred vertically.
pub fn strip_layout(
    work: Rectangle<f64, Logical>,
    n: usize,
    current: usize,
    p: &StageParams,
) -> StripLayout {
    if n < 2 {
        // A lone window just fills the work area.
        return StripLayout { stage: work, slots: Vec::new() };
    }

    let strip_w = (work.size.w * p.strip_width).round();
    let stage = Rectangle::new(
        (work.loc.x + strip_w, work.loc.y).into(),
        (work.size.w - strip_w, work.size.h).into(),
    );

    let slot_w = (strip_w - 2.0 * p.strip_margin).max(1.0);
    let natural_ideal = slot_w * stage.size.h / stage.size.w;
    let budget = (work.size.h - 2.0 * p.strip_margin).max(1.0);

    // Cap the anchor height so the stack still fits with every other thumbnail at max tilt.
    let cm = p.max_tilt.cos();
    let others = (n - 1) as f64;
    let fit_natural = (budget - others * p.thumb_spacing * cm) / (1.0 + others * cm);
    let natural = natural_ideal.min(fit_natural).max(10.0);

    let cur = current.min(n - 1);
    let above = cur;
    let below = n - 1 - cur;

    // Vertical usage for growth rate k: the anchor, plus each other thumbnail's projected height
    // and its proportionally shrunk spacing.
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

    let x = work.loc.x + p.strip_margin;
    let mut slots = vec![
        Slot { rect: Rectangle::new((x, 0.0).into(), (slot_w, natural).into()), tilt: 0.0 };
        n
    ];

    // Upward from the anchor: positive tilt brings the inner (bottom) edge toward the viewer.
    let mut y_prev = 0.0;
    for d in 1..=above {
        let theta = (k * d as f64).min(p.max_tilt);
        let h = natural * theta.cos();
        let spacing = p.thumb_spacing * theta.cos();
        let y = y_prev - spacing - h;
        slots[cur - d] = Slot { rect: Rectangle::new((x, y).into(), (slot_w, h).into()), tilt: theta };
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
        slots[cur + d] = Slot { rect: Rectangle::new((x, y).into(), (slot_w, h).into()), tilt: -theta };
        y_prev = y + h;
    }
    let bottom = y_prev;

    let shift = work.loc.y + (work.size.h - (bottom - top)) / 2.0 - top;
    for slot in &mut slots {
        slot.rect.loc.y += shift;
    }

    StripLayout { stage, slots }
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

/// The box a thumbnail is drawn in: the window aspect-fit into the upright thumbnail
/// (`slot` un-tilted), then foreshortened by the tilt and centred in the slot.
pub fn thumbnail_box(
    slot: Rectangle<f64, Logical>,
    tilt: f64,
    window_size: Size<f64, Logical>,
) -> Rectangle<f64, Logical> {
    let cos = tilt.cos().max(1e-3);
    let upright = Rectangle::new(slot.loc, (slot.size.w, slot.size.h / cos).into());
    let fitted = fit_into(upright, window_size);
    let h = fitted.size.h * cos;
    Rectangle::new(
        (fitted.loc.x, slot.loc.y + (slot.size.h - h) / 2.0).into(),
        (fitted.size.w, h).into(),
    )
}

#[derive(Debug)]
pub struct StageLayout {
    entries: Vec<WindowId>,
    current: usize,
    last_staged: Option<WindowId>,
    params: StageParams,
}

impl StageLayout {
    pub fn new(config: &StageConfig) -> Self {
        StageLayout { entries: Vec::new(), current: 0, last_staged: None, params: config.into() }
    }

    fn index_of(&self, id: WindowId) -> Option<usize> {
        self.entries.iter().position(|e| *e == id)
    }

    fn set_current(&mut self, idx: usize) {
        if idx != self.current && self.current < self.entries.len() {
            self.last_staged = Some(self.entries[self.current]);
        }
        self.current = idx;
    }

    fn select(&mut self, idx: usize) -> bool {
        if idx >= self.entries.len() || idx == self.current {
            return false;
        }
        self.set_current(idx);
        true
    }

    pub fn staged(&self) -> Option<WindowId> {
        self.entries.get(self.current).copied()
    }

    pub fn last_staged(&self) -> Option<WindowId> {
        self.last_staged
    }
}

impl Layout for StageLayout {
    fn name(&self) -> &'static str {
        "stage"
    }

    fn windows(&self) -> &[WindowId] {
        &self.entries
    }

    fn add(&mut self, id: WindowId) {
        if let Some(idx) = self.index_of(id) {
            self.select(idx);
            return;
        }
        self.entries.push(id);
        self.set_current(self.entries.len() - 1);
    }

    fn remove(&mut self, id: WindowId) -> Option<WindowId> {
        let idx = self.index_of(id)?;
        self.entries.remove(idx);
        if self.last_staged == Some(id) {
            self.last_staged = None;
        }
        if self.entries.is_empty() {
            self.current = 0;
            self.last_staged = None;
            return None;
        }
        // Stage the previously staged window if it's still here, else a neighbour.
        let prev = self.last_staged.and_then(|w| self.index_of(w));
        if idx == self.current {
            self.current = prev.unwrap_or(idx.min(self.entries.len() - 1));
            if prev.is_some() {
                self.last_staged = None;
            }
        } else if idx < self.current {
            self.current -= 1;
        }
        self.staged()
    }

    fn focus(&mut self, id: WindowId) {
        if let Some(idx) = self.index_of(id) {
            self.select(idx);
        }
    }

    fn focused(&self) -> Option<WindowId> {
        self.staged()
    }

    fn arrange(&self, area: Rectangle<f64, Logical>) -> Vec<Placement> {
        let n = self.entries.len();
        let layout = strip_layout(area, n, self.current, &self.params);
        self.entries
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let visual = match layout.slots.get(i) {
                    None => Visual::Normal,
                    Some(slot) if i == self.current => Visual::StagedWithCopy { slot: slot.rect },
                    Some(slot) => Visual::Thumbnail { slot: slot.rect, tilt: slot.tilt },
                };
                Placement { id, rect: layout.stage, visual }
            })
            .collect()
    }

    fn predict_size(&self, area: Rectangle<f64, Logical>) -> Size<i32, Logical> {
        let n = self.entries.len() + 1;
        let stage = strip_layout(area, n, n - 1, &self.params).stage;
        Size::from((stage.size.w.round() as i32, stage.size.h.round() as i32))
    }

    fn stage_cmd(&mut self, cmd: StageCmd) -> bool {
        let n = self.entries.len();
        if n == 0 {
            return false;
        }
        match cmd {
            StageCmd::CycleNext => n > 1 && self.select((self.current + 1) % n),
            StageCmd::CyclePrev => n > 1 && self.select((self.current + n - 1) % n),
            StageCmd::ToggleLast => match self.last_staged.and_then(|w| self.index_of(w)) {
                Some(idx) => self.select(idx),
                None => false,
            },
            StageCmd::Select(pos) => pos >= 1 && pos <= n && self.select(pos - 1),
        }
    }

    fn move_window(&mut self, id: WindowId, dir: MoveDir) -> bool {
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        let other = match dir {
            MoveDir::Up if idx > 0 => idx - 1,
            MoveDir::Down if idx + 1 < self.entries.len() => idx + 1,
            _ => return false,
        };
        let staged = self.staged();
        self.entries.swap(idx, other);
        if let Some(staged) = staged {
            self.current = self.index_of(staged).unwrap_or(self.current);
        }
        true
    }

    fn set_config(&mut self, config: &StageConfig) {
        self.params = config.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> StageParams {
        (&StageConfig::default()).into()
    }

    fn work() -> Rectangle<f64, Logical> {
        // eDP-1 at scale 1.666667 minus a 36 px bar.
        Rectangle::new((0.0, 36.0).into(), (1728.0, 1044.0).into())
    }

    #[test]
    fn single_window_fills_the_work_area() {
        let layout = strip_layout(work(), 1, 0, &params());
        assert_eq!(layout.stage, work());
        assert!(layout.slots.is_empty());
    }

    #[test]
    fn stack_always_fits_and_is_centred() {
        let p = params();
        let w = work();
        for n in 2..=40 {
            for current in [0, n / 2, n - 1] {
                let layout = strip_layout(w, n, current, &p);
                assert_eq!(layout.slots.len(), n);
                let top = layout.slots.iter().map(|s| s.rect.loc.y).fold(f64::MAX, f64::min);
                let bottom = layout
                    .slots
                    .iter()
                    .map(|s| s.rect.loc.y + s.rect.size.h)
                    .fold(f64::MIN, f64::max);
                assert!(top >= w.loc.y + p.strip_margin - 1e-6, "n={n} cur={current} top={top}");
                assert!(
                    bottom <= w.loc.y + w.size.h - p.strip_margin + 1e-6,
                    "n={n} cur={current} bottom={bottom}"
                );
                let centre = (top + bottom) / 2.0;
                assert!((centre - (w.loc.y + w.size.h / 2.0)).abs() < 1e-6);
                // Slots don't overlap and keep strip order.
                for pair in layout.slots.windows(2) {
                    assert!(pair[0].rect.loc.y + pair[0].rect.size.h <= pair[1].rect.loc.y + 1e-6);
                }
            }
        }
    }

    #[test]
    fn anchor_is_upright_and_tilt_grows_with_distance() {
        let p = params();
        let layout = strip_layout(work(), 12, 5, &p);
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
    fn few_windows_stay_upright() {
        let layout = strip_layout(work(), 3, 1, &params());
        assert!(layout.slots.iter().all(|s| s.tilt == 0.0));
        // Upright thumbnails keep the stage's aspect ratio.
        let s = layout.slots[1].rect;
        let ratio = s.size.w / s.size.h;
        let stage_ratio = layout.stage.size.w / layout.stage.size.h;
        assert!((ratio - stage_ratio).abs() < 1e-9);
    }

    #[test]
    fn stage_takes_the_rest_of_the_width() {
        let layout = strip_layout(work(), 4, 0, &params());
        assert_eq!(layout.stage.loc.x, (1728.0f64 * 0.18).round());
        assert_eq!(layout.stage.loc.x + layout.stage.size.w, 1728.0);
    }

    fn ids(n: u64) -> Vec<WindowId> {
        (1..=n).map(WindowId).collect()
    }

    #[test]
    fn new_windows_are_appended_and_staged() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(3) {
            stage.add(id);
        }
        assert_eq!(stage.windows(), ids(3).as_slice());
        assert_eq!(stage.staged(), Some(WindowId(3)));
        assert_eq!(stage.last_staged(), Some(WindowId(2)));
    }

    #[test]
    fn removal_restages_the_previous_window() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(4) {
            stage.add(id);
        }
        stage.focus(WindowId(1));
        stage.focus(WindowId(3));
        // Closing the staged window goes back to the previously staged one.
        assert_eq!(stage.remove(WindowId(3)), Some(WindowId(1)));
        // With no previous window, the neighbour at the same index takes over.
        assert_eq!(stage.remove(WindowId(1)), Some(WindowId(2)));
        assert_eq!(stage.remove(WindowId(2)), Some(WindowId(4)));
        assert_eq!(stage.remove(WindowId(4)), None);
    }

    #[test]
    fn removing_an_earlier_window_keeps_the_staged_one() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(3) {
            stage.add(id);
        }
        assert_eq!(stage.remove(WindowId(1)), Some(WindowId(3)));
        assert_eq!(stage.staged(), Some(WindowId(3)));
    }

    #[test]
    fn stage_commands() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(3) {
            stage.add(id);
        }
        assert!(stage.stage_cmd(StageCmd::CycleNext));
        assert_eq!(stage.staged(), Some(WindowId(1)));
        assert!(stage.stage_cmd(StageCmd::CyclePrev));
        assert_eq!(stage.staged(), Some(WindowId(3)));
        assert!(stage.stage_cmd(StageCmd::ToggleLast));
        assert_eq!(stage.staged(), Some(WindowId(1)));
        assert!(stage.stage_cmd(StageCmd::Select(2)));
        assert_eq!(stage.staged(), Some(WindowId(2)));
        assert!(!stage.stage_cmd(StageCmd::Select(2)));
        assert!(!stage.stage_cmd(StageCmd::Select(9)));
    }

    #[test]
    fn moving_keeps_the_staged_window() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(3) {
            stage.add(id);
        }
        assert!(stage.move_window(WindowId(3), MoveDir::Up));
        assert_eq!(stage.windows(), &[WindowId(1), WindowId(3), WindowId(2)]);
        assert_eq!(stage.staged(), Some(WindowId(3)));
        assert!(!stage.move_window(WindowId(1), MoveDir::Up));
        assert!(stage.move_window(WindowId(1), MoveDir::Down));
        assert_eq!(stage.staged(), Some(WindowId(3)));
    }

    #[test]
    fn placements_mark_the_staged_copy() {
        let mut stage = StageLayout::new(&StageConfig::default());
        for id in ids(3) {
            stage.add(id);
        }
        let placements = stage.arrange(work());
        assert!(matches!(placements[2].visual, Visual::StagedWithCopy { .. }));
        assert!(matches!(placements[0].visual, Visual::Thumbnail { .. }));
        assert!(placements.iter().all(|p| p.rect == placements[0].rect));
    }

    #[test]
    fn thumbnail_box_keeps_aspect() {
        let slot = Rectangle::new((14.0, 100.0).into(), (283.0, 100.0).into());
        let b = thumbnail_box(slot, 0.0, Size::from((1400.0, 1000.0)));
        assert!((b.size.w / b.size.h - 1.4).abs() < 1e-9);
        assert!(b.size.h <= slot.size.h + 1e-9);
    }
}
