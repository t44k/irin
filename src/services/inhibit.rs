//! What apps ask for to stay awake, over the session bus: `org.freedesktop.ScreenSaver` (a
//! video playing: the screen stays on) and `org.freedesktop.PowerManagement.Inhibit` (audio, a
//! call: the machine stays up). Chromium, Electron apps and Firefox ask these; nothing else
//! serves them in an oppas session. An inhibition lasts until `UnInhibit`, or until its app's
//! connection goes away.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use futures_lite::StreamExt;
use smithay::reexports::calloop::channel;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::names::{BusName, WellKnownName};

use super::ServiceEvent;

const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
const POWER: &str = "org.freedesktop.PowerManagement";

/// One app's request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inhibition {
    pub cookie: u32,
    /// The screen (a video) or only the machine.
    pub display: bool,
    pub app: String,
    pub reason: String,
    /// The asking process, to find its windows.
    pub pid: Option<u32>,
}

/// What both interfaces share: the cookies handed out and whose they are.
struct Shared {
    next: AtomicU32,
    /// Cookie → the connection that asked.
    owners: Mutex<HashMap<u32, String>>,
    events: channel::Sender<ServiceEvent>,
}

impl Shared {
    async fn inhibit(&self, connection: &zbus::Connection, sender: Option<String>, display: bool, app: &str, reason: &str) -> u32 {
        let cookie = self.next.fetch_add(1, Ordering::Relaxed);
        let pid = match sender.as_deref().map(BusName::try_from) {
            Some(Ok(name)) => match DBusProxy::new(connection).await {
                Ok(dbus) => dbus.get_connection_unix_process_id(name).await.ok(),
                Err(_) => None,
            },
            _ => None,
        };
        if let Some(sender) = sender {
            self.owners.lock().unwrap_or_else(|e| e.into_inner()).insert(cookie, sender);
        }
        let what = if display { "screen" } else { "machine" };
        tracing::info!("{app} keeps the {what} awake: {reason}");
        let inhibition = Inhibition { cookie, display, app: app.to_string(), reason: reason.to_string(), pid };
        let _ = self.events.send(ServiceEvent::Inhibited(inhibition));
        cookie
    }

    fn uninhibit(&self, cookie: u32) {
        if self.owners.lock().unwrap_or_else(|e| e.into_inner()).remove(&cookie).is_some() {
            let _ = self.events.send(ServiceEvent::Uninhibited(cookie));
        }
    }

    /// A connection went away: its inhibitions with it.
    fn gone(&self, connection: &str) {
        let cookies: Vec<u32> = {
            let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
            let cookies: Vec<u32> = owners.iter().filter(|(_, owner)| *owner == connection).map(|(cookie, _)| *cookie).collect();
            for cookie in &cookies {
                owners.remove(cookie);
            }
            cookies
        };
        for cookie in cookies {
            let _ = self.events.send(ServiceEvent::Uninhibited(cookie));
        }
    }

    fn any(&self) -> bool {
        !self.owners.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
}

struct ScreenSaver(Arc<Shared>);

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    async fn inhibit(
        &self,
        application_name: &str,
        reason_for_inhibit: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> u32 {
        let sender = header.sender().map(|s| s.to_string());
        self.0.inhibit(connection, sender, true, application_name, reason_for_inhibit).await
    }

    fn un_inhibit(&self, cookie: u32) {
        self.0.uninhibit(cookie);
    }

    /// An app saying the user is there (a game on a joystick, say).
    fn simulate_user_activity(&self) {
        let _ = self.0.events.send(ServiceEvent::UserActivity);
    }

    fn lock(&self) {
        let _ = self.0.events.send(ServiceEvent::SessionLock);
    }

    /// Whether the screensaver shows: oppas has none (its lock screen is the session's).
    fn get_active(&self) -> bool {
        false
    }

    fn set_active(&self, _active: bool) -> bool {
        false
    }

    fn get_active_time(&self) -> u32 {
        0
    }
}

struct PowerInhibit(Arc<Shared>);

#[zbus::interface(name = "org.freedesktop.PowerManagement.Inhibit")]
impl PowerInhibit {
    async fn inhibit(
        &self,
        application: &str,
        reason: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> u32 {
        let sender = header.sender().map(|s| s.to_string());
        self.0.inhibit(connection, sender, false, application, reason).await
    }

    fn un_inhibit(&self, cookie: u32) {
        self.0.uninhibit(cookie);
    }

    fn has_inhibit(&self) -> bool {
        self.0.any()
    }
}

pub async fn run(session: zbus::Connection, events: channel::Sender<ServiceEvent>) -> anyhow::Result<()> {
    // Cookies from 1: some apps take 0 for "none".
    let shared = Arc::new(Shared { next: AtomicU32::new(1), owners: Mutex::new(HashMap::new()), events: events.clone() });
    let server = session.object_server();
    // KDE's and Qt apps' path, and the freedesktop one.
    for path in ["/org/freedesktop/ScreenSaver", "/ScreenSaver"] {
        let _ = server.remove::<ScreenSaver, _>(path).await;
        server.at(path, ScreenSaver(shared.clone())).await?;
    }
    let power_path = "/org/freedesktop/PowerManagement/Inhibit";
    let _ = server.remove::<PowerInhibit, _>(power_path).await;
    server.at(power_path, PowerInhibit(shared.clone())).await?;
    let dbus = DBusProxy::new(&session).await?;
    for name in [SCREENSAVER, POWER] {
        match dbus.request_name(WellKnownName::try_from(name)?, RequestNameFlags::DoNotQueue.into()).await? {
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => tracing::info!("serving {name}"),
            _ => tracing::info!("{name} is someone else's; its apps' inhibitions don't reach oppas"),
        }
    }
    // A request goes with the connection that made it.
    let mut owners = dbus.receive_name_owner_changed().await?;
    while let Some(change) = owners.next().await {
        let Ok(args) = change.args() else { continue };
        if args.name().starts_with(':') && args.new_owner().is_none() {
            shared.gone(args.name());
        }
    }
    anyhow::bail!("name changes stopped")
}
