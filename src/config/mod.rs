//! `~/.config/rini/config.toml`.

pub mod action;
pub mod edit;
pub mod keys;
pub mod keysheet;
pub mod notify;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use regex::Regex;
use serde::Deserialize;

pub use action::Action;
use keys::{ButtonCombo, KeyCombo, ModKey, parse_button_combo, parse_key_combo};

use crate::theme::{ColorRef, ThemeConfig};

pub const DEFAULT_CONFIG: &str = include_str!("../../resources/default-config.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub autostart: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub general: General,
    pub input: Input,
    pub gesture: Vec<GestureConfig>,
    pub output: Vec<OutputConfig>,
    pub layout: LayoutConfig,
    pub decoration: Decoration,
    pub background: BackgroundConfig,
    pub theme: ThemeConfig,
    pub ui: UiConfig,
    /// The menu island.
    pub menu: MenuConfig,
    /// The hub (`[panel]` before).
    #[serde(rename = "hub", alias = "panel")]
    pub panel: PanelConfig,
    pub notifications: NotificationsConfig,
    pub lock: LockConfig,
    pub idle: IdleConfig,
    /// Night light: warmer colours after sunset or between two times.
    pub night: NightConfig,
    pub animations: Animations,
    pub special: Vec<SpecialConfig>,
    pub xwayland: Xwayland,
    pub clipboard: Clipboard,
    pub screenshot: ScreenshotConfig,
    pub binds: BTreeMap<String, BindValue>,
    pub mouse_binds: BTreeMap<String, String>,
    pub window_rule: Vec<WindowRuleConfig>,
    /// `[plugins.<id>]`: settings of built-in plugins (checked against their own types) and
    /// external plugins: installed ones (switched on by their table) and any table with an
    /// `exec`.
    pub plugins: BTreeMap<String, toml::Table>,

    #[serde(skip)]
    pub compiled: Compiled,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            autostart: Vec::new(),
            env: BTreeMap::new(),
            general: General::default(),
            input: Input::default(),
            gesture: Vec::new(),
            output: Vec::new(),
            layout: LayoutConfig::default(),
            decoration: Decoration::default(),
            background: BackgroundConfig::default(),
            theme: ThemeConfig::default(),
            ui: UiConfig::default(),
            menu: MenuConfig::default(),
            panel: PanelConfig::default(),
            notifications: NotificationsConfig::default(),
            idle: IdleConfig::default(),
            lock: LockConfig::default(),
            night: NightConfig::default(),
            animations: Animations::default(),
            special: Vec::new(),
            xwayland: Xwayland::default(),
            clipboard: Clipboard::default(),
            screenshot: ScreenshotConfig::default(),
            binds: BTreeMap::new(),
            mouse_binds: BTreeMap::new(),
            window_rule: Vec::new(),
            plugins: BTreeMap::new(),
            compiled: Compiled::default(),
        }
    }
}

/// Binds, rules and gestures parsed into their runtime form.
#[derive(Debug, Clone, Default)]
pub struct Compiled {
    pub binds: Vec<KeyBind>,
    pub mouse_binds: Vec<MouseBind>,
    pub rules: Vec<WindowRule>,
    /// `[[notifications.rule]]`, ready to match.
    pub notify_rules: Vec<notify::NotifyRule>,
    pub gestures: Vec<Gesture>,
    pub mod_key: Option<ModKey>,
    /// The modifiers of the `place <dir>` binds: holding them shows where the next window
    /// opens.
    pub place_mods: Option<keys::Mods>,
    /// The modifiers of the `expand <dir>` binds: held, the focused tile's cover shows.
    pub expand_mods: Option<keys::Mods>,
    /// Binds and gestures left out because they didn't parse (an action this build doesn't
    /// know, say): the rest of the file still applies.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    #[serde(rename = "mod")]
    pub mod_key: String,
    pub focus_follows_mouse: bool,
    /// Moves the pointer into a window that gets the focus some other way than the pointer
    /// (keys, a new window, a closed one).
    pub mouse_follows_focus: bool,
    /// The event loop's nice level (-20 to 19), as far as RLIMIT_NICE allows; applied at start.
    pub nice: i32,
    /// Realtime scheduling (SCHED_RR) for the event loop, within RLIMIT_RTPRIO; applied at start.
    pub realtime: bool,
    /// Whether apps may maximize themselves (the `maximize` action always works).
    pub allow_client_maximize: bool,
    pub cursor_theme: String,
    pub cursor_size: u32,
    /// Runs `Terminal=true` apps from the launcher (`<terminal> -e <command>`).
    pub terminal: String,
}

impl Default for General {
    fn default() -> Self {
        General {
            mod_key: "Super".into(),
            focus_follows_mouse: false,
            mouse_follows_focus: true,
            nice: -11,
            realtime: false,
            allow_client_maximize: false,
            cursor_theme: String::new(),
            cursor_size: 24,
            terminal: "alacritty".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub keyboard: Keyboard,
    pub pointer: PointerSettings,
    pub touchpad: TouchpadSettings,
    pub device: Vec<DeviceConfig>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    pub layout: String,
    pub variant: String,
    pub options: String,
    pub model: String,
    pub rules: String,
    pub repeat_rate: i32,
    pub repeat_delay: i32,
    /// Num Lock on as the keymap is made (at the start, after a change).
    pub numlock: bool,
    /// The keyboard's backlight goes off after this many seconds without input, and comes back
    /// with the next (0: it stays).
    pub backlight_off_after: u64,
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard {
            layout: String::new(),
            variant: String::new(),
            options: String::new(),
            model: String::new(),
            rules: String::new(),
            repeat_rate: 25,
            repeat_delay: 600,
            numlock: false,
            backlight_off_after: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccelProfile {
    Flat,
    Adaptive,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PointerSettings {
    pub accel_profile: Option<AccelProfile>,
    pub accel_speed: Option<f64>,
    /// Natural (content follows the fingers) scrolling: up and down, and sideways too unless
    /// `natural_scroll_horizontal` says otherwise.
    pub natural_scroll: Option<bool>,
    pub natural_scroll_horizontal: Option<bool>,
    pub left_handed: Option<bool>,
    pub middle_emulation: Option<bool>,
    /// How far a scroll goes: up and down, and sideways unless `scroll_factor_horizontal` is set.
    pub scroll_factor: Option<f64>,
    pub scroll_factor_horizontal: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TouchpadSettings {
    pub accel_profile: Option<AccelProfile>,
    pub accel_speed: Option<f64>,
    pub natural_scroll: Option<bool>,
    pub natural_scroll_horizontal: Option<bool>,
    pub left_handed: Option<bool>,
    pub middle_emulation: Option<bool>,
    pub scroll_factor: Option<f64>,
    pub scroll_factor_horizontal: Option<f64>,
    /// Off while a mouse is plugged in.
    pub disable_with_mouse: Option<bool>,
    pub tap: Option<bool>,
    pub tap_and_drag: Option<bool>,
    pub drag_lock: Option<bool>,
    pub dwt: Option<bool>,
    /// "button-areas" or "clickfinger".
    pub click_method: Option<String>,
    /// "lrm" or "lmr".
    pub tap_button_map: Option<String>,
    pub disabled_while_typing: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceConfig {
    /// libinput device name, compared case-insensitively with spaces and dashes treated alike.
    pub name: String,
    pub accel_profile: Option<AccelProfile>,
    pub accel_speed: Option<f64>,
    pub natural_scroll: Option<bool>,
    pub left_handed: Option<bool>,
    pub scroll_factor: Option<f64>,
    pub enabled: Option<bool>,
    /// The monitor a touchscreen is on: a connector name or `desc:<text>`, as `[[output]] match`
    /// (by default the built-in panel, else the first monitor).
    pub output: Option<String>,
}

impl DeviceConfig {
    pub fn matches(&self, device_name: &str) -> bool {
        normalize_device_name(&self.name) == normalize_device_name(device_name)
    }
}

pub fn normalize_device_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace([' ', '_'], "-")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GestureDirection {
    Left,
    Right,
    Up,
    Down,
    /// Shorthand: left runs `<action> next`, right runs `<action> prev`.
    Horizontal,
    /// Shorthand: up runs `<action> next`, down runs `<action> prev`.
    Vertical,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureConfig {
    pub fingers: u32,
    pub direction: GestureDirection,
    pub action: String,
}

#[derive(Debug, Clone)]
pub struct Gesture {
    pub fingers: u32,
    pub direction: action::Direction,
    pub action: Action,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputConfig {
    /// Connector name (`eDP-1`) or `desc:<text>` matched against "<make> <model> <serial>".
    #[serde(rename = "match")]
    pub match_: String,
    /// `WIDTHxHEIGHT[@REFRESH]` (without a refresh rate, the highest at that size) or `preferred`
    /// (the default: the preferred size at its highest refresh rate).
    pub mode: Option<String>,
    pub scale: Option<f64>,
    pub position: Option<[i32; 2]>,
    /// normal, 90, 180, 270, flipped, flipped-90, flipped-180, flipped-270.
    pub transform: Option<String>,
    pub enabled: Option<bool>,
    /// Variable refresh rate: true or false, or "on-demand" (on while a fullscreen window
    /// shows, or the focused window says it's a game or a video).
    pub vrr: Option<crate::backend::vrr::VrrSetting>,
    /// The menu island and rail on this output at start: full, compact or hidden
    /// (`[layout.rail] mode` by default).
    pub rail: Option<RailMode>,
    /// Which side of this output the menu island and rail are on (`[layout.rail] side` by
    /// default).
    pub rail_side: Option<RailSide>,
    /// Night light on this monitor (on by default).
    pub night: Option<bool>,
    /// Touch input on this monitor (on by default).
    pub touch: Option<bool>,
}

/// Whether a `[[output]] match`-style matcher (a connector name or `desc:<text>`) names this
/// output.
pub fn output_matches(matcher: &str, connector: &str, description: &str) -> bool {
    match matcher.strip_prefix("desc:") {
        Some(desc) => description.to_lowercase().contains(&desc.trim().to_lowercase()),
        None => matcher == connector,
    }
}

impl OutputConfig {
    pub fn matches(&self, connector: &str, description: &str) -> bool {
        output_matches(&self.match_, connector, description)
    }

    pub fn parsed_mode(&self) -> Option<(i32, i32, Option<f64>)> {
        let mode = self.mode.as_deref()?;
        if mode == "preferred" {
            return None;
        }
        let (size, refresh) = match mode.split_once('@') {
            Some((size, refresh)) => (size, refresh.trim_end_matches("Hz").parse().ok()),
            None => (mode, None),
        };
        let (w, h) = size.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?, refresh))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayoutConfig {
    /// Tiling algorithm for new boards.
    pub default: String,
    /// Around the work area.
    pub gaps_out: f64,
    /// Between tiles of a board.
    pub gaps_in: f64,
    /// A board with a single window on the canvas shows it to the screen's edges, without a
    /// border (the rail's side keeps its margin).
    pub smart_gaps: bool,
    /// How wide the grab area across the line between two tiles is (logical px): dragging
    /// there resizes both, even where there is no gap between them.
    pub resize_grab: f64,
    /// Tiles never get smaller than their apps say they can be (an app's minimum size): the
    /// lines between tiles move to make room, where there is room.
    pub respect_min_size: bool,
    /// The board rail (`[layout.stage]` before).
    #[serde(rename = "rail", alias = "stage")]
    pub stage: StageConfig,
    pub groups: GroupsConfig,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        LayoutConfig {
            default: "dwindle".into(),
            gaps_out: 8.0,
            gaps_in: 8.0,
            smart_gaps: true,
            resize_grab: 10.0,
            respect_min_size: false,
            stage: StageConfig::default(),
            groups: GroupsConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GroupsConfig {
    /// New windows join the focused tile when it is a group.
    pub join: bool,
    pub titlebar_height: f64,
}

impl Default for GroupsConfig {
    fn default() -> Self {
        GroupsConfig { join: true, titlebar_height: 28.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StageConfig {
    /// The board rail's width as a fraction of the work area (`strip_width` before).
    #[serde(rename = "width", alias = "strip_width")]
    pub strip_width: f64,
    /// Around the rail's boards and the menu island (`strip_margin` before).
    #[serde(rename = "margin", alias = "strip_margin")]
    pub strip_margin: f64,
    pub thumb_spacing: f64,
    pub thumb_rounding: f64,
    /// Maximum cover-flow tilt in degrees.
    pub max_tilt: f64,
    /// Focal length in units of the upright thumbnail height.
    pub perspective: f64,
    /// Upper bound for live thumbnail refreshes per second.
    pub thumbnail_fps: u32,
    /// How the menu island and the rail show: full, compact (an icon column, the clock as hour
    /// over minute; hovering it shows it full) or hidden (hovering the screen's edge on its side
    /// shows it). `rail cycle` (Mod+M) steps through them on an output.
    pub mode: RailMode,
    /// Hidden keeps a slim strip on the screen's edge, over the canvas: the clock and the
    /// workspace, then the boards' icons (resting on it shows the rail). Off: nothing until the
    /// pointer touches the edge.
    pub hidden_strip: bool,
    /// How far down from the screen's top the strip's clock island starts (logical px).
    pub hidden_strip_top: f64,
    /// Which side of the screen the menu island and the rail are on (`[[output]] rail_side`
    /// for one monitor).
    pub side: RailSide,
}

/// The side of the screen the menu island and the board rail are on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RailSide {
    #[default]
    Left,
    Right,
}

impl RailSide {
    pub fn name(self) -> &'static str {
        match self {
            RailSide::Left => "left",
            RailSide::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RailMode {
    #[default]
    Full,
    Compact,
    Hidden,
}

impl RailMode {
    pub fn parse(name: &str) -> Option<RailMode> {
        Some(match name {
            "full" => RailMode::Full,
            "compact" => RailMode::Compact,
            "hidden" => RailMode::Hidden,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            RailMode::Full => "full",
            RailMode::Compact => "compact",
            RailMode::Hidden => "hidden",
        }
    }

    /// Full, compact, hidden, and round again.
    pub fn next(self) -> RailMode {
        match self {
            RailMode::Full => RailMode::Compact,
            RailMode::Compact => RailMode::Hidden,
            RailMode::Hidden => RailMode::Full,
        }
    }
}

impl Default for StageConfig {
    fn default() -> Self {
        StageConfig {
            strip_width: 0.18,
            strip_margin: 14.0,
            thumb_spacing: 18.0,
            thumb_rounding: 6.0,
            max_tilt: 82.0,
            perspective: 4.0,
            thumbnail_fps: 30,
            mode: RailMode::Full,
            hidden_strip: true,
            hidden_strip_top: 100.0,
            side: RailSide::Left,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Decoration {
    pub border_width: f64,
    /// Overrides the theme's `primary`.
    pub active_border: Option<ColorRef>,
    /// Overrides the theme's `outline_variant`.
    pub inactive_border: Option<ColorRef>,
    /// Pinned windows and the windows of pinned boards, focused and not: the theme's `tertiary`
    /// and `tertiary_container` by default.
    pub pinned_active_border: Option<ColorRef>,
    pub pinned_inactive_border: Option<ColorRef>,
    pub corner_radius: f64,
    pub dim_special: f32,
    /// How strongly what's behind a shown special workspace is blurred: passes, 0 (off) to 8.
    pub special_blur: u32,
    /// How strongly what's behind translucent windows that ask for it (kitty's
    /// `background_blur`, ext-background-effect and KDE blur) is blurred: halvings, 0 (off) to 8.
    pub window_blur: u32,
    pub background: Color,
}

impl Default for Decoration {
    fn default() -> Self {
        Decoration {
            border_width: 2.0,
            active_border: None,
            inactive_border: None,
            pinned_active_border: None,
            pinned_inactive_border: None,
            corner_radius: 10.0,
            dim_special: 0.3,
            special_blur: 5,
            window_blur: 4,
            background: Color([0.07, 0.07, 0.09, 1.0]),
        }
    }
}

/// The wallpaper, drawn under everything (layer-shell backgrounds included).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackgroundConfig {
    /// A png, jpeg or webp file; `~/` is the home directory. Without one, the background is
    /// `decoration.background`, which also fills around the image.
    pub image: Option<String>,
    pub mode: WallpaperMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperMode {
    /// Cover the output, cropping what doesn't fit.
    #[default]
    Fill,
    /// Show the whole image, letterboxed.
    Fit,
    Center,
    Stretch,
    Tile,
}

/// rini's own UI: titlebars, rinimenu, the launcher and the lock screen. Colors come from the
/// theme; each key here overrides one (a hex color or a role name, see `theme::ColorRef`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// Pango font description for text.
    pub font: String,
    /// A Nerd Font for icons.
    pub icon_font: String,
    /// Panel background (rinimenu, launcher); `surface_container` at `[theme] opacity`.
    pub bg: Option<ColorRef>,
    /// Text; `on_surface`.
    pub fg: Option<ColorRef>,
    /// Secondary text; `on_surface_variant`.
    pub dim: Option<ColorRef>,
    /// Hovered rows and strokes; `on_surface` at 8%.
    pub highlight: Option<ColorRef>,
    /// Tab bar background; `surface_container_high`.
    pub titlebar: Option<ColorRef>,
    /// Low battery, failed unlock, high load; `error`.
    pub warning: Option<ColorRef>,
    /// Special workspaces; `tertiary`.
    pub special: Option<ColorRef>,
    pub radius: f64,
    /// Freedesktop icon theme for the launcher.
    pub icon_theme: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig {
            font: "Noto Sans 10".into(),
            icon_font: "MesloLGL Nerd Font Propo 11".into(),
            bg: None,
            fg: None,
            dim: None,
            highlight: None,
            titlebar: None,
            warning: None,
            special: None,
            radius: 12.0,
            icon_theme: "breeze-dark".into(),
        }
    }
}

/// `[plugins.weather]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WeatherConfig {
    pub enabled: bool,
    /// A place name ("Budapest, Hungary"); looked up once, its coordinates are saved next to it.
    pub location: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub units: WeatherUnits,
    pub refresh_minutes: u64,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        WeatherConfig { enabled: true, location: None, latitude: None, longitude: None, units: WeatherUnits::Metric, refresh_minutes: 30 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeatherUnits {
    #[default]
    Metric,
    Imperial,
}

impl Config {
    /// A built-in plugin's settings, defaults where the table is missing.
    pub fn plugin_settings<T: serde::de::DeserializeOwned + Default>(&self, id: &str) -> T {
        self.plugins
            .get(id)
            .and_then(|table| toml::Value::Table(table.clone()).try_into().ok())
            .unwrap_or_default()
    }

    pub fn weather(&self) -> WeatherConfig {
        self.plugin_settings("weather")
    }

    /// Where night light follows the sun from: `[night]`, else the weather's place.
    pub fn night_location(&self) -> Option<(f64, f64)> {
        let night = &self.night;
        if let (Some(lat), Some(lon)) = (night.latitude, night.longitude) {
            return Some((lat, lon));
        }
        let weather = self.weather();
        Some((weather.latitude?, weather.longitude?))
    }
}

/// The control center under rinimenu.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PanelConfig {
    /// Logical pixels (at least as wide as the menubar card).
    pub width: f64,
    pub max_height: f64,
}

impl Default for PanelConfig {
    fn default() -> Self {
        PanelConfig { width: 460.0, max_height: 680.0 }
    }
}

/// Desktop notifications: rini's own server, and its pop-ups under the menubar.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationsConfig {
    /// Run the notification server. While another one (noctalia, mako) holds the bus name,
    /// rini waits for it to quit.
    pub enabled: bool,
    /// Take the bus name from another server at start, if it lets go.
    pub take_over: bool,
    /// Pop-ups shown at once under the menubar.
    pub max_popups: usize,
    /// Seconds a pop-up stays when the app doesn't say (less for low urgency; critical ones
    /// stay until dismissed).
    pub timeout: f64,
    /// Notifications waiting under the bell at most; older ones move to the history.
    pub history: usize,
    /// Read notifications are written to the history file (the state directory), kept until
    /// "Clear history"; off, only this session's show. Turning it off deletes nothing.
    pub keep_history: bool,
    /// Played when a notification comes and its app asks for none: a name in the sound theme
    /// or a file; "" for silence. Do not disturb silences all but critical ones.
    pub sound: String,
    /// The freedesktop sound theme names are looked up in.
    pub sound_theme: String,
    /// `[[notifications.app]]`: an app's mode (what the gear on a notification sets).
    pub app: Vec<notify::NotifyAppConfig>,
    /// `[[notifications.rule]]`: modes by app and content, checked first.
    pub rule: Vec<notify::NotifyRuleConfig>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        NotificationsConfig {
            enabled: true,
            take_over: false,
            max_popups: 3,
            timeout: 6.0,
            history: 100,
            keep_history: true,
            sound: "message-new-instant".into(),
            sound_theme: "freedesktop".into(),
            app: Vec::new(),
            rule: Vec::new(),
        }
    }
}

/// The built-in lock screen.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LockConfig {
    /// PAM service that checks the password.
    pub pam_service: String,
    /// Unlock with an enrolled fingerprint too (fprintd), while the screen is on.
    pub fingerprint: bool,
    /// Old names of `[idle] lock` and `screen_off`; `[idle]` wins when both are set.
    pub idle_timeout: Option<u64>,
    pub dpms_timeout: Option<u64>,
}

impl Default for LockConfig {
    fn default() -> Self {
        LockConfig { pam_service: "login".into(), fingerprint: true, idle_timeout: None, dpms_timeout: None }
    }
}

/// What happens when you're away: timeouts in seconds (0 = never) and what may keep it awake.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdleConfig {
    pub lock: Option<u64>,
    pub screen_off: Option<u64>,
    pub sleep: u64,
    /// Lock the screen before the machine sleeps (lid, menu, idle or `systemctl suspend`).
    pub lock_before_sleep: bool,
    /// Lock when the lid closes and no other screen stays on.
    pub lock_on_lid_close: bool,
    /// The keep-awake level at startup: off, monitors, machine or lid. Changes made at runtime
    /// aren't saved, so a laptop isn't left running in a bag by accident.
    pub keep_awake: crate::power::KeepAwake,
    /// While keep-awake holds sleep off: sleep anyway on battery at or below this percent (0:
    /// never).
    pub battery_sleep: u8,
    /// The built-in panel the lid covers; eDP, LVDS and DSI outputs by default.
    pub lid_output: Option<String>,
}

impl Default for IdleConfig {
    fn default() -> Self {
        IdleConfig {
            lock: None,
            screen_off: None,
            sleep: 0,
            lock_before_sleep: true,
            lock_on_lid_close: true,
            keep_awake: crate::power::KeepAwake::Off,
            battery_sleep: 0,
            lid_output: None,
        }
    }
}

/// When night light comes on by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NightSchedule {
    /// Only when switched on (`night on`, the Monitors page or the toolbar).
    #[default]
    Off,
    /// From sunset to sunrise, at `[night]` or `[plugins.weather]` latitude and longitude.
    Sun,
    /// From `start` to `end`.
    Times,
    Always,
}

impl NightSchedule {
    /// As written in the config.
    pub fn as_str(self) -> &'static str {
        match self {
            NightSchedule::Off => "off",
            NightSchedule::Sun => "sun",
            NightSchedule::Times => "times",
            NightSchedule::Always => "always",
        }
    }
}

/// `[night]`: night light, a warmer white point (less blue) set through the monitors' gamma
/// tables.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NightConfig {
    pub schedule: NightSchedule,
    /// `HH:MM`: when it starts warming up and when it's back to normal (`schedule = "times"`, and
    /// for `sun` without a place).
    pub start: String,
    pub end: String,
    /// The colour temperature at night, in kelvin (1500–6500; daylight is 6500).
    pub temperature: u32,
    /// Minutes it takes to warm up after the start and to cool down before the end.
    pub fade: u32,
    /// Where the sun is followed from; `[plugins.weather]`'s place by default.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

impl Default for NightConfig {
    fn default() -> Self {
        NightConfig {
            schedule: NightSchedule::Off,
            start: "20:00".into(),
            end: "07:00".into(),
            temperature: 3500,
            fade: 30,
            latitude: None,
            longitude: None,
        }
    }
}

/// The night light's warmest and coolest temperatures.
pub const NIGHT_MIN_K: u32 = 1500;
pub const NIGHT_MAX_K: u32 = 6500;

impl NightConfig {
    /// The start and end as minutes after midnight (the defaults where unreadable).
    pub fn times(&self) -> (u32, u32) {
        (parse_clock(&self.start).unwrap_or(20 * 60), parse_clock(&self.end).unwrap_or(7 * 60))
    }

    pub fn temperature(&self) -> u32 {
        self.temperature.clamp(NIGHT_MIN_K, NIGHT_MAX_K)
    }

    pub fn fade_minutes(&self) -> u32 {
        self.fade.min(180)
    }
}

/// `HH:MM` as minutes after midnight.
pub fn parse_clock(text: &str) -> Option<u32> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Minutes after midnight as `HH:MM`.
pub fn format_clock(minutes: u32) -> String {
    let minutes = minutes % (24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

impl Config {
    /// The idle timeouts, with the old `[lock]` names as fallbacks.
    pub fn idle_timeouts(&self) -> crate::power::idle::Timeouts {
        let secs = |s: u64| (s > 0).then(|| std::time::Duration::from_secs(s));
        crate::power::idle::Timeouts {
            lock: secs(self.idle.lock.or(self.lock.idle_timeout).unwrap_or(0)),
            screen_off: secs(self.idle.screen_off.or(self.lock.dpms_timeout).unwrap_or(0)),
            sleep: secs(self.idle.sleep),
        }
    }
}

/// rinimenu, the card above the strip: the clock, and widgets from plugins in two lanes.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuConfig {
    pub enabled: bool,
    pub height: f64,
    /// The clock and date on the left.
    pub clock: bool,
    /// strftime formats.
    pub clock_format: String,
    pub date_format: String,
    /// Widget ids of the upper and lower lane, in order (`rini msg widgets` lists them).
    pub top: Vec<String>,
    pub bottom: Vec<String>,
    /// Widgets shown for a moment under the clock when their value changes.
    pub temporary: Vec<String>,
    /// Buttons along the bottom of the card while the pointer is on it (`[]` for none).
    pub toolbar: Vec<String>,
    /// How long a temporary widget stays, in milliseconds.
    pub flash_ms: u64,
}

impl Default for MenuConfig {
    fn default() -> Self {
        let ids = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
        MenuConfig {
            enabled: true,
            height: 64.0,
            clock: true,
            clock_format: "%H:%M".into(),
            date_format: "%a %d %b".into(),
            top: ids(&["workspace", "keep-awake", "cpu"]),
            bottom: ids(&["notifications", "bluetooth", "wifi", "battery"]),
            temporary: ids(&["volume", "mic", "brightness", "media"]),
            toolbar: ids(&["launcher", "screenshot", "wifi", "bluetooth", "keep-awake", "night", "notifications", "clipboard", "settings", "power"]),
            flash_ms: 2000,
        }
    }
}

/// Straight-alpha RGBA in 0..1, written as `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub [f32; 4]);

impl Color {
    /// Opaque `0xrrggbb`.
    pub const fn from_rgb(hex: u32) -> Color {
        const fn channel(hex: u32, shift: u32) -> f32 {
            ((hex >> shift) & 0xff) as f32 / 255.0
        }
        Color([channel(hex, 16), channel(hex, 8), channel(hex, 0), 1.0])
    }

    pub fn with_alpha(self, alpha: f32) -> Color {
        let [r, g, b, _] = self.0;
        Color([r, g, b, alpha])
    }

    /// Premultiplied components, as smithay's renderer expects.
    pub fn premultiplied(self) -> [f32; 4] {
        let [r, g, b, a] = self.0;
        [r * a, g * a, b * a, a]
    }

    /// `#rrggbb`, or `#rrggbbaa` when not opaque.
    pub fn to_hex(self) -> String {
        let [r, g, b, a] = self.0.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }
    }
}

impl TryFrom<String> for Color {
    type Error = anyhow::Error;

    fn try_from(s: String) -> anyhow::Result<Self> {
        let hex = s.trim().trim_start_matches('#');
        // Checked first so the byte slicing below can't split a multi-byte character.
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("bad color `{s}`, expected #rrggbb or #rrggbbaa");
        }
        let byte = |i: usize| -> anyhow::Result<f32> {
            let v = u8::from_str_radix(&hex[i..i + 2], 16).with_context(|| format!("bad color `{s}`"))?;
            Ok(f32::from(v) / 255.0)
        };
        match hex.len() {
            6 => Ok(Color([byte(0)?, byte(2)?, byte(4)?, 1.0])),
            8 => Ok(Color([byte(0)?, byte(2)?, byte(4)?, byte(6)?])),
            _ => bail!("bad color `{s}`, expected #rrggbb or #rrggbbaa"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animations {
    pub enabled: bool,
    pub curves: BTreeMap<String, CurveConfig>,
    pub windows: AnimConfig,
    pub workspaces: AnimConfig,
    pub special: AnimConfig,
    /// Boards moving along the rail and onto the canvas (`stage` before).
    #[serde(rename = "rail", alias = "stage")]
    pub stage: AnimConfig,
}

impl Default for Animations {
    fn default() -> Self {
        let mut curves = BTreeMap::new();
        curves.insert("quick".into(), CurveConfig::Bezier { bezier: [0.15, 0.0, 0.1, 1.0] });
        curves.insert(
            "easy".into(),
            CurveConfig::Spring { spring: SpringConfig { mass: 1.0, stiffness: 2000.0, damping: 70.0 } },
        );
        Animations {
            enabled: true,
            curves,
            windows: AnimConfig { curve: "easy".into(), ms: 150 },
            workspaces: AnimConfig { curve: "quick".into(), ms: 250 },
            special: AnimConfig { curve: "quick".into(), ms: 100 },
            stage: AnimConfig { curve: "easy".into(), ms: 200 },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimConfig {
    pub curve: String,
    pub ms: u32,
}

impl Default for AnimConfig {
    fn default() -> Self {
        AnimConfig { curve: "quick".into(), ms: 200 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum CurveConfig {
    Bezier { bezier: [f64; 4] },
    Spring { spring: SpringConfig },
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpringConfig {
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpecialConfig {
    pub name: String,
    /// What the workspace indicator shows while it's up: any short text ("~" for a console);
    /// "S" when not set.
    pub label: Option<String>,
    /// Command spawned (into this special workspace) when it is shown while empty.
    pub spawn_on_empty: Option<String>,
    /// Commands started with rini whose windows open here, without showing it.
    pub autostart: Vec<String>,
    /// Fraction of the work area height the workspace covers, anchored at the top.
    pub height: f64,
    pub gaps: Option<f64>,
    pub border: bool,
    pub dim: Option<f32>,
    /// Blur passes behind it; `[decoration] special_blur` by default.
    pub blur: Option<u32>,
    /// Show the board rail; without it the workspace is a single tiled board (`strip` before).
    #[serde(rename = "rail", alias = "strip")]
    pub strip: bool,
}

impl Default for SpecialConfig {
    fn default() -> Self {
        SpecialConfig {
            name: action::DEFAULT_SPECIAL.into(),
            label: None,
            spawn_on_empty: None,
            autostart: Vec::new(),
            height: 1.0,
            gaps: None,
            border: true,
            dim: None,
            blur: None,
            strip: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Xwayland {
    pub enabled: bool,
    pub path: String,
}

impl Default for Xwayland {
    fn default() -> Self {
        Xwayland { enabled: true, path: "xwayland-satellite".into() }
    }
}

/// `[screenshot]`: where `screenshot` saves, and what `screenshot … edit` hands the picture to.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenshotConfig {
    /// The folder shots are saved in (`~/` works); the default is Screenshots in the XDG
    /// pictures folder.
    pub dir: Option<String>,
    /// A command reading the PNG on its standard input (`swappy -f -`, `swash --stdin`). Without
    /// one, `edit` saves and copies like a plain shot.
    pub editor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    /// App ids that get Ctrl+Shift+key instead of Ctrl+key from `send-shortcut`, besides the
    /// terminals rini recognises by themselves (their .desktop files, and the usual ones).
    pub terminals: Vec<String>,
    /// Keep a history of what's copied, and hold the clipboard so it outlives the app.
    pub history: bool,
    /// Copies kept.
    pub keep: usize,
    /// Seconds the latest copies show under the menubar after something's copied.
    pub show_seconds: f64,
    /// Keep the history (text and pictures) across restarts, in the state directory.
    pub persist: bool,
    /// Copies bigger than this many MiB (in one type) aren't kept.
    pub max_size: usize,
    /// Apps whose copies are left alone: not kept, not held (password managers).
    pub ignore: Vec<String>,
}

impl Default for Clipboard {
    fn default() -> Self {
        let strings = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        Clipboard {
            terminals: strings(&["Alacritty", "kitty", "com.mitchellh.ghostty", "org.kde.konsole", "org.gnome.Terminal", "foot"]),
            history: true,
            keep: 50,
            show_seconds: 5.0,
            persist: true,
            max_size: 16,
            ignore: strings(&["org.keepassxc.KeePassXC", "KeePassXC", "Bitwarden", "1Password", "com.bitwarden.desktop"]),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum BindValue {
    Action(String),
    Table {
        action: String,
        #[serde(default)]
        repeat: bool,
        #[serde(default)]
        locked: bool,
        /// What the keys sheet (Mod+/) says it does, in place of its own words for the action.
        #[serde(default)]
        desc: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct KeyBind {
    pub combo: KeyCombo,
    pub action: Action,
    pub repeat: bool,
    pub locked: bool,
    pub desc: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MouseBind {
    pub combo: ButtonCombo,
    pub action: Action,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowRuleConfig {
    pub app_id: Option<String>,
    pub title: Option<String>,
    /// A workspace number, `special` or `special:<name>`.
    pub workspace: Option<String>,
    pub silent: bool,
    pub floating: Option<bool>,
    /// A floating window's size: logical pixels (`[900, 600]`) or shares of the output
    /// (`["65%", "70%"]`).
    pub size: Option<[RuleLength; 2]>,
    pub fullscreen: Option<bool>,
    /// Open on a board of its own instead of joining the current one (`new_set` before).
    #[serde(rename = "new_board", alias = "new_set")]
    pub new_set: bool,
    /// Show it in every set and workspace of its output: floating above them if it floats
    /// (picture-in-picture windows do by default), else tiled in a band the sets leave free.
    pub pin: Option<bool>,
    /// How opaque it is while it floats and isn't focused (0.2–1.0).
    pub opacity: Option<f64>,
}

/// The least opaque a window gets (a rule's `opacity`, the `opacity` action).
pub const MIN_OPACITY: f64 = 0.2;

/// A window rule's width or height: logical pixels (`900`) or a share of the output (`"65%"`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "RawLength")]
pub enum RuleLength {
    Px(i32),
    Percent(f64),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawLength {
    Px(i32),
    Text(String),
}

impl TryFrom<RawLength> for RuleLength {
    type Error = String;

    fn try_from(raw: RawLength) -> Result<Self, String> {
        match raw {
            RawLength::Px(px) => Ok(RuleLength::Px(px)),
            RawLength::Text(text) => text
                .trim()
                .strip_suffix('%')
                .and_then(|n| n.trim().parse::<f64>().ok())
                .filter(|p| *p > 0.0 && *p <= 100.0)
                .map(RuleLength::Percent)
                .ok_or_else(|| format!("`{text}`: a size is pixels, or a percentage like \"65%\"")),
        }
    }
}

impl RuleLength {
    /// In logical pixels; a percentage is of `full`.
    pub fn resolve(self, full: i32) -> i32 {
        match self {
            RuleLength::Px(px) => px,
            RuleLength::Percent(p) => (f64::from(full) * p / 100.0).round() as i32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleWorkspace {
    Index(u32),
    Special(String),
}

#[derive(Debug, Clone)]
pub struct WindowRule {
    pub app_id: Option<Regex>,
    pub title: Option<Regex>,
    pub workspace: Option<RuleWorkspace>,
    pub silent: bool,
    pub floating: Option<bool>,
    pub size: Option<[RuleLength; 2]>,
    pub fullscreen: Option<bool>,
    pub new_set: bool,
    pub pin: Option<bool>,
    pub opacity: Option<f64>,
}

impl WindowRule {
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        self.app_id.as_ref().is_none_or(|re| re.is_match(app_id))
            && self.title.as_ref().is_none_or(|re| re.is_match(title))
    }
}

impl Config {
    /// Parses and validates a config. `mod_override` replaces `general.mod` (the nested backend
    /// uses Alt so the host compositor doesn't swallow the binds).
    pub fn parse(text: &str, mod_override: Option<ModKey>) -> anyhow::Result<Config> {
        let mut config: Config = toml::from_str(text)?;
        config.compile(mod_override)?;
        Ok(config)
    }

    pub fn load(path: &Path, mod_override: Option<ModKey>) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Config::parse(&text, mod_override).with_context(|| format!("in {}", path.display()))
    }

    fn compile(&mut self, mod_override: Option<ModKey>) -> anyhow::Result<()> {
        let mod_key = match mod_override {
            Some(key) => key,
            None => ModKey::parse(&self.general.mod_key).context("general.mod")?,
        };

        // Built-in plugins' tables must fit their types. Others run their own `exec`, or the
        // installed plugin of that name; one that's neither shows as not installed in Settings
        // (a plugin folder going away doesn't break the config).
        for (id, table) in &self.plugins {
            if id == "weather" {
                toml::Value::Table(table.clone()).try_into::<WeatherConfig>().map(drop).with_context(|| format!("plugins.{id}"))?;
            }
        }

        for (key, value) in [("start", &self.night.start), ("end", &self.night.end)] {
            if parse_clock(value).is_none() {
                bail!("night.{key}: `{value}` is not a time of day (HH:MM)");
            }
        }

        let menu = &self.menu;
        for id in menu.top.iter().chain(&menu.bottom).chain(&menu.temporary) {
            // `plugin:widget` ids belong to external plugins, checked once they announce themselves.
            if !id.contains(':') && !crate::rinimenu::plugins::BUILTIN_WIDGETS.contains(&id.as_str()) {
                bail!(
                    "menu: unknown widget `{id}` (built in: {})",
                    crate::rinimenu::plugins::BUILTIN_WIDGETS.join(", ")
                );
            }
        }
        for id in &menu.toolbar {
            if !id.contains(':') && !crate::rinimenu::plugins::BUILTIN_TOOLS.contains(&id.as_str()) {
                bail!("menu: unknown toolbar button `{id}` (built in: {})", crate::rinimenu::plugins::BUILTIN_TOOLS.join(", "));
            }
        }

        let mut problems = Vec::new();
        let mut binds = Vec::new();
        // Binds naming Alt go last, so the plain ones win where a forced Mod=Alt makes them clash.
        let mut entries: Vec<_> = self.binds.iter().collect();
        entries.sort_by_key(|(combo, _)| combo.to_ascii_lowercase().split('+').any(|m| m == "alt"));
        for (combo, value) in entries {
            let (action, repeat, locked, desc) = match value {
                BindValue::Action(action) => (action.as_str(), false, false, None),
                BindValue::Table { action, repeat, locked, desc } => (action.as_str(), *repeat, *locked, desc.clone()),
            };
            let text = combo;
            let (combo, action) = match (parse_key_combo(text, mod_key), Action::parse(action)) {
                (Ok(combo), Ok(action)) => (combo, action),
                (Err(err), _) | (_, Err(err)) => {
                    problems.push(format!("bind `{text}`: {err:#}"));
                    continue;
                }
            };
            if let Some(dup) = binds.iter().find(|b: &&KeyBind| b.combo == combo) {
                // With Mod forced to Alt (nested sessions), `Mod+Alt+x` lands on `Mod+x`: keep
                // the first rather than refusing the whole file.
                if mod_override.is_some_and(|key| key != ModKey::parse(&self.general.mod_key).unwrap_or(key)) {
                    tracing::debug!("bind {combo:?} for {action:?} is shadowed by {:?} with Mod overridden", dup.action);
                    continue;
                }
                bail!("two binds for the same keys: {:?} and {:?}", dup.action, action);
            }
            binds.push(KeyBind { combo, action, repeat, locked, desc });
        }

        let mut mouse_binds = Vec::new();
        for (combo, action) in &self.mouse_binds {
            match (parse_button_combo(combo, mod_key), Action::parse(action)) {
                (Ok(combo), Ok(action)) => mouse_binds.push(MouseBind { combo, action }),
                (Err(err), _) | (_, Err(err)) => problems.push(format!("mouse bind `{combo}`: {err:#}")),
            }
        }

        let mut rules = Vec::new();
        for rule in &self.window_rule {
            let regex = |re: &Option<String>| -> anyhow::Result<Option<Regex>> {
                re.as_deref()
                    .map(|re| Regex::new(re).with_context(|| format!("window rule regex `{re}`")))
                    .transpose()
            };
            let workspace = match rule.workspace.as_deref() {
                None => None,
                Some("special") => Some(RuleWorkspace::Special(action::DEFAULT_SPECIAL.into())),
                Some(ws) => match ws.strip_prefix("special:") {
                    Some(name) => Some(RuleWorkspace::Special(name.into())),
                    None => Some(RuleWorkspace::Index(
                        ws.parse().with_context(|| format!("window rule workspace `{ws}`"))?,
                    )),
                },
            };
            rules.push(WindowRule {
                app_id: regex(&rule.app_id)?,
                title: regex(&rule.title)?,
                workspace,
                silent: rule.silent,
                floating: rule.floating,
                size: rule.size,
                fullscreen: rule.fullscreen,
                new_set: rule.new_set,
                pin: rule.pin,
                opacity: match rule.opacity {
                    Some(o) if !(0.0..=1.0).contains(&o) => anyhow::bail!("window rule opacity {o}: from 0.2 to 1.0"),
                    o => o.map(|o| o.clamp(MIN_OPACITY, 1.0)),
                },
            });
        }

        let mut gestures = Vec::new();
        for g in &self.gesture {
            use action::Direction as D;
            // Leaves swipes with this many fingers to the apps (and without the built-in ones).
            if g.action == "none" {
                continue;
            }
            let mut push = |direction, action: &str| -> anyhow::Result<()> {
                match Action::parse(action) {
                    Ok(action) => gestures.push(Gesture { fingers: g.fingers, direction, action }),
                    Err(err) => problems.push(format!("gesture `{}`: {err:#}", g.action)),
                }
                Ok(())
            };
            match g.direction {
                GestureDirection::Left => push(D::Left, &g.action)?,
                GestureDirection::Right => push(D::Right, &g.action)?,
                GestureDirection::Up => push(D::Up, &g.action)?,
                GestureDirection::Down => push(D::Down, &g.action)?,
                GestureDirection::Horizontal => {
                    push(D::Left, &format!("{} next", g.action))?;
                    push(D::Right, &format!("{} prev", g.action))?;
                }
                GestureDirection::Vertical => {
                    push(D::Up, &format!("{} next", g.action))?;
                    push(D::Down, &format!("{} prev", g.action))?;
                }
            }
        }

        // Three-finger swipes, unless the config says what they do: up and down walk the boards,
        // left and right the workspaces, the content following the fingers.
        if !self.gesture.iter().any(|g| g.fingers == 3) {
            use action::Direction as D;
            for (direction, action) in
                [(D::Up, "board next"), (D::Down, "board prev"), (D::Left, "workspace next"), (D::Right, "workspace prev")]
            {
                gestures.push(Gesture { fingers: 3, direction, action: Action::parse(action).expect("built-in gesture") });
            }
        }

        for special in &self.special {
            if !(0.05..=1.0).contains(&special.height) {
                bail!("special `{}`: height must be within 0.05..=1.0", special.name);
            }
        }
        // Before sets, "stage" named the strip layout; the strip is always there now.
        if self.layout.default == "stage" {
            self.layout.default = "dwindle".into();
        }
        if !crate::layout::tiling::known_tiling(&self.layout.default) {
            bail!("layout.default: unknown tiling `{}` (known: dwindle)", self.layout.default);
        }
        if !(-20..=19).contains(&self.general.nice) {
            bail!("general.nice must be within -20..=19");
        }
        let stage = &self.layout.stage;
        if !(0.05..=0.5).contains(&stage.strip_width) {
            bail!("layout.rail.width must be within 0.05..=0.5");
        }
        if !(0.0..89.0).contains(&stage.max_tilt) {
            bail!("layout.rail.max_tilt must be within 0..89 degrees");
        }
        if stage.perspective <= 0.5 {
            bail!("layout.rail.perspective must be greater than 0.5");
        }
        for name in [
            &self.animations.windows.curve,
            &self.animations.workspaces.curve,
            &self.animations.special.curve,
            &self.animations.stage.curve,
        ] {
            if !self.animations.curves.contains_key(name) {
                bail!("animations: unknown curve `{name}`");
            }
        }

        let place_mods = binds
            .iter()
            .find(|b| matches!(b.action, Action::Place(action::PlaceCmd::Side(_))))
            .map(|b| b.combo.mods);
        let expand_mods = binds.iter().find(|b| matches!(b.action, Action::Expand(action::ExpandCmd::Dir(_)))).map(|b| b.combo.mods);
        for problem in &problems {
            tracing::warn!("left out: {problem}");
        }
        let notify_rules = notify::compile_rules(&self.notifications.rule)?;
        self.compiled = Compiled { binds, mouse_binds, rules, notify_rules, gestures, mod_key: Some(mod_key), place_mods, expand_mods, problems };
        Ok(())
    }

    /// What the workspace indicator shows for the special workspace `name`.
    pub fn special_label(&self, name: &str) -> String {
        self.special.iter().find(|s| s.name == name).and_then(|s| s.label.clone()).filter(|l| !l.trim().is_empty()).unwrap_or_else(|| "S".into())
    }

    pub fn special(&self, name: &str) -> SpecialConfig {
        self.special
            .iter()
            .find(|s| s.name == name)
            .cloned()
            .unwrap_or_else(|| SpecialConfig { name: name.to_string(), ..SpecialConfig::default() })
    }

    pub fn output_config(&self, connector: &str, description: &str) -> Option<&OutputConfig> {
        self.output.iter().find(|o| o.matches(connector, description))
    }

    /// Whether night light may change this output's colours (`[[output]] night`).
    pub fn output_night(&self, connector: &str, description: &str) -> bool {
        self.output_config(connector, description).and_then(|o| o.night).unwrap_or(true)
    }

    /// Whether touch on this output is used (`[[output]] touch`).
    pub fn output_touch(&self, connector: &str, description: &str) -> bool {
        self.output_config(connector, description).and_then(|o| o.touch).unwrap_or(true)
    }

    /// The `[[input.device]]` entry for a device, by name.
    pub fn device_config(&self, device_name: &str) -> Option<&DeviceConfig> {
        self.input.device.iter().find(|d| d.matches(device_name))
    }
}

/// `$XDG_CONFIG_HOME/rini/config.toml`.
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".config")
        });
    base.join("rini").join("config.toml")
}

/// Writes the default config if none exists yet.
pub fn ensure_exists(path: &Path) {
    if path.exists() {
        return;
    }
    if let Some(dir) = path.parent()
        && let Err(err) = std::fs::create_dir_all(dir)
    {
        tracing::warn!("couldn't create {}: {err}", dir.display());
        return;
    }
    match std::fs::write(path, DEFAULT_CONFIG) {
        Ok(()) => tracing::info!("wrote default config to {}", path.display()),
        Err(err) => tracing::warn!("couldn't write default config to {}: {err}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_workspaces_have_labels() {
        let c = Config::parse("[[special]]\nname = \"qconsole\"\nlabel = \"~\"\n[[special]]\nname = \"special\"\n[[special]]\nname = \"blank\"\nlabel = \" \"\n", None).unwrap();
        assert_eq!(c.special_label("qconsole"), "~");
        assert_eq!(c.special_label("special"), "S", "without a label");
        assert_eq!(c.special_label("blank"), "S", "a blank one doesn't count");
        assert_eq!(c.special_label("unknown"), "S");
    }

    #[test]
    fn a_bind_that_does_not_parse_is_left_out_alone() {
        let config = Config::parse(
            "[binds]\n\"Mod+Q\" = \"close\"\n\"Mod+X\" = \"no-such-action\"\n\"Hyper+Nope+Z\" = \"close\"\n",
            None,
        )
        .unwrap();
        assert_eq!(config.compiled.binds.len(), 1);
        assert_eq!(config.compiled.problems.len(), 2);
        assert!(config.compiled.problems.iter().any(|p| p.contains("no-such-action")));
    }

    #[test]
    fn board_names_and_the_old_ones_both_parse() {
        let new = "[layout.rail]\nwidth = 0.2\nmargin = 10\n[hub]\nwidth = 500\n[animations.rail]\nms = 200\ncurve = \"easy\"\n\
                   [[special]]\nname = \"x\"\nrail = false\n[[window_rule]]\napp_id = \"a\"\nnew_board = true\n";
        let old = "[layout.stage]\nstrip_width = 0.2\nstrip_margin = 10\n[panel]\nwidth = 500\n[animations.stage]\nms = 200\ncurve = \"easy\"\n\
                   [[special]]\nname = \"x\"\nstrip = false\n[[window_rule]]\napp_id = \"a\"\nnew_set = true\n";
        for text in [new, old] {
            let config = Config::parse(text, None).unwrap();
            assert_eq!(config.layout.stage.strip_width, 0.2);
            assert_eq!(config.layout.stage.strip_margin, 10.0);
            assert_eq!(config.panel.width, 500.0);
            assert!(!config.special("x").strip);
            assert!(config.window_rule[0].new_set);
        }
    }

    #[test]
    fn default_config_parses() {
        let config = Config::parse(DEFAULT_CONFIG, None).unwrap();
        assert!(!config.compiled.binds.is_empty());
        assert!(config.compiled.binds.iter().any(|b| b.action == Action::Spawn("alacritty".into())));
        assert_eq!(config.compiled.mod_key, Some(ModKey::Super));
    }

    #[test]
    fn mod_override_applies() {
        let config = Config::parse(DEFAULT_CONFIG, Some(ModKey::Alt)).unwrap();
        let close = config.compiled.binds.iter().find(|b| b.action == Action::Close(None)).unwrap();
        assert!(close.combo.mods.alt && !close.combo.mods.logo);
        // `Mod+Right` and `Mod+Alt+Right` both become Alt+Right: the plain bind wins.
        let right = config
            .compiled
            .binds
            .iter()
            .filter(|b| b.combo.key == smithay::input::keyboard::Keysym::Right && b.combo.mods == close.combo.mods);
        assert_eq!(right.map(|b| &b.action).collect::<Vec<_>>(), [&Action::Focus(action::Direction::Right)]);
        // Without the override the same file still rejects real duplicates.
        assert!(Config::parse("[binds]\n\"Mod+Q\" = \"close\"\n\"Super+Q\" = \"quit\"\n", None).is_err());
    }

    #[test]
    fn empty_config_is_valid() {
        let config = Config::parse("", None).unwrap();
        assert!(config.compiled.binds.is_empty());
        assert_eq!(config.layout.stage, StageConfig::default());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(Config::parse("[general]\nfocus_follows_mice = true\n", None).is_err());
    }

    #[test]
    fn the_rail_goes_on_either_side() {
        assert_eq!(Config::parse("", None).unwrap().layout.stage.side, RailSide::Left, "on the left by default");
        let config = Config::parse(
            "[layout.rail]\nside = \"right\"\n\n[[output]]\nmatch = \"HDMI-A-1\"\nrail_side = \"left\"\n",
            None,
        )
        .unwrap();
        assert_eq!(config.layout.stage.side, RailSide::Right);
        assert_eq!(config.output_config("HDMI-A-1", "").and_then(|o| o.rail_side), Some(RailSide::Left), "one monitor's own side");
        assert!(Config::parse("[layout.rail]\nside = \"top\"\n", None).is_err());
    }

    #[test]
    fn the_hidden_rail_keeps_its_strip_unless_told() {
        assert!(Config::parse("", None).unwrap().layout.stage.hidden_strip, "on by default");
        assert!(Config::parse(DEFAULT_CONFIG, None).unwrap().layout.stage.hidden_strip, "and in the default config");
        assert!(!Config::parse("[layout.rail]\nhidden_strip = false\n", None).unwrap().layout.stage.hidden_strip);
        assert_eq!(Config::parse("", None).unwrap().layout.stage.hidden_strip_top, 100.0);
        assert_eq!(Config::parse("[layout.rail]\nhidden_strip_top = 60\n", None).unwrap().layout.stage.hidden_strip_top, 60.0);
    }

    #[test]
    fn bind_tables_and_rules() {
        let config = Config::parse(
            r##"
            [binds]
            "XF86AudioRaiseVolume" = { action = "spawn noctalia msg volume-up", repeat = true, locked = true }
            [[window_rule]]
            app_id = "^([Ss]lack)$"
            workspace = "special"
            silent = true
            [[window_rule]]
            title = "^Picture in picture$"
            pin = false
            [[window_rule]]
            app_id = "^tui\\."
            floating = true
            size = ["65%", 700]
            "##,
            None,
        )
        .unwrap();
        let bind = &config.compiled.binds[0];
        assert!(bind.repeat && bind.locked);
        let rule = &config.compiled.rules[0];
        assert!(rule.matches("Slack", "anything"));
        assert!(!rule.matches("slacker", ""));
        assert_eq!(rule.workspace, Some(RuleWorkspace::Special("special".into())));
        assert_eq!((rule.pin, config.compiled.rules[1].pin), (None, Some(false)));
        let [w, h] = config.compiled.rules[2].size.unwrap();
        assert_eq!((w, h), (RuleLength::Percent(65.0), RuleLength::Px(700)));
        assert_eq!((w.resolve(1728), h.resolve(1080)), (1123, 700));
        assert!(Config::parse("[[window_rule]]\nsize = [\"wide\", 700]\n", None).is_err());
        assert!(Config::parse("[[window_rule]]\nsize = [\"150%\", 700]\n", None).is_err());
    }

    #[test]
    fn colors_parse() {
        assert_eq!(Color::try_from("#ff0000".to_string()).unwrap().0, [1.0, 0.0, 0.0, 1.0]);
        assert!(Color::try_from("#ff00".to_string()).is_err());
        // Six bytes, but not six hex digits: an error, not a panic on a char boundary.
        assert!(Color::try_from("#aébcd".to_string()).is_err());
        assert!(Color::try_from("#gg0000".to_string()).is_err());
    }

    #[test]
    fn output_matching() {
        let out = OutputConfig { match_: "desc:Microstep MAG342CQRV".into(), ..Default::default() };
        assert!(out.matches("DP-3", "Microstep MAG342CQRV DB6H070B00564"));
        assert!(!out.matches("DP-3", "BOE 0x0BCA"));
        let out = OutputConfig { match_: "eDP-1".into(), mode: Some("2880x1800@120".into()), ..Default::default() };
        assert!(out.matches("eDP-1", ""));
        assert_eq!(out.parsed_mode(), Some((2880, 1800, Some(120.0))));
    }

    #[test]
    fn gestures_expand_shorthands() {
        let config = Config::parse(
            "[[gesture]]\nfingers = 4\ndirection = \"horizontal\"\naction = \"workspace\"\n",
            None,
        )
        .unwrap();
        // With the built-in three-finger ones.
        assert_eq!(config.compiled.gestures.len(), 6);
        assert_eq!(
            config.compiled.gestures[0].action,
            Action::Workspace(action::WorkspaceTarget::Next)
        );
    }

    #[test]
    fn three_finger_swipes_are_built_in() {
        use action::{Direction, StageCmd, WorkspaceTarget};
        let find = |config: &Config, direction| {
            config.compiled.gestures.iter().find(|g| g.fingers == 3 && g.direction == direction).map(|g| g.action.clone())
        };
        let config = Config::parse("", None).unwrap();
        assert_eq!(find(&config, Direction::Up), Some(Action::Stage(StageCmd::CycleNext)));
        assert_eq!(find(&config, Direction::Down), Some(Action::Stage(StageCmd::CyclePrev)));
        assert_eq!(find(&config, Direction::Left), Some(Action::Workspace(WorkspaceTarget::Next)));
        assert_eq!(find(&config, Direction::Right), Some(Action::Workspace(WorkspaceTarget::Prev)));
        // Any of the config's own replaces them all; `none` leaves them to the apps.
        let own = Config::parse("[[gesture]]\nfingers = 3\ndirection = \"left\"\naction = \"board next\"\n", None).unwrap();
        assert_eq!(find(&own, Direction::Left), Some(Action::Stage(StageCmd::CycleNext)));
        assert_eq!(find(&own, Direction::Up), None);
        let none = Config::parse("[[gesture]]\nfingers = 3\ndirection = \"horizontal\"\naction = \"none\"\n", None).unwrap();
        assert!(none.compiled.gestures.iter().all(|g| g.fingers != 3));
    }
}
