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

/// Everything known about the services; `None` while a service hasn't reported (or is down).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServicesState {
    pub notifications: NotifyState,
    pub battery: Option<BatteryState>,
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
    pub expire_timeout: i32,
    pub image: Option<NotifyImage>,
    pub desktop_entry: Option<String>,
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

/// Notifications so far, newest first, and whether pop-ups are held back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyState {
    pub list: Vec<Notification>,
    pub dnd: bool,
    /// Arrived since the notifications page was last looked at.
    pub unread: usize,
    pub owner: NotifyOwner,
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
