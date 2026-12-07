//! The full-screen choosers over the blurred screen: Alt+Tab's windows (the switcher),
//! Super+Tab's boards (the overview), what a screencast shows (the share picker), and the keys
//! sheet (Mod+/, every bind in words). While one is open it has the keyboard (no app has it, so none sees the modifiers come and go), the
//! pointer only picks in it, and letting go of the modifiers that opened it goes to what's
//! picked.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::desktop::PopupManager;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::seat::WaylandFocus;

use super::WindowId;
use super::overview::Overview;
use super::share::{ShareEntry, SharePicker, xdpw_line};
use super::switcher::Switcher;
use crate::config::action::{KeysCmd, OverviewCmd, ShareCmd, SwitcherCmd};
use crate::config::keys::Mods;
use crate::render::thumbnail::Thumbnail;
use crate::state::{Oppas, State};

/// Nothing shows for this long after opening: a quick Alt+Tab switches without a flash.
pub const DELAY: Duration = Duration::from_millis(100);
const FADE_IN: Duration = Duration::from_millis(140);
const FADE_OUT: Duration = Duration::from_millis(160);
/// How long the selection and the scrolling take to glide to a new place.
const GLIDE: Duration = Duration::from_millis(200);
/// The share picker opens on the last choice when asked again within this long.
const SHARE_AGAIN: Duration = Duration::from_secs(20);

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
    Share {
        picker: SharePicker,
        /// The selection glides from the choice before (`prev`) to the selected one, 0 to 1.
        prev: usize,
        ring: Glide,
        /// The window row in view, gliding as it scrolls.
        scroll: Glide,
    },
    /// Every bind, sorted into sections: it stays until Escape, Mod+/ again or a click; any
    /// other bind closes it and runs.
    Keys { sections: Vec<crate::config::keysheet::Section> },
    /// "Quit oppas?": Y or Enter quits, N or Escape stays; `hover` is the button under the
    /// pointer (true: Quit).
    Quit { hover: Option<bool> },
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
    /// The share picker's pictures of the screens, by output name.
    pub screens: HashMap<String, Thumbnail>,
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
                OverlayKind::Share { ring, scroll, .. } => ring.running(now) || scroll.running(now),
                OverlayKind::Keys { .. } | OverlayKind::Quit { .. } => false,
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
        self.close_pickers();
        let held = self.seat.get_keyboard().map(|k| Mods::from_state(&k.modifier_state())).unwrap_or_default();
        let hold = Mods { shift: false, ..held };
        // The copies of one fading out are still good.
        let thumbs = self.overlay.take().map(|o| o.thumbs).unwrap_or_default();
        let now = Instant::now();
        self.overlay = Some(Overlay { output: output.clone(), hold, kind, opened: now, closing: None, thumbs, screens: HashMap::new() });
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
            Share(Option<String>),
            Nothing,
        }
        let pick = match &overlay.kind {
            OverlayKind::Switcher { switcher, .. } => switcher.selected_window().map_or(Pick::Nothing, Pick::Window),
            OverlayKind::Overview { overview, .. } => overview.selected().map_or(Pick::Nothing, |(ws, set)| Pick::Board(ws, set)),
            OverlayKind::Share { picker, .. } => {
                let entry = picker.selected_entry();
                let line = entry.as_ref().and_then(|entry| {
                    let identifier = match entry {
                        ShareEntry::Window(id) => self.ext_identifier(*id),
                        ShareEntry::Screen(_) => None,
                    };
                    xdpw_line(entry, identifier.as_deref())
                });
                if line.is_some() {
                    self.last_share = entry.map(|e| (e, Instant::now()));
                }
                Pick::Share(line)
            }
            OverlayKind::Keys { .. } | OverlayKind::Quit { .. } => Pick::Nothing,
        };
        self.close_overlay();
        match pick {
            Pick::Window(id) => self.switch_to_window(id),
            Pick::Board(ws, set) => self.bring_up_board(ws, set),
            // Answered once the picker has faded out, so a screen's first frame doesn't show it.
            Pick::Share(line) => {
                if let Some(pending) = self.share_pick.as_mut() {
                    pending.answer = line;
                }
            }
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

    /// Opens the share picker (for `oppas share-pick`) on the active output: every screen and
    /// every window, the screen it's on picked. It shows at once and stays until a choice or
    /// Escape (no modifiers hold it).
    pub fn open_share_picker(&mut self) -> bool {
        let mut screens: Vec<(i32, i32, String)> = self
            .outputs
            .iter()
            .map(|o| {
                let geo = super::output_geometry(&o.output);
                (geo.loc.x, geo.loc.y, o.output.name())
            })
            .collect();
        screens.sort();
        let screens = screens.into_iter().map(|(_, _, name)| name).collect();
        let active = self.active_output().map(|o| o.name());
        let mut picker = SharePicker::new(screens, self.recent_windows(), active.as_deref());
        if picker.is_empty() {
            return false;
        }
        if let Some(output) = self.active_output() {
            picker.set_cols(self.share_cols(&output));
        }
        // Asked again right after a choice (a browser's preview, then its share): it's picked
        // already, one key or click away. Never chosen for the user.
        if let Some((entry, at)) = &self.last_share
            && at.elapsed() < SHARE_AGAIN
            && let Some(index) = (0..picker.len()).find(|&i| picker.entry(i).as_ref() == Some(entry))
        {
            picker.selected = index;
        }
        let scroll = Glide::at(picker.window_row() as f64);
        let kind = OverlayKind::Share { prev: picker.selected, picker, ring: Glide::at(1.0), scroll };
        if !self.open_overlay(kind) {
            return false;
        }
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.hold = Mods::default();
            overlay.opened = Instant::now().checked_sub(DELAY).unwrap_or_else(Instant::now);
        }
        // Every screen draws once, for its picture.
        self.queue_redraw_all();
        true
    }

    /// `keys toggle|open|close`: the keys sheet on the active output.
    pub fn keys_cmd(&mut self, cmd: KeysCmd) {
        let open = matches!(self.overlay_active().map(|o| &o.kind), Some(OverlayKind::Keys { .. }));
        match (cmd, open) {
            (KeysCmd::Toggle | KeysCmd::Close, true) => self.close_overlay(),
            (KeysCmd::Toggle | KeysCmd::Open, false) => {
                let sections = crate::config::keysheet::key_sheet(&self.config);
                if !self.open_overlay(OverlayKind::Keys { sections }) {
                    return;
                }
                // It shows at once and stays once the keys are let go.
                if let Some(overlay) = self.overlay.as_mut() {
                    overlay.hold = Mods::default();
                    overlay.opened = Instant::now().checked_sub(DELAY).unwrap_or_else(Instant::now);
                }
            }
            (KeysCmd::Open, true) | (KeysCmd::Close, false) => {}
        }
    }

    /// `quit`: asks first ("Quit oppas?"), quits on a yes (`now`: at once), or stays.
    pub fn quit_cmd(&mut self, cmd: crate::config::action::QuitCmd) {
        use crate::config::action::QuitCmd;
        let asking = matches!(self.overlay_active().map(|o| &o.kind), Some(OverlayKind::Quit { .. }));
        match cmd {
            QuitCmd::Cancel => {
                if asking {
                    self.close_overlay();
                }
            }
            // Asked again while asking: that's a yes.
            QuitCmd::Ask if !asking => {
                if self.open_overlay(OverlayKind::Quit { hover: None }) {
                    // It shows at once and stays once the keys are let go.
                    if let Some(overlay) = self.overlay.as_mut() {
                        overlay.hold = Mods::default();
                        overlay.opened = Instant::now().checked_sub(DELAY).unwrap_or_else(Instant::now);
                    }
                } else if self.is_locked() {
                    // Locked, nothing can ask: it quits, as it always could from the lock screen.
                    self.quit_now();
                }
            }
            QuitCmd::Ask | QuitCmd::Now => self.quit_now(),
        }
    }

    pub fn quit_now(&mut self) {
        tracing::info!("quitting");
        self.loop_signal.stop();
    }

    /// Whether the keys sheet is up.
    pub fn keys_sheet_open(&self) -> bool {
        matches!(self.overlay_active().map(|o| &o.kind), Some(OverlayKind::Keys { .. }))
    }

    /// `share next|prev|left|right|up|down|commit|cancel`, while the share picker is open.
    pub fn share_cmd(&mut self, cmd: ShareCmd) {
        let Some(overlay) = self.overlay_active() else { return };
        if !matches!(overlay.kind, OverlayKind::Share { .. }) {
            return;
        }
        match cmd {
            ShareCmd::Commit => return self.overlay_commit(),
            ShareCmd::Cancel => return self.close_overlay(),
            _ => {}
        }
        let output = overlay.output.clone();
        let cols = self.share_cols(&output);
        let index = match self.overlay.as_mut() {
            Some(Overlay { kind: OverlayKind::Share { picker, .. }, .. }) => {
                picker.set_cols(cols);
                let mut moved = picker.clone();
                moved.command(cmd);
                moved.selected
            }
            _ => return,
        };
        self.share_select(index);
    }

    /// Picks choice `index` in the share picker, the selection gliding there.
    pub fn share_select(&mut self, index: usize) {
        let Some(Overlay { kind: OverlayKind::Share { picker, prev, ring, scroll }, output, .. }) = self.overlay.as_mut() else {
            return;
        };
        if picker.selected == index || index >= picker.len() {
            return;
        }
        let now = Instant::now();
        *prev = picker.selected;
        picker.selected = index;
        *ring = Glide::at(0.0);
        ring.set(1.0, now);
        scroll.set(picker.window_row() as f64, now);
        let output = output.clone();
        self.queue_redraw(&output);
    }

    /// Answers a waiting `oppas share-pick` with the choice made (none if it was cancelled).
    pub fn finish_share_pick(&mut self) {
        use std::io::Write;
        let Some(pending) = self.share_pick.take() else { return };
        if let Some(token) = pending.watch {
            self.loop_handle.remove(token);
        }
        let line = serde_json::json!({ "ok": true, "pick": pending.answer }).to_string();
        let _ = writeln!(&pending.stream, "{line}");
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
        if let OverlayKind::Share { picker, prev, .. } = &mut overlay.kind {
            picker.remove_window(id);
            *prev = picker.selected;
            none_left = picker.is_empty();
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
            OverlayKind::Share { picker, .. } => picker.windows.contains(&id),
            OverlayKind::Keys { .. } | OverlayKind::Quit { .. } => false,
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
            OverlayKind::Share { picker, .. } => json!({
                "kind": "share",
                "output": overlay.output.name(),
                "screens": picker.screens,
                "windows": picker.windows.iter().filter_map(|id| self.window(*id)).map(|w| json!({
                    "id": w.id.0, "app_id": w.app_id, "title": w.title, "identifier": self.ext_identifier(w.id),
                })).collect::<Vec<_>>(),
                "selected": picker.selected,
                "cols": picker.cols,
            }),
            OverlayKind::Keys { sections } => json!({
                "kind": "keys",
                "output": overlay.output.name(),
                "sections": sections.iter().map(|s| json!({
                    "title": s.title,
                    "rows": s.rows.iter().map(|r| json!({
                        "keys": r.keys.iter().map(|caps| caps.join("+")).collect::<Vec<_>>(),
                        "what": r.what,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }),
            OverlayKind::Quit { hover } => json!({ "kind": "quit", "output": overlay.output.name(), "hover": hover }),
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
            OverlayKind::Share { picker, .. } => picker.windows.clone(),
            OverlayKind::Keys { .. } | OverlayKind::Quit { .. } => Vec::new(),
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
        // The share picker is gone (chosen, cancelled, or another overlay took its place):
        // its `oppas share-pick` gets the answer.
        if self.share_pick.is_some() && !matches!(self.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::Share { .. })) {
            self.finish_share_pick();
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
