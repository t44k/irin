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
    /// Whether lebedia may act on the machine (a real session, not a nested one).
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

impl AgentRequestKind {
    /// Shown, not asked: nothing to answer but Cancel.
    pub fn display_only(&self) -> bool {
        matches!(self, AgentRequestKind::DisplayPinCode { .. } | AgentRequestKind::DisplayPasskey { .. })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(duration_label(45_833), "12 h 43 min");
        assert_eq!(duration_label(3600), "1 h");
        assert_eq!(duration_label(59), "0 min");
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
