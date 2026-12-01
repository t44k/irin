//! The full-screen choosers over the blurred screen: Alt+Tab's windows (the switcher) and
//! Super+Tab's boards (the overview). While one is open it has the keyboard (no app has it, so
//! none sees the modifiers come and go), the pointer only picks in it, and letting go of the
//! modifiers that opened it goes to what's picked.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::desktop::PopupManager;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::seat::WaylandFocus;

use super::WindowId;
use super::overview::Overview;
use super::switcher::Switcher;
use crate::config::action::{OverviewCmd, SwitcherCmd};
use crate::config::keys::Mods;
use crate::render::thumbnail::Thumbnail;
use crate::state::{Oppas, State};

/// Nothing shows for this long after opening: a quick Alt+Tab switches without a flash.
pub const DELAY: Duration = Duration::from_millis(100);
const FADE_IN: Duration = Duration::from_millis(140);
const FADE_OUT: Duration = Duration::from_millis(160);
/// How long the selection and the scrolling take to glide to a new place.
const GLIDE: Duration = Duration::from_millis(200);

/// A value easing to where it was last sent (an index: the views lay out fractions of one).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    from: f64,
    to: f64,
    since: Option<Instant>,
}

impl Glide {
    pub fn at(value: f64) -> Glide {
        Glide { from: value, to: value, since: None }
    }

    /// Glides from where it is now to `to`.
    pub fn set(&mut self, to: f64, now: Instant) {
        if to == self.to {
            return;
        }
        self.from = self.value(now);
        self.to = to;
        self.since = Some(now);
    }

    pub fn value(&self, now: Instant) -> f64 {
        let Some(since) = self.since else { return self.to };
        let t = (now.saturating_duration_since(since).as_secs_f64() / GLIDE.as_secs_f64()).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3))
    }

    pub fn running(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| now.saturating_duration_since(since) < GLIDE)
    }
}

#[derive(Debug)]
pub enum OverlayKind {
    Switcher {
        switcher: Switcher,
        /// The selection, gliding between entries.
        ring: Glide,
    },
    Overview {
        overview: Overview,
        /// The selected column, gliding between columns.
        col: Glide,
        /// Each column's middle row, gliding as it slides.
        rows: Vec<Glide>,
    },
}

#[derive(Debug)]
pub struct Overlay {
    pub output: Output,
    /// The modifiers held when it opened: letting go of them goes to what's picked. None
    /// (opened over IPC): it stays until Enter or Escape.
    pub hold: Mods,
    pub kind: OverlayKind,
    pub opened: Instant,
    /// Closing: since when, and how much it showed then.
    pub closing: Option<(Instant, f64)>,
    /// The windows' offscreen copies, at the size it shows them (the rail's are another size).
    pub thumbs: HashMap<WindowId, Thumbnail>,
}

impl Overlay {
    /// How much it shows: nothing during the first moment, then fading in; fading out once
    /// closed.
    pub fn shown(&self, now: Instant) -> f64 {
        let ease = |start: Instant, length: Duration| {
            let t = (now.saturating_duration_since(start).as_secs_f64() / length.as_secs_f64()).clamp(0.0, 1.0);
            1.0 - (1.0 - t).powi(2)
        };
        match self.closing {
            Some((since, from)) => from * (1.0 - ease(since, FADE_OUT)),
            None if now < self.opened + DELAY => 0.0,
            None => ease(self.opened + DELAY, FADE_IN),
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        let fading = match self.closing {
            Some((since, _)) => now.saturating_duration_since(since) < FADE_OUT,
            None => now < self.opened + DELAY + FADE_IN && now >= self.opened + DELAY,
        };
        fading
            || match &self.kind {
                OverlayKind::Switcher { ring, .. } => ring.running(now),
                OverlayKind::Overview { col, rows, .. } => col.running(now) || rows.iter().any(|r| r.running(now)),
            }
    }
}

impl Oppas {
    /// The open overlay (not one fading out after closing).
    pub fn overlay_active(&self) -> Option<&Overlay> {
        self.overlay.as_ref().filter(|o| o.closing.is_none())
    }

    pub fn overlay_open(&self) -> bool {
        self.overlay_active().is_some()
    }

    /// Whether the overlay is drawn on `output` and still changing (fading, gliding).
    pub fn overlay_animating(&self, output: &Output) -> bool {
        self.overlay.as_ref().is_some_and(|o| o.output == *output && o.animating(Instant::now()))
    }

    /// Opens the overlay on the active output. Not while locked, or while a layer surface picks
    /// something over everything (slurp).
    fn open_overlay(&mut self, kind: OverlayKind) -> bool {
        if self.is_locked() || self.overlay_grab() {
            return false;
        }
        let Some(output) = self.active_output() else { return false };
        self.close_launcher();
        self.close_panel();
        self.close_tray_menu();
        self.close_picker();
        let held = self.seat.get_keyboard().map(|k| Mods::from_state(&k.modifier_state())).unwrap_or_default();
        let hold = Mods { shift: false, ..held };
        // The copies of one fading out are still good.
        let thumbs = self.overlay.take().map(|o| o.thumbs).unwrap_or_default();
        let now = Instant::now();
        self.overlay = Some(Overlay { output: output.clone(), hold, kind, opened: now, closing: None, thumbs });
        // It shows after a moment, if it's still open then.
        let target = output.clone();
        let _ = self.loop_handle.insert_source(Timer::from_duration(DELAY), move |_, _, state| {
            state.oppas.queue_redraw(&target);
            TimeoutAction::Drop
        });
        // No app has the keyboard while it's open.
        self.refresh_focus();
        self.queue_redraw(&output);
        true
    }

    /// Closes the overlay; it fades out if it was showing.
    pub fn close_overlay(&mut self) {
        let now = Instant::now();
        let Some(overlay) = self.overlay.as_mut() else { return };
        if overlay.closing.is_some() {
            return;
        }
        let output = overlay.output.clone();
        let shown = overlay.shown(now);
        if shown > 0.0 {
            overlay.closing = Some((now, shown));
        } else {
            self.overlay = None;
        }
        self.refresh_focus();
        self.queue_redraw(&output);
    }

    /// Goes to what's picked and closes the overlay.
    pub fn overlay_commit(&mut self) {
        let Some(overlay) = self.overlay_active() else { return };
        enum Pick {
            Window(WindowId),
            Board(super::WorkspaceId, crate::layout::set::SetId),
            Nothing,
        }
        let pick = match &overlay.kind {
            OverlayKind::Switcher { switcher, .. } => switcher.selected_window().map_or(Pick::Nothing, Pick::Window),
            OverlayKind::Overview { overview, .. } => overview.selected().map_or(Pick::Nothing, |(ws, set)| Pick::Board(ws, set)),
        };
        self.close_overlay();
        match pick {
            Pick::Window(id) => self.switch_to_window(id),
            Pick::Board(ws, set) => self.bring_up_board(ws, set),
            Pick::Nothing => (),
        }
    }

    /// After every key: letting go of the modifiers that opened the overlay goes to what's
    /// picked. Returns whether it did.
    pub fn overlay_mods(&mut self, mods: Mods) -> bool {
        let Some(overlay) = self.overlay_active() else { return false };
        let hold = overlay.hold;
        if hold == Mods::default() {
            return false;
        }
        let held = (hold.ctrl && mods.ctrl) || (hold.alt && mods.alt) || (hold.logo && mods.logo);
        if held {
            return false;
        }
        self.overlay_commit();
        true
    }

    /// `switcher next|prev|commit|cancel`.
    pub fn switcher_cmd(&mut self, cmd: SwitcherCmd) {
        let open = self.overlay_active().map(|o| matches!(o.kind, OverlayKind::Switcher { .. }));
        let step = matches!(cmd, SwitcherCmd::Next | SwitcherCmd::Prev);
        match open {
            Some(_) if cmd == SwitcherCmd::Commit => self.overlay_commit(),
            Some(_) if cmd == SwitcherCmd::Cancel => self.close_overlay(),
            Some(true) => {
                if let Some(Overlay { kind: OverlayKind::Switcher { switcher, ring }, output, .. }) = self.overlay.as_mut() {
                    switcher.step(cmd == SwitcherCmd::Next);
                    ring.set(switcher.selected as f64, Instant::now());
                    let output = output.clone();
                    self.queue_redraw(&output);
                }
            }
            // Alt+Tab over the overview: the switcher instead, held by the same keys.
            Some(false) => {
                let hold = self.overlay_active().map(|o| o.hold);
                self.overlay = None;
                self.open_switcher(cmd == SwitcherCmd::Prev);
                if let (Some(hold), Some(o)) = (hold, self.overlay.as_mut()) {
                    o.hold = hold;
                }
            }
            None if step => self.open_switcher(cmd == SwitcherCmd::Prev),
            None => (),
        }
    }

    fn open_switcher(&mut self, backwards: bool) {
        let entries = self.recent_windows();
        if entries.is_empty() {
            return;
        }
        let focused = self.focused_window().is_some_and(|f| entries.first() == Some(&f));
        let switcher = Switcher::new(entries, focused, backwards);
        let ring = Glide::at(switcher.selected as f64);
        self.open_overlay(OverlayKind::Switcher { switcher, ring });
    }

    /// `overview next|prev|up|down|left|right|commit|cancel`.
    pub fn overview_cmd(&mut self, cmd: OverviewCmd) {
        let open = self.overlay_active().map(|o| matches!(o.kind, OverlayKind::Overview { .. }));
        match (open, cmd) {
            (Some(_), OverviewCmd::Commit) => self.overlay_commit(),
            (Some(_), OverviewCmd::Cancel) => self.close_overlay(),
            (Some(true), _) => {
                let now = Instant::now();
                if let Some(Overlay { kind: OverlayKind::Overview { overview, col, rows }, output, .. }) = self.overlay.as_mut() {
                    match cmd {
                        OverviewCmd::Next | OverviewCmd::Prev => overview.move_col(cmd == OverviewCmd::Next, true),
                        OverviewCmd::Left | OverviewCmd::Right => overview.move_col(cmd == OverviewCmd::Right, false),
                        OverviewCmd::Up | OverviewCmd::Down => overview.shift(cmd == OverviewCmd::Up),
                        OverviewCmd::Commit | OverviewCmd::Cancel => (),
                    }
                    col.set(overview.col as f64, now);
                    for (glide, column) in rows.iter_mut().zip(&overview.columns) {
                        glide.set(column.row as f64, now);
                    }
                    let output = output.clone();
                    self.queue_redraw(&output);
                }
            }
            (Some(false), _) => (),
            (None, OverviewCmd::Next | OverviewCmd::Prev) => self.open_overview(),
            (None, _) => (),
        }
    }

    fn open_overview(&mut self) {
        let (columns, col) = self.overview_columns();
        if columns.is_empty() {
            return;
        }
        let overview = Overview::new(columns, col);
        let rows = overview.columns.iter().map(|c| Glide::at(c.row as f64)).collect();
        let col = Glide::at(overview.col as f64);
        self.open_overlay(OverlayKind::Overview { overview, col, rows });
    }

    /// A window went away while the overlay may show it.
    pub fn overlay_forget_window(&mut self, id: WindowId) {
        let Some(overlay) = self.overlay.as_mut() else { return };
        overlay.thumbs.remove(&id);
        let output = overlay.output.clone();
        let mut none_left = false;
        if let OverlayKind::Switcher { switcher, ring } = &mut overlay.kind {
            switcher.remove(id);
            ring.set(switcher.selected as f64, Instant::now());
            none_left = switcher.entries.is_empty();
        }
        if none_left {
            self.close_overlay();
        }
        self.queue_redraw(&output);
    }

    /// The output the overlay shows `id` on, for its commits to redraw (it may be out of sight
    /// otherwise).
    pub fn overlay_output_for(&self, id: WindowId) -> Option<Output> {
        let overlay = self.overlay.as_ref()?;
        let listed = match &overlay.kind {
            OverlayKind::Switcher { switcher, .. } => switcher.entries.contains(&id),
            OverlayKind::Overview { .. } => true,
        };
        listed.then(|| overlay.output.clone())
    }

    /// What `oppas msg overlay` reports: what's open, what it shows and what's picked.
    pub fn overlay_snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let Some(overlay) = self.overlay_active() else { return serde_json::Value::Null };
        let h = overlay.hold;
        let hold: Vec<&str> =
            [(h.ctrl, "ctrl"), (h.alt, "alt"), (h.logo, "super")].into_iter().filter(|(held, _)| *held).map(|(_, name)| name).collect();
        let ws_name = |ws| self.workspace(ws).map(|w| w.name());
        match &overlay.kind {
            OverlayKind::Switcher { switcher, .. } => json!({
                "kind": "switcher",
                "output": overlay.output.name(),
                "hold": hold,
                "entries": switcher.entries.iter().filter_map(|id| self.window(*id)).map(|w| json!({
                    "id": w.id.0, "app_id": w.app_id, "title": w.title, "workspace": ws_name(w.workspace),
                })).collect::<Vec<_>>(),
                "selected": switcher.selected,
                "selected_id": switcher.selected_window().map(|id| id.0),
            }),
            OverlayKind::Overview { overview, .. } => json!({
                "kind": "overview",
                "output": overlay.output.name(),
                "hold": hold,
                "columns": overview.columns.iter().map(|c| json!({
                    "workspace": ws_name(c.ws), "boards": c.sets.len(), "row": c.row,
                })).collect::<Vec<_>>(),
                "col": overview.col,
            }),
        }
    }

    /// The windows the overlay on `output` shows (wherever they are).
    pub fn overlay_windows_on(&self, output: &Output) -> Vec<WindowId> {
        let Some(overlay) = self.overlay.as_ref().filter(|o| o.output == *output) else { return Vec::new() };
        match &overlay.kind {
            OverlayKind::Switcher { switcher, .. } => switcher.entries.clone(),
            OverlayKind::Overview { overview, .. } => overview
                .columns
                .iter()
                .flat_map(|c| c.sets.iter())
                .filter_map(|set| self.find_set(*set))
                .flat_map(|(_, set)| set.windows())
                .collect(),
        }
    }

    /// Drops an overlay that has faded out, and any at all once the session locks.
    pub fn overlay_tick(&mut self) {
        let now = Instant::now();
        let locked = self.is_locked();
        if let Some(overlay) = &self.overlay
            && (locked
                || (overlay.closing.is_some() && overlay.shown(now) <= 0.0)
                || !self.outputs.iter().any(|os| os.output == overlay.output))
        {
            let output = overlay.output.clone();
            self.overlay = None;
            self.queue_redraw(&output);
        }
    }
}

impl State {
    /// `switcher …` and `overview …` from a bind or IPC: an app's popup menu (and its grab on
    /// the keyboard and the pointer) goes away as the overlay opens, so the keyboard can leave
    /// the app.
    pub fn overlay_action(&mut self, action: impl FnOnce(&mut Oppas)) {
        let was_open = self.oppas.overlay_open();
        action(&mut self.oppas);
        if was_open || !self.oppas.overlay_open() {
            return;
        }
        if let Some(surface) =
            self.oppas.focused_window().and_then(|id| self.oppas.window(id)).and_then(|w| w.window.wl_surface().map(|s| s.into_owned()))
        {
            let popups: Vec<_> = PopupManager::popups_for_surface(&surface).map(|(popup, _)| popup).collect();
            for popup in popups {
                let _ = PopupManager::dismiss_popup(&surface, &popup);
            }
        }
        if let Some(keyboard) = self.oppas.seat.get_keyboard()
            && keyboard.is_grabbed()
        {
            keyboard.unset_grab(self);
        }
        if let Some(pointer) = self.oppas.seat.get_pointer()
            && pointer.is_grabbed()
        {
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), smithay::backend::input::InputTime::now());
        }
        self.oppas.refresh_focus();
    }
}
