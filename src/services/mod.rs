//! System services over D-Bus: battery (UPower) and power profiles for now.
//!
//! They run on one `oppas-dbus` thread as async tasks, each supervised: when one fails it
//! reports itself down and is restarted with a growing delay, without touching the others or
//! the compositor. Services send whole snapshots of their state to the event loop; commands
//! go the other way through a channel that never blocks the sender.
//!
//! `OPPAS_SERVICES` picks the mode: `dbus`, `off`, or `fixture:<file.json>` (canned state,
//! for screenshots). Headless runs default to `off`, so a test can't change the real machine.

pub mod art;
mod bluez;
mod fprint;
mod kbdlight;
pub mod inhibit;
mod logind;
mod mpris;
mod nm;
mod notify;
mod profiles;
pub mod state;
pub mod tray;
mod upower;
pub mod weather;

pub use bluez::{AgentAnswer, BluetoothCmd};
pub use fprint::{FingerprintCmd, FingerprintEvent};
pub use logind::LogindCmd;
pub use mpris::{MediaCmd, PlayerCmd};
pub use nm::{WifiCmd, signal_bars, ssid_from_key};
pub use notify::{CloseReason, NotifyCmd};

use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_lite::FutureExt;
use smithay::reexports::calloop::{LoopHandle, channel};

use self::state::{BatteryState, BluetoothState, LogindState, Notification, NotifyOwner, PlayerState, ProfilesState, ServicesState, WifiState};
use crate::state::{Oppas, State};

#[derive(Debug, Clone, PartialEq)]
pub enum ServicesMode {
    Off,
    Fixture(PathBuf),
    Dbus,
}

impl ServicesMode {
    /// `OPPAS_SERVICES`, else `off` for headless runs and D-Bus otherwise.
    pub fn from_env(headless: bool) -> ServicesMode {
        match std::env::var("OPPAS_SERVICES").ok().as_deref() {
            Some("off") => ServicesMode::Off,
            Some("dbus") => ServicesMode::Dbus,
            Some(other) if other.starts_with("fixture:") => ServicesMode::Fixture(PathBuf::from(&other["fixture:".len()..])),
            Some(other) => {
                tracing::warn!("OPPAS_SERVICES={other} is not off, dbus or fixture:<file>; using the default");
                ServicesMode::from_env_default(headless)
            }
            None => ServicesMode::from_env_default(headless),
        }
    }

    fn from_env_default(headless: bool) -> ServicesMode {
        if headless { ServicesMode::Off } else { ServicesMode::Dbus }
    }
}

/// Requests for the services.
#[derive(Debug, Clone, PartialEq)]
pub enum ServiceCmd {
    SetProfile(String),
    Logind(LogindCmd),
    Wifi(WifiCmd),
    Bluetooth(BluetoothCmd),
    Media(MediaCmd),
    Notify(NotifyCmd),
    Fingerprint(FingerprintCmd),
    Tray(tray::TrayCmd),
    /// The keyboard backlight to this level.
    KbdBacklight(i32),
}

/// What services report.
#[derive(Debug, Clone)]
pub enum ServiceEvent {
    Battery(BatteryState),
    Profiles(ProfilesState),
    Logind(LogindState),
    Wifi(WifiState),
    Bluetooth(BluetoothState),
    Players(Vec<PlayerState>),
    /// Only from fixtures (the real forecast comes from the weather worker).
    Weather(weather::WeatherState),
    /// The machine is about to sleep (`true`) or just woke up.
    PrepareForSleep(bool),
    /// `loginctl lock-session`.
    SessionLock,
    /// A service stopped (it's being restarted); its state is unknown meanwhile.
    Down { service: &'static str, reason: String },
    /// A request failed (shown in the panel).
    Failed { what: String, error: String },
    /// A notification came (or replaced the one with its id).
    Notified(Box<Notification>),
    /// The app took its notification back.
    NotificationGone(u32),
    /// Who shows notifications now.
    NotifyOwner(NotifyOwner),
    /// The fingerprint reader, for the lock screen.
    Fingerprint(FingerprintEvent),
    /// The tray icons now.
    Tray(Vec<state::TrayItem>),
    /// A tray icon's menu, as asked for.
    TrayMenu(state::TrayMenu),
    /// An app asked to keep the screen on or the machine up (`org.freedesktop.ScreenSaver`,
    /// `PowerManagement`).
    Inhibited(inhibit::Inhibition),
    /// It let go (or went away).
    Uninhibited(u32),
    /// An app says the user is there.
    UserActivity,
    /// The keyboard backlight's level (changed here, by a key, or by the firmware).
    KbdBacklight(state::KbdBacklightState),
}

pub struct Services {
    commands: Option<async_channel::Sender<ServiceCmd>>,
    /// The notification server's, which may run without the rest (`OPPAS_NOTIFICATIONS=dbus`).
    notify: Option<async_channel::Sender<NotifyCmd>>,
    pub mode: ServicesMode,
}

impl Services {
    /// `real`: oppas runs as a session of its own (on a TTY), so it may act on the machine.
    /// `notifications`: run the notification server (`Some((take_over, first_id))`).
    pub fn start(loop_handle: &LoopHandle<'static, State>, mode: ServicesMode, real: bool, notifications: Option<(bool, u32)>) -> Services {
        let (events, receiver) = channel::channel::<ServiceEvent>();
        if let Err(err) = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(event) = event {
                state.oppas.service_event(event);
            }
        }) {
            tracing::warn!("no services: {err}");
            return Services { commands: None, notify: None, mode: ServicesMode::Off };
        }
        let (notify_tx, notify_rx) = async_channel::unbounded::<NotifyCmd>();
        // The notification server comes with D-Bus services, or alone for tests in a private
        // session bus (`dbus-run-session`, `OPPAS_NOTIFICATIONS=dbus`).
        let alone = std::env::var("OPPAS_NOTIFICATIONS").is_ok_and(|v| v == "dbus");
        // One book of ids for every run of the server (a restart goes on where it left off).
        let ids = notifications.map(|(_, first_id)| std::sync::Arc::new(std::sync::Mutex::new(notify::Ids::starting_at(first_id))));
        let notify = match (notifications, ids) {
            (Some((take_over, _)), Some(ids)) if mode == ServicesMode::Dbus => Some((notify_rx, take_over, ids)),
            (Some((take_over, _)), Some(ids)) if alone => {
                let events = events.clone();
                let spawned = std::thread::Builder::new().name("oppas-notify".into()).spawn(move || {
                    crate::priority::background();
                    async_io::block_on(async move {
                        match zbus::Connection::session().await {
                            Ok(session) => supervise("notifications", events.clone(), move || {
                                notify::run(session.clone(), events.clone(), notify_rx.clone(), take_over, ids.clone())
                            })
                            .await,
                            Err(err) => {
                                let _ = events.send(ServiceEvent::Down { service: "notifications", reason: format!("no session bus: {err}") });
                            }
                        }
                    })
                });
                if let Err(err) = spawned {
                    tracing::warn!("no notification server: {err}");
                }
                None
            }
            _ => None,
        };
        let notify_sender = (notifications.is_some() && (mode == ServicesMode::Dbus || alone)).then_some(notify_tx);
        let (commands, inbox) = async_channel::unbounded::<ServiceCmd>();
        let spawned = match &mode {
            ServicesMode::Off => return Services { commands: None, notify: notify_sender, mode },
            ServicesMode::Fixture(path) => {
                let path = path.clone();
                std::thread::Builder::new().name("oppas-fixture".into()).spawn(move || {
                    crate::priority::background();
                    run_fixture(&path, events, inbox)
                })
            }
            ServicesMode::Dbus => std::thread::Builder::new()
                .name("oppas-dbus".into())
                .spawn(move || {
                    crate::priority::background();
                    async_io::block_on(run_dbus(events, inbox, real, notify))
                }),
        };
        match spawned {
            Ok(_) => {
                tracing::info!("services: {mode:?}");
                Services { commands: Some(commands), notify: notify_sender, mode }
            }
            Err(err) => {
                tracing::warn!("no services thread: {err}");
                Services { commands: None, notify: notify_sender, mode: ServicesMode::Off }
            }
        }
    }

    pub fn send(&self, cmd: ServiceCmd) {
        match cmd {
            ServiceCmd::Notify(cmd) => {
                if let Some(notify) = &self.notify {
                    let _ = notify.try_send(cmd);
                }
            }
            cmd => {
                if let Some(commands) = &self.commands {
                    let _ = commands.try_send(cmd);
                }
            }
        }
    }
}

async fn run_dbus(
    events: channel::Sender<ServiceEvent>,
    inbox: async_channel::Receiver<ServiceCmd>,
    real: bool,
    notify: Option<(async_channel::Receiver<NotifyCmd>, bool, notify::SharedIds)>,
) {
    let ex = Rc::new(async_executor::LocalExecutor::new());
    // Services spawn their slow operations onto it too.
    let spawner = ex.clone();
    ex.run(async move {
        let ex = spawner;
        let system = match zbus::Connection::system().await {
            Ok(connection) => connection,
            Err(err) => {
                let _ = events.send(ServiceEvent::Down { service: "system bus", reason: err.to_string() });
                return;
            }
        };
        let (profiles_tx, profiles_rx) = async_channel::unbounded::<String>();
        let (logind_tx, logind_rx) = async_channel::unbounded::<LogindCmd>();
        let (wifi_tx, wifi_rx) = async_channel::unbounded::<WifiCmd>();
        let (bluetooth_tx, bluetooth_rx) = async_channel::unbounded::<BluetoothCmd>();
        let (media_tx, media_rx) = async_channel::unbounded::<MediaCmd>();
        let (fingerprint_tx, fingerprint_rx) = async_channel::unbounded::<FingerprintCmd>();
        let (tray_tx, tray_rx) = async_channel::unbounded::<tray::TrayCmd>();
        let (kbdlight_tx, kbdlight_rx) = async_channel::unbounded::<i32>();
        match zbus::Connection::session().await {
            Ok(session) => {
                {
                    let (session, events, spawner) = (session.clone(), events.clone(), ex.clone());
                    ex.spawn(supervise("tray", events.clone(), move || {
                        tray::run(session.clone(), events.clone(), tray_rx.clone(), spawner.clone())
                    }))
                    .detach();
                }
                {
                    let (session, events) = (session.clone(), events.clone());
                    ex.spawn(supervise("inhibit", events.clone(), move || inhibit::run(session.clone(), events.clone()))).detach();
                }
                if let Some((notify_rx, take_over, ids)) = notify {
                    let (session, events) = (session.clone(), events.clone());
                    ex.spawn(supervise("notifications", events.clone(), move || {
                        notify::run(session.clone(), events.clone(), notify_rx.clone(), take_over, ids.clone())
                    }))
                    .detach();
                }
                let (events, spawner) = (events.clone(), ex.clone());
                ex.spawn(supervise("mpris", events.clone(), move || {
                    mpris::run(session.clone(), events.clone(), media_rx.clone(), spawner.clone())
                }))
                .detach();
            }
            Err(err) => {
                let _ = events.send(ServiceEvent::Down { service: "mpris", reason: format!("no session bus: {err}") });
            }
        }
        // Our session is in front at the start; VT switches say otherwise later.
        let foreground = Rc::new(Cell::new(real));
        {
            let (system, events, spawner, foreground) = (system.clone(), events.clone(), ex.clone(), foreground.clone());
            ex.spawn(supervise("bluez", events.clone(), move || {
                bluez::run(system.clone(), events.clone(), bluetooth_rx.clone(), spawner.clone(), foreground.clone())
            }))
            .detach();
        }
        {
            let (system, events, spawner) = (system.clone(), events.clone(), ex.clone());
            ex.spawn(supervise("networkmanager", events.clone(), move || {
                nm::run(system.clone(), events.clone(), wifi_rx.clone(), spawner.clone())
            }))
            .detach();
        }
        {
            let (system, events) = (system.clone(), events.clone());
            ex.spawn(supervise("logind", events.clone(), move || {
                logind::run(system.clone(), events.clone(), logind_rx.clone(), real)
            }))
            .detach();
        }
        {
            let (system, events) = (system.clone(), events.clone());
            ex.spawn(supervise("upower", events.clone(), move || upower::run(system.clone(), events.clone()))).detach();
        }
        {
            let (system, events) = (system.clone(), events.clone());
            ex.spawn(supervise("keyboard-backlight", events.clone(), move || {
                kbdlight::run(system.clone(), events.clone(), kbdlight_rx.clone())
            }))
            .detach();
        }
        {
            let (system, events) = (system.clone(), events.clone());
            ex.spawn(supervise("fingerprint", events.clone(), move || fprint::run(system.clone(), events.clone(), fingerprint_rx.clone())))
                .detach();
        }
        {
            let (system, events) = (system.clone(), events.clone());
            ex.spawn(supervise("power-profiles", events.clone(), move || {
                profiles::run(system.clone(), events.clone(), profiles_rx.clone())
            }))
            .detach();
        }
        // Route requests to the service that handles them.
        while let Ok(cmd) = inbox.recv().await {
            match cmd {
                ServiceCmd::SetProfile(profile) => {
                    let _ = profiles_tx.send(profile).await;
                }
                ServiceCmd::Logind(cmd) => {
                    let _ = logind_tx.send(cmd).await;
                }
                ServiceCmd::Wifi(cmd) => {
                    let _ = wifi_tx.send(cmd).await;
                }
                ServiceCmd::Bluetooth(cmd) => {
                    if let BluetoothCmd::Foreground(front) = cmd {
                        // Only a session of its own takes the default agent.
                        if !real {
                            continue;
                        }
                        foreground.set(front);
                    }
                    let _ = bluetooth_tx.send(cmd).await;
                }
                ServiceCmd::Media(cmd) => {
                    let _ = media_tx.send(cmd).await;
                }
                ServiceCmd::Fingerprint(cmd) => {
                    let _ = fingerprint_tx.send(cmd).await;
                }
                ServiceCmd::Tray(cmd) => {
                    let _ = tray_tx.send(cmd).await;
                }
                ServiceCmd::KbdBacklight(level) => {
                    let _ = kbdlight_tx.send(level).await;
                }
                // Sent to the notification server directly.
                ServiceCmd::Notify(_) => {}
            }
        }
    })
    .await;
}

/// Runs a service over and over: after a failure (or panic) it reports itself down and comes
/// back after 1 s, 2 s, 4 s… up to a minute (reset once it has run for a minute).
async fn supervise<F, Fut>(name: &'static str, events: channel::Sender<ServiceEvent>, mut start: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let mut delay = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        let reason = match AssertUnwindSafe(start()).catch_unwind().await {
            Ok(Ok(())) => "stopped".to_string(),
            Ok(Err(err)) => format!("{err:#}"),
            Err(_) => "panicked".to_string(),
        };
        tracing::debug!("service {name} down: {reason}");
        if events.send(ServiceEvent::Down { service: name, reason }).is_err() {
            return;
        }
        if started.elapsed() > Duration::from_secs(60) {
            delay = Duration::from_secs(1);
        }
        async_io::Timer::after(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

/// A signal stream read as the signals come, for a service that only needs to know that something
/// changed. zbus stops reading a connection, method replies included, while any of its streams
/// has 64 messages waiting; a service that read its streams only between calls would wait
/// forever on a reply after a burst (NetworkManager's after a resume, BlueZ's while discovering),
/// and every other service on that bus with it. Dropping it stops the reading.
pub(crate) struct Changes {
    flag: async_channel::Receiver<()>,
    _reader: async_executor::Task<()>,
}

impl Changes {
    pub fn new<S>(ex: &async_executor::LocalExecutor<'static>, mut stream: S) -> Changes
    where
        S: futures_lite::Stream + Unpin + 'static,
    {
        let (tx, flag) = async_channel::bounded(1);
        let reader = ex.spawn(async move {
            while futures_lite::StreamExt::next(&mut stream).await.is_some() {
                let _ = tx.try_send(());
            }
        });
        Changes { flag, _reader: reader }
    }

    /// Waits for a change since the last call, and `settle` longer for the rest of its burst.
    /// `false` once the stream has ended.
    pub async fn next(&self, settle: Duration) -> bool {
        if self.flag.recv().await.is_err() {
            return false;
        }
        if !settle.is_zero() {
            async_io::Timer::after(settle).await;
            let _ = self.flag.try_recv();
        }
        true
    }
}

/// Canned state from a JSON file; requests change it as the real services would.
fn run_fixture(path: &std::path::Path, events: channel::Sender<ServiceEvent>, inbox: async_channel::Receiver<ServiceCmd>) {
    let state: ServicesState = match std::fs::read_to_string(path).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str(&t)?)) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!("services fixture {}: {err:#}", path.display());
            return;
        }
    };
    let ServicesState { battery, mut profiles, logind, mut wifi, mut bluetooth, mut players, weather, notifications, mut kbd_backlight, .. } =
        state;
    if let Some(light) = kbd_backlight {
        let _ = events.send(ServiceEvent::KbdBacklight(light));
    }
    for notification in notifications.list.into_iter().rev() {
        let _ = events.send(ServiceEvent::Notified(Box::new(notification)));
    }
    if let Some(weather) = weather {
        let _ = events.send(ServiceEvent::Weather(weather));
    }
    if !players.is_empty() {
        let _ = events.send(ServiceEvent::Players(players.clone()));
    }
    if let Some(bluetooth) = &bluetooth {
        let _ = events.send(ServiceEvent::Bluetooth(bluetooth.clone()));
    }
    if let Some(wifi) = &wifi {
        let _ = events.send(ServiceEvent::Wifi(wifi.clone()));
    }
    if let Some(battery) = battery {
        let _ = events.send(ServiceEvent::Battery(battery));
    }
    // Fixtures never act on the machine.
    if let Some(logind) = logind {
        let _ = events.send(ServiceEvent::Logind(LogindState { allowed: false, ..logind }));
    }
    if let Some(profiles) = &profiles {
        let _ = events.send(ServiceEvent::Profiles(profiles.clone()));
    }
    while let Ok(cmd) = inbox.recv_blocking() {
        match cmd {
            ServiceCmd::Notify(_) | ServiceCmd::Fingerprint(_) | ServiceCmd::Tray(_) => {}
            ServiceCmd::KbdBacklight(level) => {
                if let Some(light) = &mut kbd_backlight {
                    light.level = level.clamp(0, light.max);
                    let _ = events.send(ServiceEvent::KbdBacklight(*light));
                }
            }
            ServiceCmd::SetProfile(profile) => {
                if let Some(profiles) = &mut profiles {
                    profiles.active = profile;
                    let _ = events.send(ServiceEvent::Profiles(profiles.clone()));
                }
            }
            ServiceCmd::Logind(cmd) => tracing::info!("fixture: ignoring {cmd:?}"),
            ServiceCmd::Wifi(cmd) => {
                let Some(wifi) = &mut wifi else { continue };
                match cmd {
                    WifiCmd::Enabled(on) => wifi.enabled = on,
                    WifiCmd::Connect { ssid, .. } => {
                        let name = String::from_utf8_lossy(&ssid).into_owned();
                        for network in &mut wifi.networks {
                            network.active = network.name == name;
                        }
                        wifi.connected = Some(name);
                    }
                    WifiCmd::Disconnect => {
                        wifi.connected = None;
                        wifi.networks.iter_mut().for_each(|n| n.active = false);
                    }
                    WifiCmd::Forget { uuid } => wifi.saved.retain(|s| s.uuid != uuid),
                    WifiCmd::Visible(_) | WifiCmd::Scan => {}
                }
                let _ = events.send(ServiceEvent::Wifi(wifi.clone()));
            }
            ServiceCmd::Bluetooth(cmd) => {
                let Some(bt) = &mut bluetooth else { continue };
                let mut device = |address: &str, f: &dyn Fn(&mut state::BluetoothDevice)| {
                    if let Some(d) = bt.devices.iter_mut().find(|d| d.address == address) {
                        f(d);
                    }
                };
                match cmd {
                    BluetoothCmd::Power(on) => bt.powered = on,
                    BluetoothCmd::Visible(shown) => bt.discovering = shown && bt.powered,
                    BluetoothCmd::Connect(a) => device(&a, &|d| d.connected = true),
                    BluetoothCmd::Disconnect(a) => device(&a, &|d| d.connected = false),
                    BluetoothCmd::Pair(a) => device(&a, &|d| {
                        d.paired = true;
                        d.connected = true;
                    }),
                    BluetoothCmd::Forget(a) => bt.devices.retain(|d| d.address != a),
                    BluetoothCmd::Answer { .. } => bt.request = None,
                    BluetoothCmd::Foreground(_) => {}
                }
                let _ = events.send(ServiceEvent::Bluetooth(bt.clone()));
            }
            ServiceCmd::Media(MediaCmd::Player { bus, cmd }) => {
                use self::state::PlaybackStatus as S;
                if let Some(player) = players.iter_mut().find(|p| p.bus == bus) {
                    player.status = match (cmd, player.status) {
                        (PlayerCmd::PlayPause, S::Playing) | (PlayerCmd::Pause, _) => S::Paused,
                        (PlayerCmd::PlayPause, _) | (PlayerCmd::Play, _) => S::Playing,
                        (PlayerCmd::Stop, _) => S::Stopped,
                        (_, status) => status,
                    };
                }
                let _ = events.send(ServiceEvent::Players(players.clone()));
            }
            ServiceCmd::Media(MediaCmd::Poll(_) | MediaCmd::Choose(_)) => {}
        }
    }
}

impl Oppas {
    /// New player states: a player that starts playing becomes the active one.
    fn players_changed(&mut self, players: Vec<PlayerState>) {
        use self::state::PlaybackStatus;
        let before = self.playing_pids();
        let state = &mut self.services_state;
        let started = players.iter().find(|p| {
            p.status == PlaybackStatus::Playing
                && !state.players.iter().any(|old| old.bus == p.bus && old.status == PlaybackStatus::Playing)
        });
        let active_gone = state.active_player.as_ref().is_none_or(|bus| !players.iter().any(|p| p.bus == *bus));
        if let Some(player) = started {
            state.active_player = Some(player.bus.clone());
        } else if active_gone {
            let playing = players.iter().find(|p| p.status == PlaybackStatus::Playing);
            state.active_player = playing.or(players.first()).map(|p| p.bus.clone());
        }
        state.players = players;
        // A hidden window that just started playing waits for a frame callback: a redraw sends it.
        if self.playing_pids() != before {
            self.queue_redraw_all();
        }
    }

    /// A request from a plugin: most go to the services thread.
    pub fn service_cmd(&mut self, cmd: ServiceCmd) {
        match cmd {
            ServiceCmd::Media(MediaCmd::Choose(bus)) => {
                self.services_state.active_player = Some(bus);
                self.refresh_menu();
                self.refresh_panel();
            }
            other => self.services.send(other),
        }
    }

    /// Sends a player command to the active player.
    pub fn player_cmd(&mut self, cmd: PlayerCmd) {
        if let Some(bus) = self.services_state.active_player.clone() {
            self.services.send(ServiceCmd::Media(MediaCmd::Player { bus, cmd }));
        }
    }

    fn service_event(&mut self, event: ServiceEvent) {
        let state = &mut self.services_state;
        // Pairing asked something new: show the question.
        let mut ask = false;
        // The inhibit service restarted: the requests it had are gone.
        let mut inhibit_down = false;
        match event {
            ServiceEvent::Inhibited(inhibition) => return self.app_inhibited(inhibition),
            ServiceEvent::Uninhibited(cookie) => return self.app_uninhibited(cookie),
            ServiceEvent::UserActivity => {
                self.note_activity();
                return self.rearm_idle_timer();
            }
            ServiceEvent::KbdBacklight(light) => {
                let was_on = state.kbd_backlight.is_some_and(|l| l.level > 0);
                state.kbd_backlight = Some(light);
                // Turned up by hand while off for being idle: that's its level now.
                if light.level > 0 {
                    self.kbd_dimmed = None;
                    self.kbd_last_on = light.level;
                }
                // Turned on: the idle check counts towards turning it off.
                if light.level > 0 && !was_on && self.config.input.keyboard.backlight_off_after > 0 {
                    self.rearm_idle_timer();
                }
                self.refresh_panel();
                return;
            }
            ServiceEvent::Battery(battery) => {
                state.battery = Some(battery);
                self.check_battery_sleep();
            }
            ServiceEvent::Profiles(profiles) => state.profiles = Some(profiles),
            ServiceEvent::Wifi(wifi) => state.wifi = Some(wifi),
            ServiceEvent::Bluetooth(bluetooth) => {
                let id = |bt: Option<&BluetoothState>| bt.and_then(|b| b.request.as_ref()).map(|r| r.id);
                ask = id(Some(&bluetooth)).is_some() && id(Some(&bluetooth)) != id(state.bluetooth.as_ref());
                state.bluetooth = Some(bluetooth);
            }
            ServiceEvent::Players(players) => self.players_changed(players),
            ServiceEvent::Weather(weather) => state.weather = Some(weather),
            ServiceEvent::Logind(logind) => {
                state.logind = Some(logind);
                // A (re)started logind service holds nothing yet.
                self.apply_keep_awake();
                self.locked_hint = None;
                self.rearm_idle_timer();
            }
            ServiceEvent::PrepareForSleep(going) => self.prepare_for_sleep(going),
            ServiceEvent::SessionLock => self.lock_now(),
            ServiceEvent::Down { service, reason } => {
                match service {
                    "upower" => state.battery = None,
                    "power-profiles" => state.profiles = None,
                    "logind" => state.logind = None,
                    "networkmanager" => state.wifi = None,
                    "bluez" => state.bluetooth = None,
                    "mpris" => state.players.clear(),
                    "notifications" => state.notifications.owner = NotifyOwner::default(),
                    "inhibit" => inhibit_down = true,
                    "keyboard-backlight" => state.kbd_backlight = None,
                    _ => {}
                }
                tracing::info!("{service} unavailable: {reason}");
            }
            ServiceEvent::Failed { what, error } => self.panel_error(format!("{what}: {error}")),
            ServiceEvent::Notified(notification) => self.notification_arrived(*notification),
            ServiceEvent::NotificationGone(id) => self.notification_gone(id),
            ServiceEvent::NotifyOwner(owner) => state.notifications.owner = owner,
            ServiceEvent::Fingerprint(event) => self.fingerprint_event(event),
            ServiceEvent::Tray(items) => {
                state.tray = items;
                self.refresh_menu();
            }
            ServiceEvent::TrayMenu(menu) => self.tray_menu_arrived(menu),
        }
        if inhibit_down && !self.awake.requests.is_empty() {
            self.awake.requests.clear();
            self.refresh_awake();
        }
        if ask && self.is_locked() {
            // Nobody can answer behind the lock screen: a device asking now is turned down.
            if let Some(id) = self.services_state.bluetooth.as_ref().and_then(|b| b.request.as_ref()).map(|r| r.id) {
                self.services.send(ServiceCmd::Bluetooth(BluetoothCmd::Answer { id, answer: AgentAnswer::No }));
            }
        } else if ask && !(self.oppmenu.panel.is_open() && self.oppmenu.panel.page == "bluetooth") {
            self.open_panel(None, Some("bluetooth".into()));
        }
        self.refresh_menu();
        self.refresh_panel();
    }
}

/// Helpers for reading `GetAll` results.
pub(crate) mod props {
    use std::collections::HashMap;

    use zbus::zvariant::{OwnedValue, Value};

    pub type Props = HashMap<String, OwnedValue>;

    pub fn f64(props: &Props, name: &str) -> Option<f64> {
        match props.get(name).map(|v| &**v)? {
            Value::F64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn u64(props: &Props, name: &str) -> Option<u64> {
        match props.get(name).map(|v| &**v)? {
            Value::I64(v) => u64::try_from(*v).ok(),
            Value::U64(v) => Some(*v),
            Value::U32(v) => Some(u64::from(*v)),
            Value::I32(v) => u64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn u32(props: &Props, name: &str) -> Option<u32> {
        match props.get(name).map(|v| &**v)? {
            Value::U32(v) => Some(*v),
            Value::U8(v) => Some(u32::from(*v)),
            _ => None,
        }
    }

    pub fn bool(props: &Props, name: &str) -> Option<bool> {
        match props.get(name).map(|v| &**v)? {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn string(props: &Props, name: &str) -> Option<String> {
        match props.get(name).map(|v| &**v)? {
            Value::Str(v) => Some(v.to_string()),
            Value::ObjectPath(v) => Some(v.to_string()),
            _ => None,
        }
    }
}
