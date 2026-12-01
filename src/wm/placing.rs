//! The placement indicator: while the modifiers of the `place` binds are held (Mod+Alt by
//! default), a blurred rectangle in the accent colour shows where the next window opens. With
//! the `expand` binds' (Mod+Alt+Shift), it covers the focused tile, and grows as it expands.

use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::config::keys::Mods;
use crate::layout::tiling::Rect;
use crate::render::anim::lerp_rect;
use crate::state::Oppas;

/// How long the modifiers are held before it shows, so quick Mod+Alt+key combos don't flash it.
const DELAY: Duration = Duration::from_millis(120);
/// How long it takes to fade in or out, and to move to a new spot.
const EASE: Duration = Duration::from_millis(150);

#[derive(Debug, Default)]
pub struct Placing {
    /// Since when the modifiers are held.
    held_since: Option<Instant>,
    /// Shows without waiting for `DELAY` (a `place` action came while held).
    eager: bool,
    /// Kept up by `place show`.
    forced: bool,
    /// Kept up while the launcher opened from it is open.
    for_launcher: bool,
    /// The `expand` binds' modifiers are the ones held: it shows the focused tile's cover.
    expand: bool,
    /// The delayed show's redraw.
    timer: Option<RegistrationToken>,
    /// Whether it was meant to show at the last frame, and the fade's start.
    showing: bool,
    alpha_from: f64,
    alpha_since: Option<Instant>,
    /// The spot it moves from and to, and since when.
    rect_from: Option<Rect>,
    rect_to: Option<Rect>,
    rect_since: Option<Instant>,
}

fn ease(since: Option<Instant>, now: Instant) -> f64 {
    let Some(since) = since else { return 1.0 };
    let t = (now.saturating_duration_since(since).as_secs_f64() / EASE.as_secs_f64()).min(1.0);
    1.0 - (1.0 - t).powi(3)
}

impl Placing {
    fn alpha(&self, now: Instant) -> f64 {
        let to = if self.showing { 1.0 } else { 0.0 };
        self.alpha_from + (to - self.alpha_from) * ease(self.alpha_since, now)
    }

    fn rect(&self, now: Instant) -> Option<Rect> {
        let to = self.rect_to?;
        Some(match self.rect_from {
            Some(from) => lerp_rect(from, to, ease(self.rect_since, now)),
            None => to,
        })
    }

    fn animating(&self, now: Instant) -> bool {
        [self.alpha_since, self.rect_since].into_iter().flatten().any(|t| now.saturating_duration_since(t) < EASE)
    }
}

impl Oppas {
    /// Follows the held modifiers (after every key event): the `place` binds' modifiers held
    /// show the indicator after a moment; letting go hides it.
    pub fn placing_mods(&mut self, mods: Mods, allowed: bool) {
        // The `expand` binds' modifiers show the focused tile's cover instead.
        let expand = allowed && self.config.compiled.expand_mods == Some(mods);
        if expand != self.placing.expand {
            self.placing.expand = expand;
            self.placing_redraw();
        }
        let held = expand || (allowed && self.config.compiled.place_mods == Some(mods));
        if held == self.placing.held_since.is_some() {
            return;
        }
        if let Some(token) = self.placing.timer.take() {
            self.loop_handle.remove(token);
        }
        if held {
            self.placing.held_since = Some(Instant::now());
            self.placing.timer = self
                .loop_handle
                .insert_source(Timer::from_duration(DELAY), |_, _, state| {
                    state.oppas.placing.timer = None;
                    state.oppas.placing_redraw();
                    TimeoutAction::Drop
                })
                .ok();
        } else {
            self.placing.held_since = None;
            self.placing.eager = false;
            self.placing_redraw();
        }
    }

    /// Whether the indicator is meant to show now.
    pub fn placing_shown(&self) -> bool {
        let p = &self.placing;
        p.forced
            || (p.for_launcher && self.launcher.output.is_some())
            || self.expanding.is_some()
            || p.held_since.is_some_and(|since| p.eager || since.elapsed() >= DELAY)
    }

    /// A `place` action: shows the indicator at once while the modifiers are held.
    pub fn placing_poke(&mut self) {
        if self.placing.held_since.is_some() {
            self.placing.eager = true;
        }
        self.placing_redraw();
    }

    /// `place show|hide`: keeps the indicator up without the modifiers, or stops.
    pub fn placing_force(&mut self, on: bool) {
        self.placing.forced = on;
        self.placing_redraw();
    }

    /// The launcher is about to open: if the indicator shows, it stays while the launcher does,
    /// so the spot it marks is in view while choosing what to open there.
    pub fn placing_launcher(&mut self) {
        if self.placing_shown() {
            self.placing.for_launcher = true;
        }
    }

    /// Where the next window would open: the staged set of the workspace keyboard actions go
    /// to, on the output showing it.
    fn placement_preview(&self) -> Option<(Output, Rect)> {
        // Expanding: the focused tile's cover instead.
        if self.placing.expand || self.expanding.is_some() {
            return self.expansion_preview();
        }
        let output = self.active_output()?;
        let ws = self.focused_workspace_on(&output)?;
        let workspace = self.workspace(ws)?;
        let layout = &self.config.layout;
        Some((output, workspace.set().predict_new(workspace.tiling_area, layout.gaps_in, layout.groups.join)))
    }

    /// The indicator's rect (global logical) and opacity on `output` this frame, if it shows
    /// there; moves its fade and slide along.
    pub fn placing_frame(&mut self, output: &Output) -> Option<(Rect, f64)> {
        let now = Instant::now();
        if self.placing.for_launcher && self.launcher.output.is_none() {
            self.placing.for_launcher = false;
        }
        let shown = self.placing_shown();
        let target = self.placement_preview().filter(|(o, _)| o == output).map(|(_, r)| r);
        let p = &mut self.placing;
        if shown != p.showing {
            p.alpha_from = p.alpha(now);
            p.alpha_since = Some(now);
            p.showing = shown;
        }
        let alpha = p.alpha(now);
        let rect = target?;
        if p.rect_to != Some(rect) {
            // Slides while visible; otherwise it appears where it is.
            p.rect_from = if alpha > 0.0 { p.rect(now) } else { None };
            p.rect_to = Some(rect);
            p.rect_since = Some(now);
        }
        let rect = p.rect(now)?;
        (alpha > 0.0).then_some((rect, alpha))
    }

    /// Whether the indicator is fading or sliding (frames keep coming meanwhile).
    pub fn placing_animating(&self) -> bool {
        self.placing.animating(Instant::now())
    }

    fn placing_redraw(&mut self) {
        if let Some(output) = self.active_output() {
            self.queue_redraw(&output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_in_and_out_from_where_it_is() {
        let start = Instant::now();
        let mut p = Placing { showing: true, alpha_since: Some(start), ..Default::default() };
        assert_eq!(p.alpha(start), 0.0);
        assert!(p.animating(start));
        let mid = start + EASE / 2;
        let half = p.alpha(mid);
        assert!(half > 0.5 && half < 1.0, "eases out: {half}");
        assert_eq!(p.alpha(start + EASE), 1.0);
        assert!(!p.animating(start + EASE));
        // Hidden halfway: fades from where it got to.
        p.alpha_from = half;
        p.alpha_since = Some(mid);
        p.showing = false;
        assert_eq!(p.alpha(mid), half);
        assert_eq!(p.alpha(mid + EASE), 0.0);
    }
}
