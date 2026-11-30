//! Notifications on screen: the pop-ups at the bottom of the menubar card, their clocks, and what
//! clicking them does. The notifications themselves live in `services_state.notifications`, where
//! the notifications page reads them.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use super::menubar::PopupView;
use crate::config::action::NotifyAction;
use crate::services::state::{Notification, NotifyImage, Urgency, age_label};
use crate::services::{NotifyCmd, ServiceCmd};
use crate::state::Lebedia;
use crate::ui::node::text::{Fonts, Measure, PangoMeasure};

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

/// A pop-up's height and how many body lines it shows, on a card `width` wide.
pub fn popup_height(measure: &mut dyn Measure, fonts: &Fonts, width: f64, summary: &str, body: &str, actions: bool) -> (f64, usize) {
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
    let text_h = app_h + summary_h + line_h * lines as f64;
    let mut h = PAD + text_h.max(ICON) + PAD;
    if actions {
        h += 8.0 + ACTIONS_H;
    }
    (h.ceil(), lines)
}

/// Where a notification's picture comes from, for the image lookups.
fn image_src(n: &Notification, pixels: bool) -> Option<String> {
    let file = |path: &str| {
        let path = path.strip_prefix("file://").unwrap_or(path);
        path.starts_with('/').then(|| format!("file:{path}"))
    };
    if pixels {
        return Some(format!("notif:{}", n.id));
    }
    if let Some(NotifyImage::Path(path)) = &n.image
        && let Some(src) = file(path)
    {
        return Some(src);
    }
    match n.app_icon.as_str() {
        "" => n.desktop_entry.as_ref().map(|entry| format!("icon:{entry}")),
        icon => file(icon).or_else(|| Some(format!("icon:{icon}"))),
    }
}

/// A pop-up on screen (or waiting for it).
pub struct Popup {
    pub id: u32,
    /// When its clock runs out; `None` while stopped (not shown, under the pointer) or forever.
    until: Option<Instant>,
    /// Time left while stopped; `None`: it stays until dismissed.
    left: Option<Duration>,
    since: Instant,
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
    /// The next notification id (kept in the saved history).
    next_id: u32,
    /// A history save is scheduled.
    save_pending: bool,
    last_sound: Option<Instant>,
}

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

impl Lebedia {
    /// How long a pop-up stays; `None`: until dismissed.
    fn popup_timeout(&self, n: &Notification) -> Option<Duration> {
        let base = Duration::from_secs_f64(self.config.notifications.timeout.clamp(1.0, 600.0));
        match (n.urgency, n.expire_timeout) {
            (_, 0) | (Urgency::Critical, ..0) => None,
            (_, ms) if ms > 0 => Some(Duration::from_millis(ms as u64).clamp(Duration::from_millis(1500), Duration::from_secs(600))),
            (Urgency::Low, _) => Some(base.mul_f64(0.6)),
            _ => Some(base),
        }
    }

    /// A notification came, or replaced the one with its id.
    pub fn notification_arrived(&mut self, mut notification: Notification) {
        let id = notification.id;
        let timeout = self.popup_timeout(&notification);
        let pops = !self.is_locked() && (!self.services_state.notifications.dnd || notification.urgency == Urgency::Critical);
        self.notify_popups.next_id = self.notify_popups.next_id.max(id.saturating_add(1));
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
                self.forget_notification(old);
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
        if !replacing {
            self.notification_sound(&notification);
        }
        let history = self.config.notifications.history.max(1);
        let state = &mut self.services_state.notifications;
        let trimmed = match state.list.iter().position(|n| n.id == id) {
            Some(i) => {
                state.list[i] = notification;
                Vec::new()
            }
            None => {
                state.list.insert(0, notification);
                state.unread += 1;
                state.list.split_off(history.min(state.list.len()))
            }
        };
        for gone in trimmed {
            self.notify_popups.images.remove(&gone.id);
            super::history::remove_image(&gone);
        }
        if pops {
            self.notify_popups.list.retain(|p| p.id != id);
            self.notify_popups.list.insert(0, Popup { id, until: None, left: timeout, since: Instant::now() });
        }
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// The app took its notification back.
    pub fn notification_gone(&mut self, id: u32) {
        self.forget_notification(id);
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Takes a notification out of the list, the pop-ups and the saved pictures.
    fn forget_notification(&mut self, id: u32) -> Option<Notification> {
        let list = &mut self.services_state.notifications.list;
        let gone = list.iter().position(|n| n.id == id).map(|i| list.remove(i));
        self.notify_popups.list.retain(|p| p.id != id);
        self.notify_popups.images.remove(&id);
        if let Some(n) = &gone {
            super::history::remove_image(n);
        }
        gone
    }

    /// Gone by the user's hand (2), or expired (1, transient ones): the app hears why.
    fn close_notification(&mut self, id: u32, reason: u32) {
        if self.forget_notification(id).is_some() {
            self.services.send(ServiceCmd::Notify(NotifyCmd::Closed { id, reason }));
            self.history_changed();
        }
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

    /// Saves the history a moment from now (changes come in bursts).
    fn history_changed(&mut self) {
        if self.notify_popups.save_pending {
            return;
        }
        self.notify_popups.save_pending = true;
        let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::from_millis(800)), |_, _, state| {
            state.lebedia.save_history();
            TimeoutAction::Drop
        });
    }

    /// Writes the history to disk now, if it changed.
    pub fn save_history(&mut self) {
        if !self.notify_popups.save_pending {
            return;
        }
        self.notify_popups.save_pending = false;
        let state = &self.services_state.notifications;
        let history = super::history::History {
            next_id: self.notify_popups.next_id,
            dnd: state.dnd,
            unread: state.unread,
            list: state.list.iter().filter(|n| !n.transient).cloned().collect(),
        };
        if let Err(err) = super::history::save(&history) {
            tracing::warn!("notification history not saved: {err}");
        }
    }

    /// The saved history, at start.
    pub fn restore_history(&mut self, history: super::history::History) {
        let state = &mut self.services_state.notifications;
        state.list = history.list;
        state.dnd = history.dnd;
        state.unread = history.unread;
        self.notify_popups.next_id = history.next_id;
    }

    /// Picks an action ("default": the notification itself), with a token the app may use to
    /// bring its window up; without a default action, its window is brought up here.
    fn invoke_notification(&mut self, id: u32, action: &str) {
        let Some(n) = self.services_state.notifications.list.iter().find(|n| n.id == id).cloned() else { return };
        // An answer is typed on the notifications page, in the notification's own field.
        if action == "inline-reply" {
            self.open_panel(None, Some("notifications".into()));
            self.lebmenu.panel.focus_input(&format!("notifications/reply:{id}"));
            self.refresh_panel();
            return;
        }
        if n.actions.iter().any(|(key, _)| key == action) {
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
            self.close_notification(id, 2);
        }
    }

    /// Brings up a window of the app that sent `n`, if one is open.
    fn focus_app(&mut self, n: &Notification) {
        let names: Vec<String> = [n.desktop_entry.as_deref(), Some(n.app_name.as_str())]
            .into_iter()
            .flatten()
            .map(|name| name.trim_end_matches(".desktop").to_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        let window = self.windows.iter().find(|w| {
            let app = w.app_id.to_lowercase();
            names.iter().any(|name| app == *name || app.rsplit('.').next() == Some(name.as_str()))
        });
        if let Some(id) = window.map(|w| w.id) {
            self.focus_window(id);
        }
    }

    /// `notifications …`, the page's buttons and the pop-ups' clicks.
    pub fn notify_action(&mut self, action: NotifyAction) {
        match action {
            NotifyAction::Dnd(on) => {
                let state = &mut self.services_state.notifications;
                state.dnd = on.unwrap_or(!state.dnd);
                if state.dnd {
                    let list = &state.list;
                    self.notify_popups
                        .list
                        .retain(|p| list.iter().any(|n| n.id == p.id && n.urgency == Urgency::Critical));
                }
            }
            NotifyAction::Clear => {
                let ids: Vec<u32> = self.services_state.notifications.list.iter().map(|n| n.id).collect();
                for id in ids {
                    self.close_notification(id, 2);
                }
                self.services_state.notifications.unread = 0;
            }
            NotifyAction::Dismiss(id) => {
                if let Some(id) = id.or_else(|| self.notify_popups.list.first().map(|p| p.id)) {
                    self.close_notification(id, 2);
                }
            }
            NotifyAction::Invoke(id, action) => self.invoke_notification(id, &action),
            NotifyAction::Reply(id, text) => {
                if !text.is_empty() && self.services_state.notifications.list.iter().any(|n| n.id == id) {
                    self.services.send(ServiceCmd::Notify(NotifyCmd::Reply { id, text }));
                    self.close_notification(id, 2);
                }
            }
            NotifyAction::MarkRead => self.services_state.notifications.unread = 0,
            NotifyAction::TakeOver => self.services.send(ServiceCmd::Notify(NotifyCmd::TakeOver)),
        }
        self.history_changed();
        self.refresh_menu();
        self.refresh_panel();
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
        if self.is_locked() || self.lebmenu.panel.is_open() || self.launcher.output.is_some() {
            return None;
        }
        self.popup_output().filter(|o| self.menu_visible(o))
    }

    /// The pop-ups as drawn on a card `width` wide, and how many more wait.
    pub fn popup_views(&mut self, width: f64) -> (Vec<PopupView>, usize) {
        let max = self.config.notifications.max_popups.max(1);
        let fonts = Fonts::new(&self.config.ui);
        let mut measure = self.notify_popups.measure.take().unwrap_or_else(PangoMeasure::new);
        let now = chrono::Local::now();
        let list = &self.services_state.notifications.list;
        let mut views = Vec::new();
        for popup in self.notify_popups.list.iter().take(max) {
            let Some(n) = list.iter().find(|n| n.id == popup.id) else { continue };
            let actions: Vec<(String, String)> = n.buttons().cloned().collect();
            let (height, lines) = popup_height(&mut measure, &fonts, width, &n.summary, &n.body, !actions.is_empty());
            views.push(PopupView {
                id: n.id,
                app: if n.app_name.is_empty() { "Notification".into() } else { n.app_name.clone() },
                age: age_label(n.received, now),
                summary: n.summary.clone(),
                body: n.body.clone(),
                image: image_src(n, self.notify_popups.images.contains_key(&n.id)),
                actions,
                critical: n.urgency == Urgency::Critical,
                height: height as u32,
                body_lines: lines as u8,
            });
        }
        self.notify_popups.measure = Some(measure);
        (views, self.notify_popups.list.len().saturating_sub(max))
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
        self.popup_views(rect.size.w)
    }

    /// Starts and stops the pop-ups' clocks (they run while shown and not under the pointer),
    /// schedules the next expiry and sizes the card.
    pub fn plan_popups(&mut self) {
        let now = Instant::now();
        let list = &self.services_state.notifications.list;
        // Gone from the list, or waited too long to be seen: the page has them.
        self.notify_popups.list.retain(|p| list.iter().any(|n| n.id == p.id) && (p.until.is_some() || now.duration_since(p.since) < STALE));
        let showing = self.popups_showing();
        let paused = showing.as_ref().is_some_and(|o| self.lebmenu.hover.as_ref().is_some_and(|h| h.output == o.name()));
        let max = self.config.notifications.max_popups.max(1);
        for (i, popup) in self.notify_popups.list.iter_mut().enumerate() {
            let runs = showing.is_some() && !paused && i < max;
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
                let (views, more) = self.popup_views(width);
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
            state.lebedia.notify_popups.timer = None;
            state.lebedia.expire_popups();
            TimeoutAction::Drop
        });
        if let Ok(token) = inserted {
            self.notify_popups.timer = Some((next, token));
        }
    }

    /// Pop-ups whose clock ran out go (transient notifications altogether).
    fn expire_popups(&mut self) {
        let now = Instant::now();
        let expired: Vec<u32> = self.notify_popups.list.iter().filter(|p| p.until.is_some_and(|until| until <= now)).map(|p| p.id).collect();
        self.notify_popups.list.retain(|p| !expired.contains(&p.id));
        tracing::debug!("notifications: pop-ups {expired:?} done");
        for id in expired {
            if self.services_state.notifications.list.iter().any(|n| n.id == id && n.transient) {
                self.close_notification(id, 1);
            }
        }
        self.refresh_menu();
        self.refresh_panel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::node::text::FixedMeasure;

    #[test]
    fn popups_grow_with_their_text() {
        let fonts = Fonts::new(&crate::config::UiConfig::default());
        let mut measure = FixedMeasure;
        let (bare, lines) = popup_height(&mut measure, &fonts, 320.0, "Hi", "", false);
        assert_eq!((bare, lines), (PAD + ICON + PAD, 0), "the icon sets the height");
        let (long, lines) = popup_height(&mut measure, &fonts, 320.0, "Hi", &"word ".repeat(80), false);
        assert_eq!(lines, BODY_LINES, "long bodies stop at two lines");
        let (with_actions, _) = popup_height(&mut measure, &fonts, 320.0, "Hi", &"word ".repeat(80), true);
        assert_eq!(with_actions, long + 8.0 + ACTIONS_H);
    }

    #[test]
    fn pictures_come_from_the_best_source() {
        let n = Notification { id: 4, app_icon: "file:///tmp/a.png".into(), ..Default::default() };
        assert_eq!(image_src(&n, true).as_deref(), Some("notif:4"));
        assert_eq!(image_src(&n, false).as_deref(), Some("file:/tmp/a.png"));
        let n = Notification { app_icon: "firefox".into(), image: Some(NotifyImage::Path("/x/y.jpg".into())), ..Default::default() };
        assert_eq!(image_src(&n, false).as_deref(), Some("file:/x/y.jpg"));
        let n = Notification { desktop_entry: Some("chromium".into()), ..Default::default() };
        assert_eq!(image_src(&n, false).as_deref(), Some("icon:chromium"));
    }

    #[test]
    fn sounds_fall_back_by_name_and_theme() {
        let root = std::env::temp_dir().join(format!("lebedia-sound-test-{}", std::process::id()));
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
