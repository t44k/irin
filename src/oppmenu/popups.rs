//! Notifications on screen: the pop-ups at the bottom of the menubar card, their clocks, and what
//! clicking them does. The notifications themselves live in `services_state.notifications`, where
//! the notifications page reads them.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use super::menubar::{NotifyRowView, PopupAction, PopupView};
use crate::config::action::{NotifyAction, NotifyPickCmd};
use crate::services::state::{Notification, NotifyImage, NotifyMode, NotifyRecord, ReadHow, Urgency, age_label};
use crate::services::{NotifyCmd, ServiceCmd};
use crate::state::Oppas;
use crate::ui::node::text::{Fonts, Measure, PangoMeasure};
use crate::wm::WindowId;

/// Pop-up layout in logical pixels, shared by measuring and drawing.
pub const MARGIN: f64 = 8.0;
pub const PAD: f64 = 10.0;
pub const GAP: f64 = 6.0;
pub const ICON: f64 = 36.0;
pub const ACTIONS_H: f64 = 26.0;
pub const MORE_H: f64 = 24.0;
/// Room above the first pop-up and below the last.
pub const EDGE: f64 = 8.0;
pub const BODY_LINES: usize = 2;
/// The "+2 more from Slack" line at the bottom of a stack's card.
pub const MORE_IN_H: f64 = 22.0;
/// A progress bar under the body, with its gap.
pub const PROGRESS_H: f64 = 10.0;
/// A card with the gear's choice open is at least this tall.
pub const CHOOSER_H: f64 = 132.0;
/// A stack opened out shows this many of its app's at most.
const EXPANDED_MAX: usize = 4;
/// Pop-ups that couldn't show for this long (a fullscreen film, a panel left open) are left to
/// the notifications page.
const STALE: Duration = Duration::from_secs(300);
const GROW: Duration = Duration::from_millis(180);

/// Fonts of a pop-up: the app line, the summary, the body.
pub fn popup_fonts(fonts: &Fonts) -> (String, String, String) {
    (fonts.scaled(0.8, false), fonts.scaled(0.95, true), fonts.scaled(0.88, false))
}

/// The width of a pop-up's text column on a card `width` wide.
pub fn text_width(width: f64) -> f64 {
    (width - 2.0 * MARGIN - 2.0 * PAD - ICON - 10.0).max(40.0)
}

/// Between two action buttons, across and down.
pub const ACTION_GAP: f64 = 6.0;

/// Action buttons `widths` wide laid out in rows `room` wide, in order: the indices of each
/// row's buttons (one wider than the room has a row of its own).
pub fn action_rows(widths: &[f64], room: f64) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, &w) in widths.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if used + ACTION_GAP + w <= room => {
                row.push(i);
                used += ACTION_GAP + w;
            }
            _ => {
                rows.push(vec![i]);
                used = w;
            }
        }
    }
    rows
}

/// How tall `rows` rows of action buttons are.
pub fn actions_height(rows: usize) -> f64 {
    if rows == 0 { 0.0 } else { rows as f64 * ACTIONS_H + (rows - 1) as f64 * ACTION_GAP }
}

/// What a card has besides its text, for measuring it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extras {
    /// Rows of action buttons.
    pub actions: usize,
    /// The "+N more" line of a stack.
    pub more: bool,
    pub progress: bool,
}

/// A pop-up's height and how many body lines it shows, on a card `width` wide.
pub fn popup_height(measure: &mut dyn Measure, fonts: &Fonts, width: f64, summary: &str, body: &str, extras: Extras) -> (f64, usize) {
    let (app_font, summary_font, body_font) = popup_fonts(fonts);
    let app_h = measure.text(&app_font, "Ag", None, false).1;
    let summary_h = if summary.is_empty() { 0.0 } else { measure.text(&summary_font, "Ag", None, false).1 };
    let line_h = measure.text(&body_font, "Ag", None, false).1;
    let lines = if body.is_empty() {
        0
    } else {
        let h = measure.text(&body_font, body, Some(text_width(width)), true).1;
        ((h / line_h.max(1.0)).round() as usize).clamp(1, BODY_LINES)
    };
    let progress = if extras.progress { PROGRESS_H } else { 0.0 };
    let text_h = app_h + summary_h + line_h * lines as f64 + progress;
    let mut h = PAD + text_h.max(ICON) + PAD;
    if extras.actions > 0 {
        h += 8.0 + actions_height(extras.actions);
    }
    if extras.more {
        h += MORE_IN_H;
    }
    (h.ceil(), lines)
}

/// One app's pop-ups, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    pub key: String,
    pub ids: Vec<u32>,
}

/// Pop-ups (newest first, with their app's key) gathered by app, each stack where its app's
/// newest is.
pub fn stacks(popups: &[(u32, String)]) -> Vec<Stack> {
    let mut stacks: Vec<Stack> = Vec::new();
    for (id, key) in popups {
        match stacks.iter_mut().find(|s| s.key == *key) {
            Some(stack) => stack.ids.push(*id),
            None => stacks.push(Stack { key: key.clone(), ids: vec![*id] }),
        }
    }
    stacks
}

/// A card to draw: the notification it shows, how many of its app's hide behind it, and
/// whether its stack is opened out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardPlan {
    pub id: u32,
    pub more: usize,
    pub expanded: bool,
}

/// The cards for `stacks`: one per app for the first `max` apps (the stack `expanded` opened out,
/// up to four of its own), how many pop-ups wait behind them, and the pop-ups on screen (every
/// one of a shown stack: their clocks run together).
pub fn cards(stacks: &[Stack], max: usize, expanded: Option<&str>) -> (Vec<CardPlan>, usize, Vec<u32>) {
    let mut cards = Vec::new();
    let mut on_screen = Vec::new();
    for stack in stacks.iter().take(max) {
        on_screen.extend(&stack.ids);
        if expanded == Some(stack.key.as_str()) {
            let shown = stack.ids.len().min(EXPANDED_MAX);
            for (i, &id) in stack.ids[..shown].iter().enumerate() {
                let more = if i + 1 == shown { stack.ids.len() - shown } else { 0 };
                cards.push(CardPlan { id, more, expanded: true });
            }
        } else {
            cards.push(CardPlan { id: stack.ids[0], more: stack.ids.len() - 1, expanded: false });
        }
    }
    let waiting = stacks.iter().skip(max).map(|s| s.ids.len()).sum();
    (cards, waiting, on_screen)
}

/// A pop-up on screen (or waiting for it).
pub struct Popup {
    pub id: u32,
    /// When its clock runs out; `None` while stopped (not shown, under the pointer) or forever.
    until: Option<Instant>,
    /// Time left while stopped; `None`: it stays until dismissed.
    left: Option<Duration>,
    since: Instant,
    /// It has been on screen (only one never seen goes stale).
    shown: bool,
    /// What its clock running out does.
    then: Expiry,
    /// A stationary one folded away into its icon on the icons-only island.
    folded: bool,
}

/// What a pop-up's clock running out does to its notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expiry {
    /// Only the pop-up goes: the notification waits under the bell.
    Hide,
    /// The notification goes to the history, read this way.
    Retire(ReadHow),
    /// A stationary one folds into its icon on an icons-only island (and stays in full).
    Fold,
}

/// What a pop-up's end does: a temporary or transient one goes to the history, and so does a
/// normal one whose app had focus when it came (seen there).
fn expiry(n: &Notification, app_focused: bool) -> Expiry {
    match n.mode {
        NotifyMode::Stationary if n.urgency != Urgency::Critical => Expiry::Fold,
        _ if n.transient => Expiry::Retire(ReadHow::Expired),
        NotifyMode::Temporary => Expiry::Retire(ReadHow::Expired),
        NotifyMode::Normal if app_focused => Expiry::Retire(ReadHow::Focused),
        _ => Expiry::Hide,
    }
}

/// The waiting notifications a window of `app_id` getting focus makes read: its app's normal
/// ones (stationary ones wait to be dismissed, temporary ones keep their clocks).
fn read_by(list: &[Notification], app_id: &str) -> Vec<u32> {
    list.iter().filter(|n| n.mode == NotifyMode::Normal && n.matches_app_id(app_id)).map(|n| n.id).collect()
}

/// The live notification with `id`.
fn notification_of(oppas: &Oppas, id: u32) -> Option<&Notification> {
    oppas.services_state.notifications.list.iter().find(|n| n.id == id)
}

/// A pop-up that never got on screen and waited too long (a fullscreen film, a panel left
/// open) is left to the notifications page; one that stays until dismissed never is.
fn stale(popup: &Popup, now: Instant) -> bool {
    !popup.shown && popup.left.is_some() && popup.then != Expiry::Fold && now.saturating_duration_since(popup.since) >= STALE
}

/// The pop-up area's height on the card, growing and shrinking as pop-ups come and go.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Height {
    from: f64,
    pub(crate) to: f64,
    since: Option<Instant>,
}

impl Height {
    pub(crate) fn at(&self, now: Instant) -> f64 {
        let Some(since) = self.since else { return self.to };
        let t = (now.saturating_duration_since(since).as_secs_f64() / GROW.as_secs_f64()).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3))
    }

    pub(crate) fn running(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| now.saturating_duration_since(since) < GROW)
    }

    pub(crate) fn set(&mut self, to: f64, now: Instant, animate: bool) {
        if (to - self.to).abs() < 0.5 {
            return;
        }
        self.from = self.at(now);
        self.to = to;
        self.since = animate.then_some(now);
    }
}

#[derive(Default)]
pub struct Popups {
    /// Newest first.
    pub list: Vec<Popup>,
    /// Pictures sent along with notifications, by id.
    pub images: HashMap<u32, cairo::ImageSurface>,
    /// The card showing them (it keeps the area while it shrinks away).
    output: Option<String>,
    height: Height,
    timer: Option<(Instant, RegistrationToken)>,
    /// Activation tokens handed to apps with an action: honoured like a click.
    pub tokens: Vec<String>,
    measure: Option<PangoMeasure>,
    /// The next notification id (kept in the saved state).
    next_id: u32,
    /// A save is scheduled.
    save_pending: bool,
    last_sound: Option<Instant>,
    /// Read ones waiting to be added to the history file.
    pending: Vec<NotifyRecord>,
    /// Where reading the history file back goes on from (older pages lie before it).
    history_before: u64,
    /// The app whose stack is opened out (until the pointer leaves the card).
    pub expanded: Option<String>,
    /// The pop-up whose gear's choice is open.
    pub chooser: Option<u32>,
    /// The window that had focus when last looked (its app's notifications were read then).
    read_focus: Option<WindowId>,
    /// Live notifications from external plugins: which plugin, its key, its default action.
    pub plugin_notes: HashMap<u32, super::plugin_notify::PluginNote>,
    /// The last id given to a plugin's notification (they count up from `PLUGIN_IDS`).
    pub last_plugin_id: u32,
    /// The first pop-up's height on the card (the rail makes room for it).
    pub(crate) first: f64,
    /// The waiting notifications chosen from with the keys (Mod+N), its card and its height.
    pub pick: Option<NotifyPick>,
    pick_output: Option<String>,
    pick_height: Height,
}

/// The waiting notifications under the island, chosen from with the keys (Mod+N).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyPick {
    pub output: String,
    /// The chosen notification, and where it was in the list (where the choice goes when it
    /// does: new ones come in at the top).
    pub id: u32,
    pub at: usize,
    /// Which of its choices (`pick_choices`) is chosen.
    pub choice: usize,
    /// The answer being typed, while replying.
    pub reply: Option<String>,
}

/// What can be done to the chosen notification, in the order ←/→ walk them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PickChoice {
    /// Its default action (brings its app up).
    Open,
    /// One of its buttons: the action's key and label.
    Action(String, String),
    /// An answer typed in place.
    Reply,
    Dismiss,
}

impl PickChoice {
    pub fn label(&self) -> String {
        match self {
            PickChoice::Open => "Open".into(),
            PickChoice::Action(_, label) => label.clone(),
            PickChoice::Reply => "Reply".into(),
            PickChoice::Dismiss => "Dismiss".into(),
        }
    }
}

/// The chosen notification's choices: open, its buttons (not the reply one), reply if it takes
/// one, dismiss.
pub fn pick_choices(n: &Notification) -> Vec<PickChoice> {
    let mut choices = vec![PickChoice::Open];
    choices.extend(n.buttons().filter(|(key, _)| key != "inline-reply").map(|(key, label)| PickChoice::Action(key.clone(), label.clone())));
    if n.can_reply() {
        choices.push(PickChoice::Reply);
    }
    choices.push(PickChoice::Dismiss);
    choices
}

/// Where the choice is in `ids` (newest first): the notification `id` wherever it went, else
/// (gone) the one now where it was. None with none left.
pub fn resolve_pick(ids: &[u32], id: u32, at: usize) -> Option<(usize, u32)> {
    if let Some(i) = ids.iter().position(|x| *x == id) {
        return Some((i, id));
    }
    let i = at.min(ids.len().checked_sub(1)?);
    Some((i, ids[i]))
}

/// The choice before or after `choice` among `len`, stopping at the ends.
pub fn step_choice(choice: usize, len: usize, right: bool) -> usize {
    if right { (choice + 1).min(len.saturating_sub(1)) } else { choice.saturating_sub(1) }
}

/// The notification list's rows in view at once.
const NOTIFY_ROWS: usize = 6;
/// Its heading, a row, the chosen row's body and choices, between rows, and under the last.
pub(crate) const LIST_HEADER: f64 = 24.0;
pub(crate) const LIST_ROW: f64 = 44.0;
pub(crate) const LIST_BODY: f64 = 32.0;
pub(crate) const LIST_CHOICES: f64 = 36.0;
pub(crate) const LIST_GAP: f64 = 4.0;
const LIST_BOTTOM: f64 = 8.0;

/// The notification list's height for `rows`.
fn notify_area(rows: &[NotifyRowView]) -> f64 {
    if rows.is_empty() {
        return 0.0;
    }
    let heights: f64 = rows.iter().map(|r| f64::from(r.height)).sum();
    LIST_HEADER + heights + LIST_GAP * (rows.len() - 1) as f64 + LIST_BOTTOM
}

/// How many read ones a page of the history brings back.
const HISTORY_PAGE: usize = 100;

/// A sound by file name or URI, or by name in the freedesktop sound theme (falling back from
/// `message-new-instant` to `message-new` and `message`, and to the freedesktop theme).
fn sound_path(sound: &str, theme: &str) -> Option<std::path::PathBuf> {
    if let Some(path) = sound.strip_prefix("file://").or_else(|| sound.starts_with('/').then_some(sound)) {
        let path = std::path::PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let home = crate::paths::home().join(".local/share");
    let data_home = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from).unwrap_or(home);
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let roots: Vec<std::path::PathBuf> =
        std::iter::once(data_home).chain(data_dirs.split(':').filter(|d| !d.is_empty()).map(std::path::PathBuf::from)).collect();
    themed_sound(sound, theme, &roots)
}

/// A sound theme name looked up under `roots` (data directories holding `sounds/`).
fn themed_sound(sound: &str, theme: &str, roots: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    let mut names = vec![sound.to_string()];
    let mut name = sound;
    while let Some((shorter, _)) = name.rsplit_once('-') {
        names.push(shorter.to_string());
        name = shorter;
    }
    for theme in [theme, "freedesktop"] {
        for name in &names {
            for root in roots {
                for ext in ["oga", "ogg", "wav"] {
                    let path = root.join("sounds").join(theme).join("stereo").join(format!("{name}.{ext}"));
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
        }
    }
    None
}

/// The first sound player found on PATH.
fn sound_player() -> Option<&'static str> {
    static PLAYER: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PLAYER.get_or_init(|| {
        let path = std::env::var_os("PATH")?;
        ["pw-play", "paplay"].into_iter().find(|player| std::env::split_paths(&path).any(|dir| dir.join(player).is_file()))
    })
}

/// Pixels as a cairo surface.
pub(crate) fn surface(width: u32, height: u32, data: Vec<u8>) -> Option<cairo::ImageSurface> {
    let (w, h) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    let stride = cairo::Format::ARgb32.stride_for_width(width).ok()?;
    (stride == w * 4 && data.len() == (w * h * 4) as usize).then_some(())?;
    cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, w, h, stride).ok()
}

/// How long a pop-up stays; `None`: until dismissed (critical ones). A stationary one stays too,
/// but folds into its icon on an icons-only island after this long.
fn popup_timeout(config: &crate::config::NotificationsConfig, n: &Notification) -> Option<Duration> {
    if n.mode == NotifyMode::Stationary && n.urgency == Urgency::Critical {
        return None;
    }
    let base = Duration::from_secs_f64(config.timeout.clamp(1.0, 600.0));
    match n.expire_timeout {
        ms if ms > 0 => Some(Duration::from_millis(ms as u64).clamp(Duration::from_millis(1500), Duration::from_secs(600))),
        _ if n.urgency == Urgency::Low => Some(base.mul_f64(0.6)),
        _ => Some(base),
    }
}

/// What a notification's arrival does about its pop-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    Pop,
    /// No pop-up for now (not disturbing): a stationary one pops up when that ends.
    Hold,
    /// Straight into the history.
    Retire(ReadHow),
}

/// Muted ones never show; while not disturbing, only critical ones pop up, temporary ones are
/// left to the history and the rest wait.
fn on_arrival(mode: NotifyMode, dnd: bool, critical: bool) -> Arrival {
    match mode {
        NotifyMode::Mute => Arrival::Retire(ReadHow::Muted),
        _ if critical || !dnd => Arrival::Pop,
        NotifyMode::Temporary => Arrival::Retire(ReadHow::Expired),
        NotifyMode::Normal | NotifyMode::Stationary => Arrival::Hold,
    }
}

impl Oppas {
    /// A notification came, or replaced the one with its id: its mode decided, it pops up (or
    /// waits, or goes straight to the history), with a sound when it's new.
    pub fn notification_arrived(&mut self, mut notification: Notification) {
        let id = notification.id;
        notification.mode = crate::config::notify::delivery(&self.config.compiled.notify_rules, &self.config.notifications.app, &notification);
        let arrival = on_arrival(notification.mode, self.services_state.notifications.dnd, notification.urgency == Urgency::Critical);
        let timeout = popup_timeout(&self.config.notifications, &notification);
        // Plugins' ids are apart from the ones the D-Bus server hands out (seeded from this).
        if id < super::plugin_notify::PLUGIN_IDS {
            self.notify_popups.next_id = self.notify_popups.next_id.max(id.saturating_add(1));
        }
        // One with the same tag from the same app goes (volume pop-ups and the like); taking
        // its place makes no new sound either.
        let mut replacing = self.services_state.notifications.list.iter().any(|n| n.id == id);
        if let Some(tag) = notification.stack_tag.clone() {
            let older: Vec<u32> = self
                .services_state
                .notifications
                .list
                .iter()
                .filter(|n| n.id != id && n.app_name == notification.app_name && n.stack_tag.as_deref() == Some(tag.as_str()))
                .map(|n| n.id)
                .collect();
            replacing |= !older.is_empty();
            for old in older {
                self.retire(old, ReadHow::Replaced);
            }
        }
        // Pixels become a cairo surface once, kept by id, and a PNG for after a restart.
        match notification.image.take() {
            Some(NotifyImage::Pixels { width, height, data }) => {
                let saved = (!notification.transient).then(|| super::history::save_image(id, width, height, &data)).flatten();
                notification.image = saved.map(|path| NotifyImage::Path(path.display().to_string()));
                match surface(width, height, data) {
                    Some(surface) => {
                        self.notify_popups.images.insert(id, surface);
                    }
                    None => {
                        self.notify_popups.images.remove(&id);
                    }
                }
            }
            other => {
                self.notify_popups.images.remove(&id);
                notification.image = other;
            }
        }
        if !replacing && arrival == Arrival::Pop {
            self.notification_sound(&notification);
        }
        let state = &mut self.services_state.notifications;
        match state.list.iter().position(|n| n.id == id) {
            Some(i) => state.list[i] = notification,
            None => state.list.insert(0, notification),
        }
        // Too many waiting under the bell: the oldest go to the history (stationary ones stay).
        let cap = self.config.notifications.history.max(1);
        let waiting: Vec<u32> = state.list.iter().filter(|n| n.mode != NotifyMode::Stationary).map(|n| n.id).collect();
        for old in waiting.iter().skip(cap).copied().collect::<Vec<_>>() {
            self.retire(old, ReadHow::Overflow);
        }
        let focused_app = self.focused_window().and_then(|w| self.window(w)).map(|w| w.app_id.clone());
        let then = notification_of(self, id).map_or(Expiry::Hide, |n| expiry(n, focused_app.as_deref().is_some_and(|app| n.matches_app_id(app))));
        match arrival {
            Arrival::Retire(how) => {
                self.retire(id, how);
            }
            // While locked it waits for the screen to come back (popups_showing).
            Arrival::Pop => {
                self.notify_popups.list.retain(|p| p.id != id);
                self.notify_popups.list.insert(0, Popup { id, until: None, left: timeout, since: Instant::now(), shown: false, then, folded: false });
            }
            // No pop-up (not disturbing), and its app is in front: seen there already.
            Arrival::Hold if then == Expiry::Retire(ReadHow::Focused) => {
                self.retire(id, ReadHow::Focused);
            }
            Arrival::Hold => {}
        }
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// The rules changed: live notifications whose mode changes follow at once (a muted one
    /// goes, a pinned one stays, a temporary one gets its clock).
    pub fn reapply_modes(&mut self) {
        let config = &self.config;
        let changes: Vec<(u32, NotifyMode)> = self
            .services_state
            .notifications
            .list
            .iter()
            .filter_map(|n| {
                let mode = crate::config::notify::delivery(&config.compiled.notify_rules, &config.notifications.app, n);
                (mode != n.mode).then_some((n.id, mode))
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        for (id, mode) in changes {
            self.set_mode(id, mode);
        }
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// A live notification delivered another way from now on.
    fn set_mode(&mut self, id: u32, mode: NotifyMode) {
        let Some(n) = self.services_state.notifications.list.iter_mut().find(|n| n.id == id) else { return };
        n.mode = mode;
        let n = n.clone();
        let timeout = popup_timeout(&self.config.notifications, &n);
        let popup = self.notify_popups.list.iter_mut().find(|p| p.id == id);
        match (mode, popup) {
            (NotifyMode::Mute, _) => {
                self.retire(id, ReadHow::Muted);
            }
            (NotifyMode::Temporary, None) => {
                self.retire(id, ReadHow::Expired);
            }
            (_, Some(popup)) => {
                popup.then = expiry(&n, false);
                popup.folded = false;
                if popup.left.is_none() && popup.until.is_none() {
                    popup.left = timeout;
                }
            }
            (_, None) => {}
        }
    }

    /// The app took its notification back (the server told it already).
    pub fn notification_gone(&mut self, id: u32) {
        self.retire(id, ReadHow::ClosedByApp);
        self.refresh_menu();
        self.refresh_panel();
    }

    /// The focused window changed: its app's waiting notifications are read, into the history.
    pub(crate) fn read_on_focus(&mut self) {
        let focused = self.focused_window();
        if focused == self.notify_popups.read_focus {
            return;
        }
        self.notify_popups.read_focus = focused;
        let Some(app_id) = focused.and_then(|id| self.window(id)).map(|w| w.app_id.clone()) else { return };
        let read = read_by(&self.services_state.notifications.list, &app_id);
        if read.is_empty() {
            return;
        }
        for id in read {
            self.retire(id, ReadHow::Focused);
        }
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Moves a live notification into the history (`how` it was read): off the screen, the app
    /// told why, recorded (on disk too while `keep_history` is on) unless it's transient.
    pub(crate) fn retire(&mut self, id: u32, how: ReadHow) -> bool {
        let list = &mut self.services_state.notifications.list;
        let Some(n) = list.iter().position(|n| n.id == id).map(|i| list.remove(i)) else { return false };
        self.notify_popups.list.retain(|p| p.id != id);
        self.notify_popups.images.remove(&id);
        if n.plugin.is_some() {
            // A plugin's is told to its plugin, never over D-Bus.
            self.plugin_notification_event(id, serde_json::json!({ "kind": "closed", "reason": super::plugin_notify::reason_name(how) }));
            self.notify_popups.plugin_notes.remove(&id);
        } else if let Some(reason) = how.close_reason() {
            self.services.send(ServiceCmd::Notify(NotifyCmd::Closed { id, reason }));
        }
        if n.transient {
            super::history::remove_image(&n);
        } else {
            let keep = self.config.notifications.keep_history;
            // Off the record, the picture goes; the history shows the app's icon instead.
            let image = if keep {
                super::history::keep_image(&n)
            } else {
                super::history::remove_image(&n);
                None
            };
            let record = NotifyRecord::of(&n, how, chrono::Local::now().timestamp(), image);
            if keep {
                self.notify_popups.pending.push(record.clone());
            }
            self.services_state.notifications.history.insert(0, record);
        }
        self.history_changed();
        true
    }

    /// Plays the sound for a new notification: the app's, or `[notifications] sound`; none for
    /// silent ones, and only critical ones while not disturbing.
    fn notification_sound(&mut self, n: &Notification) {
        let config = &self.config.notifications;
        if n.suppress_sound || (self.services_state.notifications.dnd && n.urgency != Urgency::Critical) {
            return;
        }
        let wanted = n
            .sound_file
            .clone()
            .or_else(|| n.sound_name.clone())
            .or_else(|| Some(config.sound.clone()).filter(|s| !s.is_empty()));
        let Some(path) = wanted.and_then(|sound| sound_path(&sound, &config.sound_theme)) else { return };
        // One at a time: a burst of notifications isn't a burst of sounds.
        if self.notify_popups.last_sound.is_some_and(|at| at.elapsed() < Duration::from_millis(400)) {
            return;
        }
        let Some(player) = sound_player() else {
            tracing::debug!("notifications: no sound player (pw-play or paplay)");
            return;
        };
        self.notify_popups.last_sound = Some(Instant::now());
        crate::spawn::spawn(self, player, &[&path.display().to_string()]);
    }

    /// Saves a moment from now (changes come in bursts).
    fn history_changed(&mut self) {
        if self.notify_popups.save_pending {
            return;
        }
        self.notify_popups.save_pending = true;
        let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::from_millis(800)), |_, _, state| {
            state.oppas.save_history();
            TimeoutAction::Drop
        });
    }

    /// Writes to disk now, if anything changed: the read ones added to the history file, then
    /// the live state.
    pub fn save_history(&mut self) {
        if !self.notify_popups.save_pending {
            return;
        }
        self.notify_popups.save_pending = false;
        let pending = std::mem::take(&mut self.notify_popups.pending);
        if let Err(err) = super::history::append(&pending) {
            tracing::warn!("notification history not saved: {err}");
        }
        let state = &self.services_state.notifications;
        let live = super::history::Live {
            next_id: self.notify_popups.next_id,
            dnd: state.dnd,
            list: state.list.iter().filter(|n| !n.transient).cloned().collect(),
            ..Default::default()
        };
        if let Err(err) = super::history::save(&live) {
            tracing::warn!("notifications not saved: {err}");
        }
    }

    /// The saved notifications, at start: an older oppas's read ones are added to the history
    /// file first (and the live state saved in the new form right after).
    pub fn restore_history(&mut self, loaded: super::history::Loaded) {
        let super::history::Loaded { live, mut migrated } = loaded;
        super::history::prune_images(&live.list);
        if !migrated.is_empty() {
            super::history::migrate_images(&mut migrated);
            if let Err(err) = super::history::append(&migrated) {
                tracing::warn!("older notifications not moved to the history: {err}");
            }
            self.notify_popups.save_pending = true;
        }
        let state = &mut self.services_state.notifications;
        state.list = live.list;
        state.dnd = live.dnd;
        self.notify_popups.next_id = live.next_id;
        // Plugins' restored ones (no longer theirs to update) keep their ids.
        self.notify_popups.last_plugin_id = state.list.iter().map(|n| n.id).filter(|id| *id >= super::plugin_notify::PLUGIN_IDS).max().unwrap_or(0);
        self.notify_popups.history_before = super::history::history_len();
        state.history_more = self.notify_popups.history_before > 0;
        self.save_history();
    }

    /// The next page of the history, read back from disk.
    fn history_more(&mut self) {
        let before = self.notify_popups.history_before;
        if before == 0 {
            self.services_state.notifications.history_more = false;
            return;
        }
        match super::history::read_before(before, HISTORY_PAGE) {
            Ok((page, next)) => {
                self.services_state.notifications.history.extend(page);
                self.notify_popups.history_before = next;
                self.services_state.notifications.history_more = next > 0;
            }
            Err(err) => {
                tracing::warn!("notification history unreadable: {err}");
                self.services_state.notifications.history_more = false;
            }
        }
    }

    /// Live notifications of the app `key` (all with `None`) that `keep` picks.
    fn live_of(&self, key: Option<&str>, keep: impl Fn(&Notification) -> bool) -> Vec<u32> {
        let list = &self.services_state.notifications.list;
        list.iter().filter(|n| key.is_none_or(|k| n.app_key() == k) && keep(n)).map(|n| n.id).collect()
    }

    /// Picks an action ("default": the notification itself), with a token the app may use to
    /// bring its window up; without a default action, its window is brought up here.
    fn invoke_notification(&mut self, id: u32, action: &str) {
        let Some(n) = self.services_state.notifications.list.iter().find(|n| n.id == id).cloned() else { return };
        // An answer is typed on the notifications page, in the notification's own field.
        if action == "inline-reply" {
            self.open_panel(None, Some("notifications".into()));
            self.oppmenu.panel.focus_input(&format!("notifications/reply:{id}"));
            self.refresh_panel();
            return;
        }
        if self.plugin_invoke(&n, action) {
            // Its plugin was told (or its page opened).
        } else if n.actions.iter().any(|(key, _)| key == action) {
            let token = self.xdg_activation_state.create_external_token(None).0.to_string();
            self.notify_popups.tokens.push(token.clone());
            if self.notify_popups.tokens.len() > 16 {
                self.notify_popups.tokens.remove(0);
            }
            self.services.send(ServiceCmd::Notify(NotifyCmd::Invoke { id, action: action.to_string(), token: Some(token) }));
        } else if action == "default" {
            self.focus_app(&n);
        }
        if !n.resident {
            self.retire(id, ReadHow::Opened);
        }
    }

    /// Brings up a window of the app that sent `n`, if one is open.
    fn focus_app(&mut self, n: &Notification) {
        if let Some(id) = self.windows.iter().find(|w| n.matches_app_id(&w.app_id)).map(|w| w.id) {
            self.focus_window(id);
        }
    }

    /// `notifications …`, the page's buttons and the pop-ups' clicks.
    pub fn notify_action(&mut self, action: NotifyAction) {
        match action {
            NotifyAction::Pick(cmd) => self.notify_pick_cmd(cmd),
            NotifyAction::Dnd(on) => {
                let state = &mut self.services_state.notifications;
                state.dnd = on.unwrap_or(!state.dnd);
                if state.dnd {
                    // Pop-ups that aren't critical go: temporary ones into the history, stationary
                    // ones wait for the end of it.
                    let gone: Vec<(u32, NotifyMode)> = state
                        .list
                        .iter()
                        .filter(|n| n.urgency != Urgency::Critical && self.notify_popups.list.iter().any(|p| p.id == n.id))
                        .map(|n| (n.id, n.mode))
                        .collect();
                    self.notify_popups.list.retain(|p| !gone.iter().any(|(id, _)| *id == p.id));
                    for (id, mode) in gone {
                        if mode == NotifyMode::Temporary {
                            self.retire(id, ReadHow::Expired);
                        }
                    }
                } else {
                    // Stationary ones held back pop up now, newest first.
                    let held: Vec<Popup> = state
                        .list
                        .iter()
                        .filter(|n| n.mode == NotifyMode::Stationary && !self.notify_popups.list.iter().any(|p| p.id == n.id))
                        .map(|n| Popup { id: n.id, until: None, left: popup_timeout(&self.config.notifications, n), since: Instant::now(), shown: false, then: expiry(n, false), folded: false })
                        .collect();
                    self.notify_popups.list.splice(0..0, held);
                }
            }
            NotifyAction::Clear(app) => {
                for id in self.live_of(app.as_deref(), |_| true) {
                    self.retire(id, ReadHow::Dismissed);
                }
            }
            NotifyAction::MarkRead(app) => {
                // Stationary ones wait to be dismissed by hand.
                for id in self.live_of(app.as_deref(), |n| n.mode != NotifyMode::Stationary) {
                    self.retire(id, ReadHow::MarkedRead);
                }
            }
            NotifyAction::Dismiss(id) => {
                if let Some(id) = id.or_else(|| self.notify_popups.list.first().map(|p| p.id)) {
                    self.retire(id, ReadHow::Dismissed);
                }
            }
            NotifyAction::HistoryMore => self.history_more(),
            NotifyAction::SetMode(key, mode) => {
                let n = self.services_state.notifications.for_app(&key);
                let edits = crate::config::notify::app_mode_edits(&self.config.notifications.app, &n, mode);
                self.edit_config(&edits);
            }
            NotifyAction::ClearHistory => {
                super::history::clear();
                self.notify_popups.pending.clear();
                self.notify_popups.history_before = 0;
                let state = &mut self.services_state.notifications;
                state.history.clear();
                state.history_more = false;
            }
            NotifyAction::Invoke(id, action) => self.invoke_notification(id, &action),
            NotifyAction::Reply(id, text) => {
                if !text.is_empty() && self.services_state.notifications.list.iter().any(|n| n.id == id) {
                    let event = serde_json::json!({ "kind": "reply", "text": text.expose() });
                    if !self.plugin_notification_event(id, event) {
                        self.services.send(ServiceCmd::Notify(NotifyCmd::Reply { id, text }));
                    }
                    self.retire(id, ReadHow::Opened);
                }
            }
            NotifyAction::TakeOver => self.services.send(ServiceCmd::Notify(NotifyCmd::TakeOver)),
        }
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// The `notifications` query: the bell's count, the live ones with their mode and pop-up,
    /// and the newest of the history.
    pub fn notifications_snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let state = &self.services_state.notifications;
        let popup = |id: u32| {
            self.notify_popups.list.iter().find(|p| p.id == id).map(|p| if p.shown { "shown" } else { "waiting" })
        };
        // The list chosen from with the keys (never the reply being typed).
        let pick = self.notify_popups.pick.as_ref().map(|pick| {
            let choices: Vec<String> =
                state.list.iter().find(|n| n.id == pick.id).map(|n| pick_choices(n).iter().map(PickChoice::label).collect()).unwrap_or_default();
            json!({ "id": pick.id, "at": pick.at, "choice": pick.choice, "choices": choices, "replying": pick.reply.is_some() })
        });
        json!({
            "pick": pick,
            "unread": state.unread(),
            "dnd": state.dnd,
            "keep_history": self.config.notifications.keep_history,
            "live": state.list.iter().map(|n| json!({
                "id": n.id,
                "app": n.app_title(),
                "key": n.app_key(),
                "summary": n.summary,
                "mode": n.mode.name(),
                "popup": popup(n.id),
                "body": n.body,
                "progress": n.value,
                "plugin": n.plugin,
                "plugin_key": self.notify_popups.plugin_notes.get(&n.id).map(|note| note.key.clone()),
                "actions": n.buttons().map(|(key, label)| json!({
                    "id": key,
                    "label": label,
                    "color": n.action_colors.get(key).map(|c| c.fill.clone()),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "history": state.history.iter().take(20).map(|r| json!({
                "id": r.id,
                "key": r.app_key(),
                "summary": r.summary,
                "mode": r.mode.name(),
                "how": r.how,
            })).collect::<Vec<_>>(),
            "history_loaded": state.history.len(),
            "history_more": state.history_more,
        })
    }

    /// The output whose card shows pop-ups: the focused one.
    fn popup_output(&self) -> Option<Output> {
        self.focused_output
            .clone()
            .or_else(|| self.outputs.first().map(|o| o.output.clone()))
            .filter(|o| self.menu_rect_full(o).is_some())
    }

    /// A critical notification is waiting to be seen (it shows even over fullscreen windows).
    pub fn critical_popup(&self) -> bool {
        let list = &self.services_state.notifications.list;
        self.notify_popups.list.iter().any(|p| list.iter().any(|n| n.id == p.id && n.urgency == Urgency::Critical))
    }

    /// Where pop-ups show now: nowhere while locked or under the control center or the
    /// launcher (they wait), else the focused output's card when it's drawn.
    pub(crate) fn popups_showing(&self) -> Option<Output> {
        // The notification list (Mod+N) shows them all instead.
        let picking = self.notify_popups.pick.is_some();
        if self.is_locked() || self.oppmenu.panel.is_open() || self.launcher.output.is_some() || picking {
            return None;
        }
        self.popup_output().filter(|o| self.menu_visible(o))
    }

    /// Folded pop-ups stay away on `output`: its island is icons-only (or hidden) and not
    /// hovered open, so their icons stand for them.
    pub(crate) fn fold_here(&self, output: &Output) -> bool {
        self.rail_mode(output) != crate::config::RailMode::Full && !self.rail_peeking(output)
    }

    /// The notifications staying on screen, newest first, as the icons-only island shows them.
    pub fn stationary_icons(&self) -> Vec<super::menubar::StationaryView> {
        let state = &self.services_state.notifications;
        state
            .list
            .iter()
            .filter(|n| n.mode == NotifyMode::Stationary)
            .map(|n| super::menubar::StationaryView {
                id: n.id,
                image: n.image_src(self.notify_popups.images.contains_key(&n.id)),
                initial: n.app_title().chars().next().map(|c| c.to_ascii_uppercase()),
                critical: n.urgency == Urgency::Critical,
            })
            .collect()
    }

    /// The pop-ups by app, newest first, as `cards` takes them (without the folded ones, `fold`).
    fn popup_stacks(&self, fold: bool) -> Vec<Stack> {
        let list = &self.services_state.notifications.list;
        let keyed: Vec<(u32, String)> = self
            .notify_popups
            .list
            .iter()
            .filter(|p| !(fold && p.folded))
            .filter_map(|p| list.iter().find(|n| n.id == p.id).map(|n| (p.id, n.app_key())))
            .collect();
        stacks(&keyed)
    }

    /// The pop-ups as drawn on a card `width` wide (a card per app; the folded ones left out,
    /// `fold`), and how many more wait.
    pub fn popup_views(&mut self, width: f64, fold: bool) -> (Vec<PopupView>, usize) {
        let max = self.config.notifications.max_popups.max(1);
        let (plans, waiting, _) = cards(&self.popup_stacks(fold), max, self.notify_popups.expanded.as_deref());
        let fonts = Fonts::new(&self.config.ui);
        let mut measure = self.notify_popups.measure.take().unwrap_or_else(PangoMeasure::new);
        let now = chrono::Local::now();
        let config = &self.config;
        let list = &self.services_state.notifications.list;
        let mut views = Vec::new();
        for plan in plans {
            let Some(n) = list.iter().find(|n| n.id == plan.id) else { continue };
            let actions: Vec<PopupAction> = n
                .buttons()
                .map(|(key, label)| PopupAction { key: key.clone(), label: label.clone(), color: n.action_colors.get(key).cloned() })
                .collect();
            // The buttons wrap onto more rows where they don't fit in one.
            let app_font = popup_fonts(&fonts).0;
            let widths: Vec<f64> = actions.iter().map(|a| measure.text(&app_font, &a.label, Some(120.0), false).0 + 20.0).collect();
            let rows = action_rows(&widths, text_width(width)).len();
            let extras = Extras { actions: rows, more: plan.more > 0, progress: n.value.is_some() };
            let (height, lines) = popup_height(&mut measure, &fonts, width, &n.summary, &n.body, extras);
            let chooser = (self.notify_popups.chooser == Some(n.id))
                .then(|| crate::config::notify::app_mode(&config.compiled.notify_rules, &config.notifications.app, n));
            let height = if chooser.is_some() { height.max(CHOOSER_H) } else { height };
            views.push(PopupView {
                id: n.id,
                key: n.app_key(),
                app: n.app_title().to_string(),
                origin: n.origin.clone(),
                age: age_label(n.received, now),
                summary: n.summary.clone(),
                body: n.body.clone(),
                image: n.image_src(self.notify_popups.images.contains_key(&n.id)),
                glyph: n.plugin.as_deref().and_then(|p| self.oppmenu.plugin_glyph(p)),
                actions,
                critical: n.urgency == Urgency::Critical,
                stationary: n.mode == NotifyMode::Stationary,
                progress: n.value,
                more: plan.more,
                expanded: plan.expanded,
                chooser,
                height: height as u32,
                body_lines: lines as u8,
            });
        }
        self.notify_popups.measure = Some(measure);
        (views, waiting)
    }

    /// The pop-up area's height for `views` (and a "+N more" line).
    fn popup_area(views: &[PopupView], more: usize) -> f64 {
        if views.is_empty() {
            return 0.0;
        }
        let popups: f64 = views.iter().map(|v| f64::from(v.height)).sum();
        let more = if more > 0 { MORE_H } else { 0.0 };
        EDGE + popups + GAP * (views.len() - 1) as f64 + more + EDGE
    }

    /// The waiting notifications, newest first.
    fn pick_ids(&self) -> Vec<u32> {
        self.services_state.notifications.list.iter().map(|n| n.id).collect()
    }

    /// `notifications pick …`: the waiting notifications under the island, with the keys.
    pub fn notify_pick_cmd(&mut self, cmd: NotifyPickCmd) {
        use NotifyPickCmd as C;
        if cmd == C::Toggle {
            if self.notify_popups.pick.is_some() {
                return self.close_notify_pick();
            }
            let ids = self.pick_ids();
            let Some(output) = self.active_output() else { return };
            if self.is_locked() || ids.is_empty() || !self.menu_visible(&output) {
                return;
            }
            self.close_launcher();
            self.close_panel();
            self.close_picker();
            self.notify_popups.pick = Some(NotifyPick { output: output.name(), id: ids[0], at: 0, choice: 0, reply: None });
            return self.refresh_menu();
        }
        let Some(mut pick) = self.notify_popups.pick.clone() else { return };
        let ids = self.pick_ids();
        let Some((at, id)) = resolve_pick(&ids, pick.id, pick.at) else { return self.close_notify_pick() };
        let choices = self.services_state.notifications.list.iter().find(|n| n.id == id).map(pick_choices).unwrap_or_default();
        pick.id = id;
        pick.at = at;
        match cmd {
            C::Up | C::Down => {
                let next = if cmd == C::Down { (at + 1).min(ids.len() - 1) } else { at.saturating_sub(1) };
                pick = NotifyPick { id: ids[next], at: next, choice: 0, reply: None, ..pick };
            }
            C::Left | C::Right if pick.reply.is_none() => pick.choice = step_choice(pick.choice, choices.len(), cmd == C::Right),
            C::Left | C::Right => {}
            C::Select if pick.reply.is_some() => {
                self.notify_popups.pick = Some(pick);
                return self.notify_pick_send();
            }
            C::Select => match choices.get(pick.choice) {
                Some(PickChoice::Open) => {
                    self.close_notify_pick();
                    return self.notify_action(NotifyAction::Invoke(id, "default".into()));
                }
                Some(PickChoice::Action(key, _)) => {
                    let key = key.clone();
                    self.close_notify_pick();
                    return self.notify_action(NotifyAction::Invoke(id, key));
                }
                Some(PickChoice::Reply) => pick.reply = Some(String::new()),
                Some(PickChoice::Dismiss) => {
                    self.notify_popups.pick = Some(pick);
                    return self.notify_action(NotifyAction::Dismiss(Some(id)));
                }
                None => {}
            },
            C::Dismiss => {
                self.notify_popups.pick = Some(pick);
                return self.notify_action(NotifyAction::Dismiss(Some(id)));
            }
            C::Close if pick.reply.is_some() => pick.reply = None,
            C::Close => return self.close_notify_pick(),
            C::Toggle => {}
        }
        self.notify_popups.pick = Some(pick);
        self.refresh_menu();
    }

    /// A click in the notification list: a row chooses it, a choice does it.
    pub fn notify_pick_click(&mut self, target: super::menubar::NotifyTarget) {
        use super::menubar::NotifyTarget;
        let Some(pick) = self.notify_popups.pick.as_mut() else { return };
        let (id, choice) = match target {
            NotifyTarget::Row(id) => (id, None),
            NotifyTarget::Choice(id, i) => (id, Some(i)),
        };
        let Some(at) = self.services_state.notifications.list.iter().position(|n| n.id == id) else { return };
        if pick.id != id {
            *pick = NotifyPick { id, at, choice: 0, reply: None, ..pick.clone() };
        }
        match choice {
            Some(i) => {
                pick.choice = i;
                pick.reply = None;
                self.notify_pick_cmd(NotifyPickCmd::Select);
            }
            None => self.refresh_menu(),
        }
    }

    /// Text typed into the reply being written (straight from the keyboard: never an action,
    /// so it stays out of the logs).
    pub fn notify_pick_type(&mut self, text: &str) {
        if let Some(reply) = self.notify_popups.pick.as_mut().and_then(|p| p.reply.as_mut()) {
            reply.push_str(text);
            self.refresh_menu();
        }
    }

    pub fn notify_pick_backspace(&mut self) {
        if let Some(reply) = self.notify_popups.pick.as_mut().and_then(|p| p.reply.as_mut()) {
            reply.pop();
            self.refresh_menu();
        }
    }

    /// Sends the reply being written (an empty one isn't), and closes the list.
    pub fn notify_pick_send(&mut self) {
        let Some(pick) = self.notify_popups.pick.as_ref() else { return };
        let Some(text) = pick.reply.clone().filter(|t| !t.trim().is_empty()) else { return };
        let id = pick.id;
        self.close_notify_pick();
        self.notify_action(NotifyAction::Reply(id, crate::secret::Secret::new(text)));
    }

    pub(crate) fn close_notify_pick(&mut self) {
        if self.notify_popups.pick.take().is_some() {
            self.refresh_menu();
        }
    }

    /// Keeps the list's choice on a notification that's still there (closing it when none is
    /// left, when locked, or where the island doesn't show), and sizes the card.
    pub(crate) fn plan_notify_pick(&mut self) {
        let now = Instant::now();
        if let Some(pick) = self.notify_popups.pick.clone() {
            let visible = self.outputs.iter().any(|o| o.output.name() == pick.output && self.menu_visible(&o.output));
            match resolve_pick(&self.pick_ids(), pick.id, pick.at) {
                Some((at, id)) if visible && !self.is_locked() => {
                    let moved = id != pick.id;
                    self.notify_popups.pick = Some(NotifyPick {
                        id,
                        at,
                        choice: if moved { 0 } else { pick.choice },
                        reply: if moved { None } else { pick.reply },
                        ..pick
                    });
                }
                _ => self.notify_popups.pick = None,
            }
        }
        let target = match self.notify_popups.pick.clone() {
            Some(pick) => {
                if self.notify_popups.pick_output.as_deref() != Some(&pick.output) {
                    self.notify_popups.pick_height = Height::default();
                }
                self.notify_popups.pick_output = Some(pick.output.clone());
                notify_area(&self.notify_rows(&pick))
            }
            None => 0.0,
        };
        let before = self.notify_popups.pick_height.to;
        self.notify_popups.pick_height.set(target, now, self.config.animations.enabled);
        if (before - target).abs() >= 0.5
            && let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| Some(o.name()) == self.notify_popups.pick_output)
        {
            self.queue_redraw(&output);
        }
    }

    /// The list's rows in view while `pick` is chosen.
    fn notify_rows(&self, pick: &NotifyPick) -> Vec<NotifyRowView> {
        let now = chrono::Local::now();
        let list = &self.services_state.notifications.list;
        let start = crate::clipboard::window_start(pick.at, NOTIFY_ROWS);
        list.iter()
            .enumerate()
            .skip(start)
            .take(NOTIFY_ROWS)
            .map(|(i, n)| {
                let selected = i == pick.at;
                let choices: Vec<String> = if selected { pick_choices(n).iter().map(PickChoice::label).collect() } else { Vec::new() };
                let body = n.body.trim().to_string();
                let height = if selected {
                    LIST_ROW + if body.is_empty() { 0.0 } else { LIST_BODY } + LIST_CHOICES
                } else {
                    LIST_ROW
                };
                NotifyRowView {
                    id: n.id,
                    app: n.app_title().to_string(),
                    age: age_label(n.received, now),
                    summary: n.summary.clone(),
                    body,
                    image: n.image_src(self.notify_popups.images.contains_key(&n.id)),
                    glyph: n.plugin.as_deref().and_then(|p| self.oppmenu.plugin_glyph(p)),
                    critical: n.urgency == Urgency::Critical,
                    selected,
                    choices,
                    choice: if selected { pick.choice } else { 0 },
                    reply: if selected { pick.reply.clone() } else { None },
                    reply_hint: n.reply_placeholder.clone().unwrap_or_else(|| "Reply…".into()),
                    height: height as u32,
                }
            })
            .collect()
    }

    /// The notification list for `output`'s card, while it's open there, and which of how many
    /// is chosen.
    pub fn card_notifs(&self, output: &Output) -> (Vec<NotifyRowView>, Option<(usize, usize)>) {
        match &self.notify_popups.pick {
            Some(pick) if pick.output == output.name() => {
                (self.notify_rows(pick), Some((pick.at + 1, self.services_state.notifications.list.len())))
            }
            _ => (Vec::new(), None),
        }
    }

    /// How far the notification list reaches below `output`'s menubar.
    pub fn notify_pick_extension(&self, output: &Output) -> f64 {
        match &self.notify_popups.pick_output {
            Some(name) if *name == output.name() => self.notify_popups.pick_height.at(Instant::now()),
            _ => 0.0,
        }
    }

    pub fn notify_pick_animating(&self, output: &Output) -> bool {
        self.notify_popups.pick_output.as_deref() == Some(&output.name()) && self.notify_popups.pick_height.running(Instant::now())
    }

    /// How far the pop-ups reach below `output`'s menubar.
    pub fn popup_extension(&self, output: &Output) -> f64 {
        match &self.notify_popups.output {
            Some(name) if *name == output.name() => self.notify_popups.height.at(Instant::now()),
            _ => 0.0,
        }
    }

    pub fn popups_animating(&self, output: &Output) -> bool {
        self.notify_popups.output.as_deref() == Some(&output.name()) && self.notify_popups.height.running(Instant::now())
    }

    /// The pop-ups for `output`'s card, if it shows them.
    pub fn card_popups(&mut self, output: &Output) -> (Vec<PopupView>, usize) {
        if self.notify_popups.output.as_deref() != Some(&output.name()) {
            return (Vec::new(), 0);
        }
        let Some(rect) = self.menu_rect_full(output) else { return (Vec::new(), 0) };
        if self.popups_showing().is_none() {
            return (Vec::new(), 0);
        }
        let fold = self.fold_here(output);
        self.popup_views(rect.size.w, fold)
    }

    /// Starts and stops the pop-ups' clocks (they run while shown and not under the pointer),
    /// schedules the next expiry and sizes the card.
    pub fn plan_popups(&mut self) {
        let now = Instant::now();
        let list = &self.services_state.notifications.list;
        // Gone from the list, or waited too long to be seen: the page has them.
        self.notify_popups.list.retain(|p| list.iter().any(|n| n.id == p.id) && !stale(p, now));
        let showing = self.popups_showing();
        let paused = showing.as_ref().is_some_and(|o| self.oppmenu.hover.as_ref().is_some_and(|h| h.output == o.name()));
        let max = self.config.notifications.max_popups.max(1);
        let fold = showing.as_ref().is_some_and(|o| self.fold_here(o));
        let (_, _, shown) = cards(&self.popup_stacks(fold), max, self.notify_popups.expanded.as_deref());
        for popup in self.notify_popups.list.iter_mut() {
            let on_screen = showing.is_some() && shown.contains(&popup.id);
            popup.shown |= on_screen;
            let runs = on_screen && !paused;
            match (runs, popup.until) {
                (true, None) => popup.until = popup.left.map(|left| now + left),
                (false, Some(until)) => {
                    popup.left = Some(until.saturating_duration_since(now));
                    popup.until = None;
                }
                _ => {}
            }
        }
        self.schedule_popup_timer();

        let target = match &showing {
            Some(output) => {
                let width = self.menu_rect_full(output).map_or(0.0, |r| r.size.w);
                let (views, more) = self.popup_views(width, fold);
                Self::popup_area(&views, more)
            }
            None => 0.0,
        };
        if let Some(output) = &showing {
            if self.notify_popups.output.as_deref() != Some(&output.name()) {
                // Moving to another card: start from nothing there.
                self.notify_popups.height = Height::default();
            }
            self.notify_popups.output = Some(output.name());
        }
        // The first card alone, which the rail makes room for.
        self.notify_popups.first = match &showing {
            Some(output) => {
                let width = self.menu_rect_full(output).map_or(0.0, |r| r.size.w);
                let (views, _) = self.popup_views(width, fold);
                views.first().map_or(0.0, |v| EDGE + f64::from(v.height) + EDGE)
            }
            None => 0.0,
        };
        let animate = self.config.animations.enabled;
        let before = self.notify_popups.height.to;
        self.notify_popups.height.set(target, now, animate);
        if (before - target).abs() >= 0.5
            && let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| Some(o.name()) == self.notify_popups.output)
        {
            self.queue_redraw(&output);
        }
    }

    fn schedule_popup_timer(&mut self) {
        let next = self.notify_popups.list.iter().filter_map(|p| p.until).min();
        if self.notify_popups.timer.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        if let Some((_, token)) = self.notify_popups.timer.take() {
            self.loop_handle.remove(token);
        }
        let Some(next) = next else { return };
        let after = next.saturating_duration_since(Instant::now()) + Duration::from_millis(10);
        let inserted = self.loop_handle.insert_source(Timer::from_duration(after), |_, _, state| {
            state.oppas.notify_popups.timer = None;
            state.oppas.expire_popups();
            TimeoutAction::Drop
        });
        if let Ok(token) = inserted {
            self.notify_popups.timer = Some((next, token));
        }
    }

    /// Pop-ups whose clock ran out go, and their notifications as `then` says.
    fn expire_popups(&mut self) {
        let now = Instant::now();
        let expired: Vec<(u32, Expiry)> =
            self.notify_popups.list.iter().filter(|p| p.until.is_some_and(|until| until <= now)).map(|p| (p.id, p.then)).collect();
        // A stationary one folds into its icon: it stays, without a clock.
        for popup in self.notify_popups.list.iter_mut().filter(|p| expired.iter().any(|(id, then)| *id == p.id && *then == Expiry::Fold)) {
            popup.folded = true;
            popup.until = None;
            popup.left = None;
        }
        self.notify_popups.list.retain(|p| !expired.iter().any(|(id, then)| *id == p.id && *then != Expiry::Fold));
        tracing::debug!("notifications: pop-ups {expired:?} done");
        for (id, then) in expired {
            if let Expiry::Retire(how) = then {
                self.retire(id, how);
            }
        }
        self.refresh_menu();
        self.refresh_panel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_notification_offers_open_its_buttons_reply_and_dismiss() {
        let n = Notification {
            actions: vec![
                ("default".into(), "Open".into()),
                ("archive".into(), "Archive".into()),
                ("inline-reply".into(), "Reply".into()),
            ],
            ..Default::default()
        };
        let choices = pick_choices(&n);
        assert_eq!(
            choices,
            vec![PickChoice::Open, PickChoice::Action("archive".into(), "Archive".into()), PickChoice::Reply, PickChoice::Dismiss]
        );
        // Nothing to answer: no reply.
        assert_eq!(pick_choices(&Notification::default()), vec![PickChoice::Open, PickChoice::Dismiss]);
        assert_eq!(step_choice(0, 4, false), 0, "stops at the first");
        assert_eq!(step_choice(3, 4, true), 3, "and at the last");
        assert_eq!(step_choice(1, 4, true), 2);
    }

    #[test]
    fn the_choice_stays_on_its_notification() {
        // A new one came in at the top: the choice goes with its notification.
        assert_eq!(resolve_pick(&[9, 5, 4], 5, 0), Some((1, 5)));
        // It went: the one now where it was (the last, past the end).
        assert_eq!(resolve_pick(&[9, 4], 5, 1), Some((1, 4)));
        assert_eq!(resolve_pick(&[9], 5, 3), Some((0, 9)));
        assert_eq!(resolve_pick(&[], 5, 0), None);
    }

    #[test]
    fn action_buttons_wrap() {
        assert!(action_rows(&[], 200.0).is_empty());
        assert_eq!(action_rows(&[60.0, 60.0, 60.0], 200.0), vec![vec![0, 1, 2]]);
        assert_eq!(action_rows(&[60.0, 60.0, 80.0, 50.0], 200.0), vec![vec![0, 1], vec![2, 3]]);
        // Too wide for any row: alone on its own.
        assert_eq!(action_rows(&[50.0, 300.0, 50.0], 200.0), vec![vec![0], vec![1], vec![2]]);
        assert_eq!(actions_height(0), 0.0);
        assert_eq!(actions_height(2), 2.0 * ACTIONS_H + ACTION_GAP);
    }
    use crate::ui::node::text::FixedMeasure;

    #[test]
    fn popups_grow_with_their_text() {
        let fonts = Fonts::new(&crate::config::UiConfig::default());
        let mut measure = FixedMeasure;
        let none = Extras::default();
        let (bare, lines) = popup_height(&mut measure, &fonts, 320.0, "Hi", "", none);
        assert_eq!((bare, lines), (PAD + ICON + PAD, 0), "the icon sets the height");
        let body = "word ".repeat(80);
        let (long, lines) = popup_height(&mut measure, &fonts, 320.0, "Hi", &body, none);
        assert_eq!(lines, BODY_LINES, "long bodies stop at two lines");
        let (with_actions, _) = popup_height(&mut measure, &fonts, 320.0, "Hi", &body, Extras { actions: 1, ..none });
        let (two_rows, _) = popup_height(&mut measure, &fonts, 320.0, "Hi", &body, Extras { actions: 2, ..none });
        assert_eq!(two_rows - with_actions, ACTIONS_H + ACTION_GAP);
        assert_eq!(with_actions, long + 8.0 + ACTIONS_H);
        let (stacked, _) = popup_height(&mut measure, &fonts, 320.0, "Hi", &body, Extras { more: true, progress: true, ..none });
        assert_eq!(stacked, long + MORE_IN_H + PROGRESS_H);
    }

    #[test]
    fn stacks_follow_each_apps_newest() {
        let keyed: Vec<(u32, String)> = [(9, "chat"), (8, "mail"), (7, "chat"), (6, "cal"), (5, "chat")].iter().map(|(i, k)| (*i, k.to_string())).collect();
        let stacks = stacks(&keyed);
        let shape: Vec<(&str, &[u32])> = stacks.iter().map(|s| (s.key.as_str(), s.ids.as_slice())).collect();
        assert_eq!(shape, [("chat", &[9, 7, 5][..]), ("mail", &[8][..]), ("cal", &[6][..])]);
    }

    #[test]
    fn cards_respect_the_limit_and_open_out() {
        let stack = |key: &str, ids: &[u32]| Stack { key: key.into(), ids: ids.to_vec() };
        let all = [stack("chat", &[9, 7, 5, 4, 3, 2]), stack("mail", &[8]), stack("cal", &[6, 1])];
        let (plans, waiting, shown) = cards(&all, 2, None);
        assert_eq!(plans, [CardPlan { id: 9, more: 5, expanded: false }, CardPlan { id: 8, more: 0, expanded: false }]);
        assert_eq!((waiting, shown), (2, vec![9, 7, 5, 4, 3, 2, 8]), "the third app waits; a stack's clocks run together");
        let (plans, _, _) = cards(&all, 2, Some("chat"));
        let ids: Vec<(u32, usize)> = plans.iter().map(|p| (p.id, p.more)).collect();
        assert_eq!(ids, [(9, 0), (7, 0), (5, 0), (4, 2), (8, 0)], "four of its own, then the rest on the last");
        assert!(plans[..4].iter().all(|p| p.expanded) && !plans[4].expanded);
    }

    #[test]
    fn focus_reads_normal_ones_of_that_app() {
        let n = |id: u32, app: &str, mode: NotifyMode| Notification { id, app_name: app.into(), mode, ..Default::default() };
        let list = [n(1, "Slack", NotifyMode::Normal), n(2, "Mail", NotifyMode::Normal), n(3, "Slack", NotifyMode::Stationary), n(4, "slack", NotifyMode::Temporary), n(5, "Slack", NotifyMode::Normal)];
        assert_eq!(read_by(&list, "com.slack.Slack"), [1, 5]);
        assert_eq!(read_by(&list, "firefox"), Vec::<u32>::new());
    }

    #[test]
    fn arrival_by_mode_dnd_and_urgency() {
        use NotifyMode::*;
        assert_eq!(on_arrival(Mute, false, false), Arrival::Retire(ReadHow::Muted));
        assert_eq!(on_arrival(Mute, false, true), Arrival::Retire(ReadHow::Muted), "a rule muting critical ones is obeyed");
        assert_eq!(on_arrival(Normal, false, false), Arrival::Pop);
        assert_eq!(on_arrival(Normal, true, false), Arrival::Hold, "not disturbing: waits under the bell");
        assert_eq!(on_arrival(Temporary, true, false), Arrival::Retire(ReadHow::Expired));
        assert_eq!(on_arrival(Stationary, true, false), Arrival::Hold, "pops up when it ends");
        assert_eq!(on_arrival(Stationary, true, true), Arrival::Pop, "critical ones always");
    }

    #[test]
    fn timeouts_by_mode() {
        let config = crate::config::NotificationsConfig::default();
        let n = |mode: NotifyMode, ms: i32, urgency: Urgency| Notification { mode, expire_timeout: ms, urgency, ..Default::default() };
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Stationary, 5000, Urgency::Normal)), Some(Duration::from_secs(5)), "then it folds");
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Stationary, -1, Urgency::Critical)), None, "critical ones never fold");
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Normal, -1, Urgency::Normal)), Some(Duration::from_secs(6)));
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Normal, 2000, Urgency::Normal)), Some(Duration::from_secs(2)));
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Temporary, 0, Urgency::Normal)), Some(Duration::from_secs(6)), "a rule's choice over the hint");
        assert_eq!(popup_timeout(&config, &n(NotifyMode::Normal, -1, Urgency::Low)), Some(Duration::from_secs_f64(3.6)));
    }

    #[test]
    fn what_a_popups_end_does() {
        let normal = Notification { mode: NotifyMode::Normal, ..Default::default() };
        assert_eq!(expiry(&normal, false), Expiry::Hide, "waits under the bell");
        assert_eq!(expiry(&normal, true), Expiry::Retire(ReadHow::Focused), "its app was in front");
        assert_eq!(expiry(&Notification { transient: true, ..normal.clone() }, false), Expiry::Retire(ReadHow::Expired));
        assert_eq!(expiry(&Notification { mode: NotifyMode::Stationary, ..normal.clone() }, true), Expiry::Fold);
        assert_eq!(expiry(&Notification { mode: NotifyMode::Stationary, urgency: Urgency::Critical, ..normal.clone() }, false), Expiry::Hide);
        assert_eq!(expiry(&Notification { mode: NotifyMode::Temporary, ..normal }, false), Expiry::Retire(ReadHow::Expired));
    }

    #[test]
    fn only_unseen_popups_go_stale() {
        let now = Instant::now();
        let long_ago = now.checked_sub(STALE + Duration::from_secs(1)).unwrap();
        let popup = |left: Option<Duration>, shown: bool| Popup { id: 1, until: None, left, since: long_ago, shown, then: Expiry::Hide, folded: false };
        assert!(stale(&popup(Some(Duration::from_secs(6)), false), now), "never seen, waited too long");
        assert!(!stale(&popup(Some(Duration::from_secs(6)), true), now), "seen once (hovered since): stays");
        assert!(!stale(&popup(None, false), now), "until dismissed: never stale");
        assert!(!stale(&Popup { then: Expiry::Fold, ..popup(Some(Duration::from_secs(6)), false) }, now), "stationary: never stale either");
        assert!(!stale(&Popup { since: now, ..popup(Some(Duration::from_secs(6)), false) }, now));
    }

    #[test]
    fn sounds_fall_back_by_name_and_theme() {
        let root = std::env::temp_dir().join(format!("oppas-sound-test-{}", std::process::id()));
        let dir = root.join("sounds/freedesktop/stereo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("message.oga"), b"").unwrap();
        let roots = vec![root.clone()];
        assert_eq!(themed_sound("message-new-instant", "ocean", &roots), Some(dir.join("message.oga")));
        assert_eq!(themed_sound("bell", "ocean", &roots), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn heights_ease_to_their_target() {
        let now = Instant::now();
        let mut h = Height::default();
        h.set(100.0, now, true);
        assert_eq!(h.at(now), 0.0);
        assert!(h.running(now));
        assert_eq!(h.at(now + GROW), 100.0);
        h.set(40.0, now + GROW, false);
        assert_eq!(h.at(now + GROW), 40.0);
    }
}
