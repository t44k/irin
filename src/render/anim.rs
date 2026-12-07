//! Animations: window moves (including thumbnail↔stage morphs), workspace slides, board slides
//! and special-workspace slides. Everything is sampled at the predicted presentation time of the
//! frame being drawn, and nothing redraws once the last animation settles. Workspace and board
//! slides can also be held where a swipe's fingers put them, and settle from there.

use std::collections::HashMap;
use std::time::Duration;

use smithay::output::Output;
use smithay::utils::{Logical, Rectangle};

use crate::config::{AnimConfig, Animations as AnimationsConfig, CurveConfig};
use crate::layout::set::SetId;
use crate::layout::{Placement, SlotView, Visual};
use crate::wm::{Mapped, WindowId, WorkspaceId};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    Bezier([f64; 4]),
    Spring { mass: f64, stiffness: f64, damping: f64 },
}

impl Curve {
    fn from_config(config: &CurveConfig) -> Curve {
        match *config {
            CurveConfig::Bezier { bezier } => Curve::Bezier(bezier),
            CurveConfig::Spring { spring } => Curve::Spring {
                mass: spring.mass.max(0.01),
                stiffness: spring.stiffness.max(0.01),
                damping: spring.damping.max(0.0),
            },
        }
    }

    /// Progress (0 → 1, springs may overshoot) after `t` seconds, and whether it settled.
    pub fn sample(&self, t: f64, duration: f64) -> (f64, bool) {
        match *self {
            Curve::Bezier(p) => {
                let x = if duration <= 0.0 { 1.0 } else { (t / duration).clamp(0.0, 1.0) };
                (bezier_y_for_x(p, x), x >= 1.0)
            }
            Curve::Spring { mass, stiffness, damping } => spring(t, mass, stiffness, damping),
        }
    }
}

/// CSS-style cubic bezier easing through (0,0), (p0,p1), (p2,p3), (1,1).
fn bezier_y_for_x(p: [f64; 4], x: f64) -> f64 {
    let bez = |t: f64, a: f64, b: f64| {
        let mt = 1.0 - t;
        3.0 * mt * mt * t * a + 3.0 * mt * t * t * b + t * t * t
    };
    let dbez = |t: f64, a: f64, b: f64| {
        let mt = 1.0 - t;
        3.0 * mt * mt * a + 6.0 * mt * t * (b - a) + 3.0 * t * t * (1.0 - b)
    };
    // Newton first, bisection as a fallback.
    let mut t = x;
    for _ in 0..8 {
        let err = bez(t, p[0], p[2]) - x;
        if err.abs() < 1e-6 {
            return bez(t, p[1], p[3]);
        }
        let d = dbez(t, p[0], p[2]);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    t = x;
    for _ in 0..40 {
        let v = bez(t, p[0], p[2]);
        if (v - x).abs() < 1e-7 {
            break;
        }
        if v < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.0;
    }
    bez(t, p[1], p[3])
}

/// Step response of a damped spring from 0 at rest to 1.
fn spring(t: f64, mass: f64, stiffness: f64, damping: f64) -> (f64, bool) {
    let w0 = (stiffness / mass).sqrt();
    let zeta = damping / (2.0 * (stiffness * mass).sqrt());
    let x = if zeta < 0.999 {
        let wd = w0 * (1.0 - zeta * zeta).sqrt();
        1.0 - (-zeta * w0 * t).exp() * ((wd * t).cos() + zeta * w0 / wd * (wd * t).sin())
    } else if zeta <= 1.001 {
        1.0 - (-w0 * t).exp() * (1.0 + w0 * t)
    } else {
        let s = (zeta * zeta - 1.0).sqrt();
        let r1 = -w0 * (zeta - s);
        let r2 = -w0 * (zeta + s);
        1.0 + (r2 * (r1 * t).exp() - r1 * (r2 * t).exp()) / (r1 - r2)
    };
    let decay = zeta.min(1.0) * w0;
    let settled = decay > 0.0 && t > (1000.0f64).ln() / decay;
    (if settled { 1.0 } else { x }, settled)
}

#[derive(Debug, Clone, Copy)]
struct Anim {
    start: Duration,
    duration: Duration,
    curve: Curve,
}

impl Anim {
    fn sample(&self, now: Duration) -> (f64, bool) {
        let t = now.saturating_sub(self.start).as_secs_f64();
        self.curve.sample(t, self.duration.as_secs_f64())
    }
}

/// How far a slide is: going by time from one point to another, or held where a swipe put it.
#[derive(Debug, Clone, Copy)]
enum Drive {
    Timed { anim: Anim, from: f64, to: f64 },
    Held(f64),
}

impl Drive {
    fn sample(&self, now: Duration) -> (f64, bool) {
        match *self {
            Drive::Timed { anim, from, to } => {
                let (p, done) = anim.sample(now);
                (from + (to - from) * p, done)
            }
            Drive::Held(p) => (p, false),
        }
    }
}

/// What a window looked like when a move started: a full rect or a thumbnail slot.
#[derive(Debug, Clone, Copy)]
pub struct VisualFrame {
    pub rect: Rectangle<f64, Logical>,
    pub tilt: f64,
    /// Drawn from the thumbnail texture (rounded) rather than live surfaces.
    pub thumbnail: bool,
}

#[derive(Debug, Clone, Copy)]
struct Move {
    from: VisualFrame,
    anim: Anim,
}

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceSlide {
    pub from: WorkspaceId,
    /// Nothing for a workspace that isn't there (yet, or at all: the swipe gives way).
    pub to: Option<WorkspaceId>,
    /// +1: the new workspace comes in from the right.
    pub direction: i32,
    pub progress: f64,
}

/// The canvas going from one board to another, up or down (a swipe).
#[derive(Debug, Clone, Copy)]
pub struct BoardSlide {
    pub workspace: WorkspaceId,
    pub from: SetId,
    /// Nothing where there's no board that way (the swipe gives way).
    pub to: Option<SetId>,
    /// +1: the new board comes in from below.
    pub direction: i32,
    pub progress: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct SpecialSlide {
    pub workspace: WorkspaceId,
    pub showing: bool,
    pub progress: f64,
}

#[derive(Debug, Default)]
pub struct Animations {
    enabled: bool,
    curves: HashMap<String, Curve>,
    windows_cfg: Option<(Curve, Duration)>,
    workspaces_cfg: Option<(Curve, Duration)>,
    special_cfg: Option<(Curve, Duration)>,
    stage_cfg: Option<(Curve, Duration)>,
    now: Duration,
    moves: HashMap<WindowId, Move>,
    slots: HashMap<SetId, Move>,
    opens: HashMap<WindowId, Anim>,
    workspace: HashMap<String, (WorkspaceId, Option<WorkspaceId>, i32, Drive)>,
    boards: HashMap<String, (WorkspaceId, SetId, Option<SetId>, i32, Drive)>,
    special: HashMap<String, (WorkspaceId, bool, Anim)>,
}

impl Animations {
    pub fn configure(&mut self, config: &AnimationsConfig) {
        self.enabled = config.enabled;
        self.curves = config.curves.iter().map(|(k, v)| (k.clone(), Curve::from_config(v))).collect();
        let resolve = |c: &AnimConfig, curves: &HashMap<String, Curve>| {
            let curve = curves.get(&c.curve).copied().unwrap_or(Curve::Bezier([0.25, 0.1, 0.25, 1.0]));
            Some((curve, Duration::from_millis(u64::from(c.ms))))
        };
        self.windows_cfg = resolve(&config.windows, &self.curves);
        self.workspaces_cfg = resolve(&config.workspaces, &self.curves);
        self.special_cfg = resolve(&config.special, &self.curves);
        self.stage_cfg = resolve(&config.stage, &self.curves);
    }

    fn anim(&self, cfg: Option<(Curve, Duration)>) -> Option<Anim> {
        if !self.enabled {
            return None;
        }
        let (curve, duration) = cfg?;
        if duration.is_zero() && matches!(curve, Curve::Bezier(_)) {
            return None;
        }
        Some(Anim { start: self.now, duration, curve })
    }

    /// Moves the clock to the frame being drawn and drops finished animations.
    pub fn advance(&mut self, now: Duration) {
        self.now = self.now.max(now);
        let now = self.now;
        self.moves.retain(|_, m| !m.anim.sample(now).1);
        self.slots.retain(|_, m| !m.anim.sample(now).1);
        self.opens.retain(|_, a| !a.sample(now).1);
        self.workspace.retain(|_, (_, _, _, d)| !d.sample(now).1);
        self.boards.retain(|_, (_, _, _, _, d)| !d.sample(now).1);
        self.special.retain(|_, (_, _, a)| !a.sample(now).1);
    }

    pub fn set_now(&mut self, now: Duration) {
        self.now = self.now.max(now);
    }

    pub fn is_running(&self, output: &Output) -> bool {
        // Window animations aren't tracked per output; any of them keeps all outputs drawing,
        // which only costs when something actually animates.
        !self.moves.is_empty()
            || !self.slots.is_empty()
            || !self.opens.is_empty()
            || self.workspace.contains_key(&output.name())
            || self.boards.contains_key(&output.name())
            || self.special.contains_key(&output.name())
    }

    pub fn window_opened(&mut self, id: WindowId) {
        if let Some(anim) = self.anim(self.windows_cfg) {
            self.opens.insert(id, anim);
        }
    }

    pub fn window_closed(&mut self, id: WindowId, _mapped: &Mapped) {
        self.moves.remove(&id);
        self.opens.remove(&id);
    }

    pub fn placement_changed(&mut self, id: WindowId, old: &Placement, new: &Placement) {
        // Tab switches snap; windows that stay in the strip move with their slot.
        match (&old.visual, &new.visual) {
            (Visual::Hidden, _) | (_, Visual::Hidden) | (Visual::Strip(_), Visual::Strip(_)) => return,
            _ => (),
        }
        let from = frame_of(old);
        let to = frame_of(new);
        if same_frame(&from, &to) {
            return;
        }
        // Morphs between strip and stage use the stage curve, other moves the window curve.
        let cfg = if from.thumbnail != to.thumbnail { self.stage_cfg } else { self.windows_cfg };
        let Some(anim) = self.anim(cfg) else { return };
        // Start from wherever the window is drawn right now if it was already moving.
        let from = self.window_frame(id, from);
        self.moves.insert(id, Move { from, anim });
    }

    /// Where a window should be drawn now, given its resting frame `target`.
    pub fn window_frame(&self, id: WindowId, target: VisualFrame) -> VisualFrame {
        let Some(m) = self.moves.get(&id) else { return target };
        let (p, _) = m.anim.sample(self.now);
        VisualFrame {
            rect: lerp_rect(m.from.rect, target.rect, p),
            tilt: m.from.tilt + (target.tilt - m.from.tilt) * p,
            thumbnail: m.from.thumbnail || target.thumbnail,
        }
    }

    pub fn is_moving(&self, id: WindowId) -> bool {
        self.moves.contains_key(&id)
    }

    /// Drops a window's move: it's drawn where it is (dragged by hand, it follows the pointer
    /// exactly).
    pub fn settle(&mut self, id: WindowId) {
        self.moves.remove(&id);
    }

    pub fn slot_changed(&mut self, set: SetId, old: &SlotView, new: &SlotView) {
        let from = VisualFrame { rect: old.slot, tilt: old.tilt, thumbnail: true };
        let to = VisualFrame { rect: new.slot, tilt: new.tilt, thumbnail: true };
        if same_frame(&from, &to) {
            return;
        }
        let Some(anim) = self.anim(self.stage_cfg) else { return };
        let from = self.slot_frame(set, from);
        self.slots.insert(set, Move { from, anim });
    }

    /// Where a strip slot should be drawn now, given its resting frame.
    pub fn slot_frame(&self, set: SetId, target: VisualFrame) -> VisualFrame {
        let Some(m) = self.slots.get(&set) else { return target };
        let (p, _) = m.anim.sample(self.now);
        VisualFrame {
            rect: lerp_rect(m.from.rect, target.rect, p),
            tilt: m.from.tilt + (target.tilt - m.from.tilt) * p,
            thumbnail: true,
        }
    }

    /// Opacity/scale factor of a window that is opening (1 when done).
    pub fn open_progress(&self, id: WindowId) -> f64 {
        self.opens.get(&id).map(|a| a.sample(self.now).0.clamp(0.0, 1.0)).unwrap_or(1.0)
    }

    pub fn workspace_switch(&mut self, output: &Output, from: WorkspaceId, to: WorkspaceId, direction: i32) {
        if let Some(anim) = self.anim(self.workspaces_cfg) {
            self.workspace.insert(output.name(), (from, Some(to), direction, Drive::Timed { anim, from: 0.0, to: 1.0 }));
        }
    }

    /// A workspace slide held at `progress`, where a swipe's fingers are.
    pub fn workspace_held(&mut self, output: &Output, from: WorkspaceId, to: Option<WorkspaceId>, direction: i32, progress: f64) {
        self.workspace.insert(output.name(), (from, to, direction, Drive::Held(progress)));
    }

    /// A workspace slide going on from `progress` to `end` (1: arrived, 0: back), as a swipe
    /// lets go.
    pub fn workspace_settle(&mut self, output: &Output, from: WorkspaceId, to: Option<WorkspaceId>, direction: i32, progress: f64, end: f64) {
        match self.anim(self.workspaces_cfg) {
            Some(anim) => {
                self.workspace.insert(output.name(), (from, to, direction, Drive::Timed { anim, from: progress, to: end }));
            }
            None => {
                self.workspace.remove(&output.name());
            }
        }
    }

    pub fn workspace_slide(&self, output: &Output) -> Option<WorkspaceSlide> {
        let (from, to, direction, drive) = self.workspace.get(&output.name())?;
        let (p, done) = drive.sample(self.now);
        (!done).then_some(WorkspaceSlide { from: *from, to: *to, direction: *direction, progress: p })
    }

    /// A board slide held at `progress`, where a swipe's fingers are.
    pub fn board_held(&mut self, output: &Output, workspace: WorkspaceId, from: SetId, to: Option<SetId>, direction: i32, progress: f64) {
        self.boards.insert(output.name(), (workspace, from, to, direction, Drive::Held(progress)));
    }

    /// A board slide going on from `progress` to `end`, as a swipe lets go.
    #[allow(clippy::too_many_arguments)]
    pub fn board_settle(&mut self, output: &Output, workspace: WorkspaceId, from: SetId, to: Option<SetId>, direction: i32, progress: f64, end: f64) {
        match self.anim(self.workspaces_cfg) {
            Some(anim) => {
                self.boards.insert(output.name(), (workspace, from, to, direction, Drive::Timed { anim, from: progress, to: end }));
            }
            None => {
                self.boards.remove(&output.name());
            }
        }
    }

    pub fn board_slide(&self, output: &Output) -> Option<BoardSlide> {
        let (workspace, from, to, direction, drive) = self.boards.get(&output.name())?;
        let (p, done) = drive.sample(self.now);
        (!done).then_some(BoardSlide { workspace: *workspace, from: *from, to: *to, direction: *direction, progress: p })
    }

    /// Drops the moves of `windows` (a swipe already shows them where they go).
    pub fn forget_moves(&mut self, windows: impl IntoIterator<Item = WindowId>) {
        for id in windows {
            self.moves.remove(&id);
        }
    }

    pub fn special_toggled(&mut self, output: &Output, workspace: WorkspaceId, showing: bool) {
        if let Some(anim) = self.anim(self.special_cfg) {
            self.special.insert(output.name(), (workspace, showing, anim));
        } else {
            self.special.remove(&output.name());
        }
    }

    pub fn special_slide(&self, output: &Output) -> Option<SpecialSlide> {
        let (workspace, showing, anim) = self.special.get(&output.name())?;
        let (p, done) = anim.sample(self.now);
        (!done).then_some(SpecialSlide { workspace: *workspace, showing: *showing, progress: p })
    }
}

/// The resting frame of a window: its rect on the stage, or its part of the slot plane.
pub fn frame_of(p: &Placement) -> VisualFrame {
    match p.visual {
        Visual::Live { .. } | Visual::Hidden => VisualFrame { rect: p.rect, tilt: 0.0, thumbnail: false },
        Visual::Strip(view) => VisualFrame { rect: view.window_box(), tilt: view.tilt, thumbnail: true },
    }
}

fn same_frame(a: &VisualFrame, b: &VisualFrame) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() < 0.5;
    a.thumbnail == b.thumbnail
        && close(a.rect.loc.x, b.rect.loc.x)
        && close(a.rect.loc.y, b.rect.loc.y)
        && close(a.rect.size.w, b.rect.size.w)
        && close(a.rect.size.h, b.rect.size.h)
        && (a.tilt - b.tilt).abs() < 1e-3
}

pub fn lerp_rect(a: Rectangle<f64, Logical>, b: Rectangle<f64, Logical>, p: f64) -> Rectangle<f64, Logical> {
    let l = |x: f64, y: f64| x + (y - x) * p;
    Rectangle::new(
        (l(a.loc.x, b.loc.x), l(a.loc.y, b.loc.y)).into(),
        (l(a.size.w, b.size.w).max(1.0), l(a.size.h, b.size.h).max(1.0)).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_endpoints_and_monotonicity() {
        let quick = [0.15, 0.0, 0.1, 1.0];
        assert!(bezier_y_for_x(quick, 0.0).abs() < 1e-6);
        assert!((bezier_y_for_x(quick, 1.0) - 1.0).abs() < 1e-6);
        let mut last = 0.0;
        for i in 1..=20 {
            let y = bezier_y_for_x(quick, i as f64 / 20.0);
            assert!(y >= last - 1e-9);
            last = y;
        }
        let linear = [0.0, 0.0, 1.0, 1.0];
        assert!((bezier_y_for_x(linear, 0.3) - 0.3).abs() < 1e-4);
    }

    #[test]
    fn spring_settles_at_one() {
        let (x0, done0) = spring(0.0, 1.0, 2000.0, 70.0);
        assert!(x0.abs() < 1e-9 && !done0);
        let (x, done) = spring(0.5, 1.0, 2000.0, 70.0);
        assert!(done && (x - 1.0).abs() < 1e-9);
        // Overdamped and critically damped springs also converge.
        assert!((spring(2.0, 1.0, 100.0, 100.0).0 - 1.0).abs() < 1e-3);
        assert!((spring(2.0, 1.0, 100.0, 20.0).0 - 1.0).abs() < 1e-3);
    }
}
