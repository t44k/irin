//! What the system services report, as plain snapshots (also the fixture file format).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChargeState {
    #[default]
    Unknown,
    Charging,
    Discharging,
    Empty,
    Full,
    /// Plugged in, but not charging (e.g. held at a charge threshold).
    NotCharging,
}

impl ChargeState {
    /// From UPower's `State`.
    pub fn from_upower(state: u32) -> ChargeState {
        match state {
            1 => ChargeState::Charging,
            2 | 6 => ChargeState::Discharging,
            3 => ChargeState::Empty,
            4 => ChargeState::Full,
            5 => ChargeState::NotCharging,
            _ => ChargeState::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ChargeState::Unknown => "",
            ChargeState::Charging => "Charging",
            ChargeState::Discharging => "On battery",
            ChargeState::Empty => "Empty",
            ChargeState::Full => "Fully charged",
            ChargeState::NotCharging => "Plugged in, not charging",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatteryState {
    pub percent: f64,
    pub state: ChargeState,
    /// Seconds, as UPower estimates them (0 when it doesn't know).
    pub time_to_empty: u64,
    pub time_to_full: u64,
    /// Watts flowing in or out.
    pub rate: f64,
    /// Full capacity relative to the design capacity, in percent.
    pub health: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfilesState {
    pub active: String,
    /// In the daemon's order (power-saver, balanced, performance).
    pub available: Vec<String>,
    /// Why performance is held back, if it is.
    pub degraded: String,
}

/// What logind lets this session do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogindState {
    /// Whether oppas may act on the machine (a real session, not a nested one).
    pub allowed: bool,
    pub can_suspend: bool,
    pub can_reboot: bool,
    pub can_poweroff: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Security {
    #[default]
    Open,
    Wep,
    /// WPA/WPA2 with a password.
    Wpa,
    /// WPA3 (SAE) only.
    Wpa3,
    /// 802.1X: needs a username and certificates.
    Enterprise,
}

impl Security {
    pub fn label(self) -> &'static str {
        match self {
            Security::Open => "Open",
            Security::Wep => "WEP",
            Security::Wpa => "WPA2",
            Security::Wpa3 => "WPA3",
            Security::Enterprise => "Enterprise",
        }
    }

    pub fn needs_password(self) -> bool {
        !matches!(self, Security::Open)
    }
}

/// A network in range (access points of one SSID, the strongest one's details).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    /// The SSID's bytes in hex: SSIDs needn't be text.
    pub key: String,
    pub name: String,
    pub strength: u8,
    pub security: Security,
    pub saved: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedNetwork {
    pub key: String,
    pub name: String,
    pub uuid: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WifiState {
    /// The radio is on.
    pub enabled: bool,
    /// Not blocked by a hardware switch.
    pub hardware: bool,
    /// The Wi-Fi interface, if there is one.
    pub device: Option<String>,
    pub connected: Option<String>,
    pub connecting: bool,
    /// Signal of the current network, in percent.
    pub signal: Option<u8>,
    /// Filled in while the Wi-Fi page is open.
    pub networks: Vec<Network>,
    pub saved: Vec<SavedNetwork>,
    /// Whether `networks` and `saved` are current.
    pub listed: bool,
    /// A scan we asked for is running.
    pub scanning: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BluetoothDevice {
    pub address: String,
    pub name: String,
    /// A freedesktop icon name (audio-headset, input-mouse, …).
    pub icon: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub battery: Option<u8>,
    /// Signal while discovering.
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BluetoothState {
    /// The adapter's name, if there is one.
    pub adapter: Option<String>,
    pub powered: bool,
    pub discovering: bool,
    /// Connected first, then paired, then the rest, each by name.
    pub devices: Vec<BluetoothDevice>,
    /// Devices with something under way, by address: "Connecting…", "Pairing…".
    pub busy: Vec<(String, String)>,
    /// What pairing asks of the user right now.
    pub request: Option<AgentRequest>,
}

impl BluetoothState {
    pub fn busy(&self, address: &str) -> Option<&str> {
        self.busy.iter().find(|(a, _)| a == address).map(|(_, what)| what.as_str())
    }
}

/// A question from BlueZ while pairing, answered on the Bluetooth page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRequest {
    pub id: u32,
    pub address: String,
    pub name: String,
    pub kind: AgentRequestKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AgentRequestKind {
    /// Type the device's PIN (older devices).
    PinCode,
    /// Type the 6-digit passkey the device shows.
    Passkey,
    /// Type this PIN on the device.
    DisplayPinCode { pin: String },
    /// Type this passkey on the device; `entered` keys so far.
    DisplayPasskey { passkey: u32, entered: u16 },
    /// Does the device show this passkey?
    Confirm { passkey: u32 },
    /// May the device pair?
    Authorize,
    /// May the device use a service?
    AuthorizeService { uuid: String },
}

/// A passkey as devices show it: six digits.
pub fn passkey_label(passkey: u32) -> String {
    format!("{passkey:06}")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerState {
    /// Its D-Bus name, `org.mpris.MediaPlayer2.<…>`.
    pub bus: String,
    /// The process behind the bus name, to find the player's windows.
    pub pid: Option<u32>,
    pub identity: String,
    pub status: PlaybackStatus,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub track_id: String,
    pub length_us: i64,
    pub position_us: i64,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub can_control: bool,
}

/// The keyboard's backlight: its level, 0 (off) to `max`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbdBacklightState {
    pub level: i32,
    pub max: i32,
}

/// Everything known about the services; `None` while a service hasn't reported (or is down).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServicesState {
    pub notifications: NotifyState,
    pub battery: Option<BatteryState>,
    /// The keyboard's backlight, when UPower has one.
    pub kbd_backlight: Option<KbdBacklightState>,
    pub profiles: Option<ProfilesState>,
    pub logind: Option<LogindState>,
    pub wifi: Option<WifiState>,
    pub bluetooth: Option<BluetoothState>,
    /// Media players, as MPRIS reports them.
    pub players: Vec<PlayerState>,
    /// The one the controls act on: the last to start playing, or the one picked.
    pub active_player: Option<String>,
    pub weather: Option<super::weather::WeatherState>,
    /// A forecast is on its way (the weather page's refresh button waits for it).
    #[serde(skip)]
    pub weather_fetching: bool,
    /// Tray icons (StatusNotifierItem), in the order they came.
    pub tray: Vec<TrayItem>,
}

/// An app's tray icon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayItem {
    /// `<bus name><object path>`: how commands find it.
    pub key: String,
    pub id: String,
    pub title: String,
    /// The theme icon's name (and where else to look for it), or its pixels.
    pub icon_name: Option<String>,
    pub icon_theme_path: Option<String>,
    pub pixmap: Option<TrayPixmap>,
    pub tooltip: String,
    /// It needs attention (`NeedsAttention`).
    pub attention: bool,
    /// It has a menu (com.canonical.dbusmenu), and wants it on a left click too.
    pub has_menu: bool,
    pub item_is_menu: bool,
}

/// Icon pixels as cairo's premultiplied ARGB32.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrayPixmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// An entry of a tray icon's menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayMenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// A check mark or radio button, and whether it's on.
    pub toggle: Option<bool>,
    pub children: Vec<TrayMenuItem>,
}

/// A tray icon's menu, as read when asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrayMenu {
    pub key: String,
    pub items: Vec<TrayMenuItem>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

/// How a notification is delivered: chosen by `[[notifications.rule]]`, `[[notifications.app]]`
/// or its hints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyMode {
    /// Never shown: straight into the history.
    Mute,
    /// Shown for a moment, then into the history; never counted on the bell.
    Temporary,
    /// Shown for a moment, then waits under the bell until read.
    #[default]
    Normal,
    /// Stays on screen until dismissed.
    Stationary,
}

impl NotifyMode {
    pub const ALL: [NotifyMode; 4] = [NotifyMode::Mute, NotifyMode::Temporary, NotifyMode::Normal, NotifyMode::Stationary];

    pub fn name(self) -> &'static str {
        match self {
            NotifyMode::Mute => "mute",
            NotifyMode::Temporary => "temporary",
            NotifyMode::Normal => "normal",
            NotifyMode::Stationary => "stationary",
        }
    }

    pub fn parse(name: &str) -> Option<NotifyMode> {
        NotifyMode::ALL.into_iter().find(|m| m.name() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            NotifyMode::Mute => "Mute",
            NotifyMode::Temporary => "Temporary",
            NotifyMode::Normal => "Normal",
            NotifyMode::Stationary => "Stationary",
        }
    }

    /// What it does, in a line.
    pub fn hint(self) -> &'static str {
        match self {
            NotifyMode::Mute => "Not shown: straight into the history",
            NotifyMode::Temporary => "Shown for a moment, then into the history",
            NotifyMode::Normal => "Shown for a moment, then waits under the bell",
            NotifyMode::Stationary => "Stays on screen until dismissed",
        }
    }
}

/// How a notification left the live list for the history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadHow {
    /// Closed by hand.
    #[default]
    Dismissed,
    /// Its pop-up ran out (temporary and transient ones).
    Expired,
    /// Clicked, or one of its actions picked.
    Opened,
    /// Its app got focus.
    Focused,
    /// "Mark read" on the notifications page.
    MarkedRead,
    /// Muted: never shown.
    Muted,
    /// The app took it back.
    ClosedByApp,
    /// Another with its tag took its place.
    Replaced,
    /// Too many were waiting under the bell.
    Overflow,
    /// From the history file of an older oppas.
    Migrated,
}

impl ReadHow {
    /// What the app is told, if anything (it knows already when it closed it itself).
    pub fn close_reason(self) -> Option<crate::services::CloseReason> {
        use crate::services::CloseReason;
        match self {
            ReadHow::Expired | ReadHow::Muted | ReadHow::Overflow => Some(CloseReason::Expired),
            ReadHow::Dismissed | ReadHow::Opened | ReadHow::Focused | ReadHow::MarkedRead => Some(CloseReason::Dismissed),
            ReadHow::Replaced => Some(CloseReason::Undefined),
            ReadHow::ClosedByApp | ReadHow::Migrated => None,
        }
    }

    /// How the history page says it: "dismissed", "muted".
    pub fn label(self) -> &'static str {
        match self {
            ReadHow::Dismissed => "dismissed",
            ReadHow::Expired => "expired",
            ReadHow::Opened => "opened",
            ReadHow::Focused => "seen in the app",
            ReadHow::MarkedRead => "marked read",
            ReadHow::Muted => "muted",
            ReadHow::ClosedByApp => "closed by the app",
            ReadHow::Replaced => "replaced",
            ReadHow::Overflow => "too many waiting",
            ReadHow::Migrated => "from before",
        }
    }
}

/// A read notification as the history keeps it: one JSON line each on disk. A struct of its
/// own, so what's kept for good doesn't follow `Notification`'s changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyRecord {
    pub id: u32,
    pub app_name: String,
    pub desktop_entry: Option<String>,
    pub display_name: Option<String>,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    /// A saved picture's path.
    pub image: Option<String>,
    pub category: Option<String>,
    pub urgency: Urgency,
    pub mode: NotifyMode,
    /// Unix seconds it arrived, and it was read.
    pub received: i64,
    pub read_at: i64,
    pub how: ReadHow,
    /// The external plugin that sent it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

impl NotifyRecord {
    /// A notification as the history records it: no actions, no pixels (`image`: its picture
    /// kept on disk, if any).
    pub fn of(n: &Notification, how: ReadHow, read_at: i64, image: Option<String>) -> NotifyRecord {
        NotifyRecord {
            id: n.id,
            app_name: n.app_name.clone(),
            desktop_entry: n.desktop_entry.clone(),
            display_name: n.display_name.clone(),
            app_icon: n.app_icon.clone(),
            summary: n.summary.clone(),
            body: n.body.clone(),
            image,
            category: n.category.clone(),
            urgency: n.urgency,
            mode: n.mode,
            received: n.received,
            read_at,
            how,
            plugin: n.plugin.clone(),
        }
    }

    /// As a notification, for what shows both (its app, its picture).
    pub fn as_notification(&self) -> Notification {
        Notification {
            id: self.id,
            app_name: self.app_name.clone(),
            desktop_entry: self.desktop_entry.clone(),
            display_name: self.display_name.clone(),
            app_icon: self.app_icon.clone(),
            summary: self.summary.clone(),
            body: self.body.clone(),
            image: self.image.clone().map(NotifyImage::Path),
            category: self.category.clone(),
            urgency: self.urgency,
            mode: self.mode,
            received: self.received,
            plugin: self.plugin.clone(),
            ..Default::default()
        }
    }

    pub fn app_key(&self) -> String {
        match &self.plugin {
            // A plugin's are its own, by its id.
            Some(plugin) => plugin.clone(),
            None => app_key_of(self.desktop_entry.as_deref(), &self.app_name),
        }
    }
}

/// A notification's picture: a file, or pixels sent along (cairo's ARGB32, premultiplied).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyImage {
    Path(String),
    Pixels { width: u32, height: u32, data: Vec<u8> },
}

/// A desktop notification, as an app sent it (the body's markup taken out).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    /// An icon name, a path or a file:// URI.
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    /// Keys and labels; "default" is clicking the notification itself.
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    /// Milliseconds; -1 for the server's default, 0 for never.
    #[serde(default = "server_default")]
    pub expire_timeout: i32,
    pub image: Option<NotifyImage>,
    pub desktop_entry: Option<String>,
    /// The app's name to show, when it isn't `app_name` (`x-kde-display-appname`).
    pub display_name: Option<String>,
    /// Where it came from inside the app: a website, an account (`x-kde-origin-name`).
    pub origin: Option<String>,
    pub category: Option<String>,
    /// Not kept once it's gone from the screen.
    pub transient: bool,
    /// Stays after an action was picked.
    pub resident: bool,
    /// Notifications with the same tag replace each other (volume pop-ups and the like).
    pub stack_tag: Option<String>,
    /// A progress value 0..=100.
    pub value: Option<u8>,
    /// Unix seconds it arrived.
    pub received: i64,
    /// The sound the app asks for: a file, or a name in the sound theme.
    pub sound_file: Option<String>,
    pub sound_name: Option<String>,
    /// Silent, whatever oppas would play.
    pub suppress_sound: bool,
    /// For an answer typed in place (the "inline-reply" action): the field's hint and button.
    pub reply_placeholder: Option<String>,
    pub reply_submit: Option<String>,
    /// How oppas delivers it (decided when it came).
    pub mode: NotifyMode,
    /// The external plugin that sent it (not over D-Bus).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Colours its sender picked for some action buttons, by action key.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub action_colors: std::collections::BTreeMap<String, ButtonColor>,
    /// The mode its sender asked for: the user's rules and per-app choice still decide first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_mode: Option<NotifyMode>,
}

/// A button's colours: its fill, and its text (picked to suit the fill without one). Colour
/// specs as nodes take them: a role (`primary`), `role/alpha` or `#rrggbb`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ButtonColor {
    pub fill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Notification {
    /// The actions shown as buttons ("default" is the notification itself).
    pub fn buttons(&self) -> impl Iterator<Item = &(String, String)> {
        self.actions.iter().filter(|(key, _)| key != "default")
    }

    /// It takes an answer typed in place.
    pub fn can_reply(&self) -> bool {
        self.actions.iter().any(|(key, _)| key == "inline-reply")
    }

    /// The app it's grouped and ruled by: its desktop entry, else its name (lowercase, without
    /// ".desktop"); a plugin's id for a plugin's.
    pub fn app_key(&self) -> String {
        match &self.plugin {
            Some(plugin) => plugin.clone(),
            None => app_key_of(self.desktop_entry.as_deref(), &self.app_name),
        }
    }

    /// The app's name as shown.
    pub fn app_title(&self) -> &str {
        match (self.display_name.as_deref(), self.app_name.as_str()) {
            (Some(name), _) if !name.is_empty() => name,
            (_, "") => "Notification",
            (_, name) => name,
        }
    }

    /// Whether a window with `app_id` belongs to the app that sent it: by desktop entry or
    /// name, either side possibly reverse-DNS (`org.mozilla.firefox` and `firefox`).
    pub fn matches_app_id(&self, app_id: &str) -> bool {
        let app = app_id.trim().to_lowercase();
        // A plugin has no windows.
        if app.is_empty() || self.plugin.is_some() {
            return false;
        }
        let last = |s: &str| s.rsplit('.').next().unwrap_or("").to_string();
        [self.desktop_entry.as_deref(), Some(self.app_name.as_str())]
            .into_iter()
            .flatten()
            .map(|name| without_desktop(name.trim()).to_lowercase())
            .filter(|name| !name.is_empty())
            .any(|name| name == app || last(&app) == name || last(&name) == app)
    }

    /// Where its picture comes from: `notif:<id>` for pixels sent along (`sent`), a file, or
    /// an icon name (the image hint's, else the app's).
    pub fn image_src(&self, sent: bool) -> Option<String> {
        let file = |path: &str| {
            let path = path.strip_prefix("file://").unwrap_or(path);
            path.starts_with('/').then(|| format!("file:{path}"))
        };
        if sent {
            return Some(format!("notif:{}", self.id));
        }
        if let Some(NotifyImage::Path(path)) = &self.image {
            if let Some(src) = file(path) {
                return Some(src);
            }
            // The spec lets `image-path` name an icon too.
            if !path.is_empty() && !path.contains('/') {
                return Some(format!("icon:{path}"));
            }
        }
        match self.app_icon.as_str() {
            "" => self.desktop_entry.as_ref().map(|entry| format!("icon:{}", without_desktop(entry))),
            icon => file(icon).or_else(|| Some(format!("icon:{icon}"))),
        }
    }
}

/// A desktop entry's name without its one ".desktop" (`org.telegram.desktop.desktop` keeps
/// the first).
fn without_desktop(name: &str) -> &str {
    name.strip_suffix(".desktop").unwrap_or(name)
}

/// `expire_timeout` when it isn't said: the server's default (0 would mean never).
fn server_default() -> i32 {
    -1
}

/// The key an app's notifications are grouped and ruled by.
pub fn app_key_of(desktop_entry: Option<&str>, app_name: &str) -> String {
    let entry = desktop_entry.map(|e| without_desktop(e.trim())).filter(|e| !e.is_empty());
    entry.unwrap_or(app_name.trim()).to_lowercase()
}

/// Who shows notifications: oppas, or another program holding the bus name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyOwner {
    /// The server runs (it may still be waiting for the name).
    pub running: bool,
    pub owned: bool,
    /// The program holding the name instead ("noctalia").
    pub other: Option<String>,
}

/// Notifications: the live ones (unread, or still on screen), newest first; the read ones in
/// the history; whether pop-ups are held back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyState {
    pub list: Vec<Notification>,
    pub dnd: bool,
    pub owner: NotifyOwner,
    /// Read ones, newest first: this session's, then pages read back from disk (left out of the
    /// `services` query: `notifications` counts them).
    #[serde(skip)]
    pub history: Vec<NotifyRecord>,
    /// Older ones are still on disk.
    #[serde(skip)]
    pub history_more: bool,
}

impl NotifyState {
    /// What the bell counts: normal ones waiting to be read (stationary ones show on their own,
    /// temporary ones never count).
    pub fn unread(&self) -> usize {
        self.list.iter().filter(|n| n.mode == NotifyMode::Normal).count()
    }

    /// A notification of the app `key` (a live one, else one from the history), for matching
    /// its rules and showing its name; just the key as its name when none is around.
    pub fn for_app(&self, key: &str) -> Notification {
        self.list
            .iter()
            .find(|n| n.app_key() == key)
            .cloned()
            .or_else(|| self.history.iter().find(|r| r.app_key() == key).map(|r| r.as_notification()))
            .unwrap_or_else(|| Notification { app_name: key.to_string(), expire_timeout: -1, ..Default::default() })
    }

    /// The apps that sent something (live first, then the history), newest first, by key.
    pub fn apps(&self) -> Vec<Notification> {
        let mut seen: Vec<Notification> = Vec::new();
        let all = self.list.iter().cloned().chain(self.history.iter().map(NotifyRecord::as_notification));
        for n in all {
            if !seen.iter().any(|s| s.app_key() == n.app_key()) {
                seen.push(n);
            }
        }
        seen
    }
}

/// "now", "5 min", "2 h", "Mon", "28 Nov": how long ago a notification came.
pub fn age_label(received: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::TimeZone;
    let secs = (now.timestamp() - received).max(0);
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => format!("{} h", secs / 3600),
        _ => match chrono::Local.timestamp_opt(received, 0).single() {
            Some(at) if secs < 7 * 86_400 => at.format("%a").to_string(),
            Some(at) => at.format("%d %b").to_string(),
            None => String::new(),
        },
    }
}

/// "3 h 12 min" or "45 min".
pub fn duration_label(secs: u64) -> String {
    let minutes = secs / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// "12h" (whole hours, rounded down) or "42m" under an hour, for the menubar.
pub fn short_duration_label(secs: u64) -> String {
    match secs / 3600 {
        0 => format!("{}m", secs / 60),
        h => format!("{h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_match_their_windows() {
        let n = |entry: Option<&str>, name: &str| Notification { desktop_entry: entry.map(Into::into), app_name: name.into(), ..Default::default() };
        assert!(n(Some("firefox"), "Firefox").matches_app_id("org.mozilla.firefox"));
        assert!(n(None, "Firefox").matches_app_id("firefox"));
        assert!(n(Some("org.telegram.desktop.desktop"), "").matches_app_id("org.telegram.desktop"));
        assert!(n(Some("com.slack.Slack"), "").matches_app_id("Slack"), "reverse-DNS on the notification's side");
        assert!(!n(Some("firefox"), "Firefox").matches_app_id("chromium"));
        assert!(!n(None, "").matches_app_id("firefox"), "no names, no match");
        assert!(!n(None, "Firefox").matches_app_id(""));
        assert_eq!(n(Some("Slack.desktop"), "Slack").app_key(), "slack");
        assert_eq!(n(None, "Signal").app_key(), "signal");
        assert_eq!(n(None, "").app_title(), "Notification");
    }

    #[test]
    fn pictures_come_from_the_best_source() {
        let n = Notification { id: 4, app_icon: "file:///tmp/a.png".into(), ..Default::default() };
        assert_eq!(n.image_src(true).as_deref(), Some("notif:4"));
        assert_eq!(n.image_src(false).as_deref(), Some("file:/tmp/a.png"));
        let n = Notification { app_icon: "firefox".into(), image: Some(NotifyImage::Path("/x/y.jpg".into())), ..Default::default() };
        assert_eq!(n.image_src(false).as_deref(), Some("file:/x/y.jpg"));
        let n = Notification { desktop_entry: Some("chromium.desktop".into()), ..Default::default() };
        assert_eq!(n.image_src(false).as_deref(), Some("icon:chromium"));
        let n = Notification { app_icon: "firefox".into(), image: Some(NotifyImage::Path("mail-unread".into())), ..Default::default() };
        assert_eq!(n.image_src(false).as_deref(), Some("icon:mail-unread"), "image-path may name an icon");
    }

    #[test]
    fn labels() {
        assert_eq!(duration_label(45_833), "12 h 43 min");
        assert_eq!(duration_label(3600), "1 h");
        assert_eq!(duration_label(59), "0 min");
        assert_eq!(short_duration_label(12 * 3600 + 59 * 60), "12h", "hours round down");
        assert_eq!(short_duration_label(6 * 3600), "6h");
        assert_eq!(short_duration_label(42 * 60 + 30), "42m");
        assert_eq!(short_duration_label(59), "0m");
        assert_eq!(ChargeState::from_upower(4), ChargeState::Full);
        let fixture: ServicesState = serde_json::from_str(
            r#"{"battery":{"percent":73,"state":"discharging","time_to_empty":45833,"rate":4.5,"health":98.9},
                "profiles":{"active":"balanced","available":["power-saver","balanced","performance"]}}"#,
        )
        .unwrap();
        assert_eq!(fixture.battery.unwrap().state, ChargeState::Discharging);
        assert_eq!(fixture.profiles.unwrap().available.len(), 3);
    }
}
