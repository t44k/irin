//! Bluetooth through BlueZ: the adapter's power, discovery while the page is open, and the
//! devices (connect, disconnect, pair, forget, battery levels).
//!
//! Connecting, pairing and forgetting take seconds (pairing waits for a PIN), so each runs as a
//! task of its own and the device shows as busy meanwhile; the service keeps answering. Pairing
//! goes through our own agent (`org.bluez.Agent1`), registered on the connection that calls
//! `Pair`, and the PIN, passkey or confirmation is asked on the Bluetooth page.
//!
//! While lebedia's own session is in front (a TTY session, not a nested one), the agent is
//! BlueZ's default too, so devices that start pairing themselves ask here as well. Switching to
//! another VT hands that back: BlueZ keeps the earlier default agents queued behind ours.

use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::names::OwnedUniqueName;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::props::{self, Props};
use super::state::{AgentRequest, AgentRequestKind, BluetoothDevice, BluetoothState};
use super::ServiceEvent;
use crate::secret::Secret;

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/lebedia/BluetoothAgent";
/// How long the agent waits for an answer (BlueZ gives up after about as long).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq)]
pub enum BluetoothCmd {
    Power(bool),
    /// The page is shown (discover devices around) or hidden.
    Visible(bool),
    Connect(String),
    Disconnect(String),
    /// Pairs, trusts and connects.
    Pair(String),
    Forget(String),
    /// The answer to the agent's question `id`.
    Answer { id: u32, answer: AgentAnswer },
    /// lebedia's session came to the front (`true`) or went behind another VT.
    Foreground(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentAnswer {
    Pin(Secret),
    Passkey(u32),
    Yes,
    /// Declined, or cancelled.
    No,
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// The first adapter and the devices, from BlueZ's object tree.
pub fn parse(objects: &Objects) -> (Option<OwnedObjectPath>, BluetoothState) {
    let mut adapters: Vec<(&OwnedObjectPath, &Props)> =
        objects.iter().filter_map(|(path, ifaces)| ifaces.get(ADAPTER).map(|a| (path, a))).collect();
    adapters.sort_by_key(|(path, _)| path.as_str().to_string());
    let Some((adapter_path, adapter)) = adapters.first().copied() else {
        return (None, BluetoothState::default());
    };
    let mut devices: Vec<BluetoothDevice> = objects
        .iter()
        .filter(|(path, _)| path.as_str().starts_with(adapter_path.as_str()))
        .filter_map(|(_, ifaces)| {
            let device = ifaces.get(DEVICE)?;
            let address = props::string(device, "Address")?;
            let name = props::string(device, "Alias").or_else(|| props::string(device, "Name")).unwrap_or_else(|| address.clone());
            Some(BluetoothDevice {
                address,
                name,
                icon: props::string(device, "Icon").unwrap_or_default(),
                paired: props::bool(device, "Paired").unwrap_or(false),
                trusted: props::bool(device, "Trusted").unwrap_or(false),
                connected: props::bool(device, "Connected").unwrap_or(false),
                battery: ifaces.get(BATTERY).and_then(|b| match b.get("Percentage").map(|v| &**v) {
                    Some(Value::U8(p)) => Some(*p),
                    _ => None,
                }),
                rssi: match device.get("RSSI").map(|v| &**v) {
                    Some(Value::I16(r)) => Some(*r),
                    _ => None,
                },
            })
        })
        .collect();
    // Connected first, then paired, then the rest, each by name: never by signal, which changes
    // every second while discovering and would move rows (and their buttons) under the pointer.
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then(a.address.cmp(&b.address))
    });
    let state = BluetoothState {
        adapter: props::string(adapter, "Alias"),
        powered: props::bool(adapter, "Powered").unwrap_or(false),
        discovering: props::bool(adapter, "Discovering").unwrap_or(false),
        devices,
        ..BluetoothState::default()
    };
    (Some(adapter_path.clone()), state)
}

/// The device at `path` was paired before (its services are let through without asking).
fn paired(objects: &Objects, path: &ObjectPath<'_>) -> bool {
    objects
        .iter()
        .find(|(p, _)| p.as_str() == path.as_str())
        .and_then(|(_, ifaces)| ifaces.get(DEVICE))
        .is_some_and(|d| props::bool(d, "Paired").unwrap_or(false) || props::bool(d, "Bonded").unwrap_or(false))
}

fn device_path(objects: &Objects, address: &str) -> Option<OwnedObjectPath> {
    objects
        .iter()
        .find(|(_, ifaces)| ifaces.get(DEVICE).and_then(|d| props::string(d, "Address")).as_deref() == Some(address))
        .map(|(path, _)| path.clone())
}

/// A device's address and name, for the agent's questions.
fn describe(objects: &Objects, path: &ObjectPath<'_>) -> (String, String) {
    let device = objects.iter().find(|(p, _)| p.as_str() == path.as_str()).and_then(|(_, ifaces)| ifaces.get(DEVICE));
    let address = device.and_then(|d| props::string(d, "Address")).unwrap_or_default();
    let name = device
        .and_then(|d| props::string(d, "Alias").or_else(|| props::string(d, "Name")))
        .unwrap_or_else(|| if address.is_empty() { "A device".into() } else { address.clone() });
    (address, name)
}

/// Unblocks Bluetooth in rfkill (members of the `rfkill` group may).
fn rfkill_unblock() -> std::io::Result<()> {
    // struct rfkill_event { u32 idx; u8 type (2 = bluetooth); u8 op (3 = change all); u8 soft; u8 hard }
    let event: [u8; 8] = [0, 0, 0, 0, 2, 3, 0, 0];
    std::fs::OpenOptions::new().write(true).open("/dev/rfkill")?.write_all(&event)
}

async fn call(connection: &zbus::Connection, path: &str, iface: &str, method: &str) -> zbus::Result<()> {
    connection.call_method(Some(SERVICE), path, Some(iface), method, &()).await.map(|_| ())
}

async fn set(connection: &zbus::Connection, path: &str, iface: &str, name: &str, value: bool) -> zbus::Result<()> {
    connection
        .call_method(
            Some(SERVICE),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(iface, name, Value::from(value)),
        )
        .await
        .map(|_| ())
}

/// BlueZ's own words for a failure ("Authentication Rejected", "Host is down").
fn friendly(err: &anyhow::Error) -> String {
    match err.downcast_ref::<zbus::Error>() {
        Some(zbus::Error::MethodError(name, message, _)) => {
            message.clone().unwrap_or_else(|| name.as_str().rsplit('.').next().unwrap_or(name.as_str()).to_string())
        }
        _ => format!("{err:#}"),
    }
}

fn is_error(err: &zbus::Error, name: &str) -> bool {
    matches!(err, zbus::Error::MethodError(n, _, _) if n.as_str() == name)
}

/// What the agent hands the service loop.
enum AgentEvent {
    /// A question; the answer goes back on `reply` (dropping it declines).
    Ask { device: OwnedObjectPath, kind: AgentRequestKind, reply: async_channel::Sender<AgentAnswer> },
    /// Something to type on the device.
    Show { device: OwnedObjectPath, kind: AgentRequestKind },
    /// BlueZ gave up on the question.
    Cancel,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

/// The pairing agent BlueZ calls while we pair a device.
struct Agent {
    events: async_channel::Sender<AgentEvent>,
    /// BlueZ's unique bus name: nobody else may ask.
    bluez: Arc<Mutex<Option<OwnedUniqueName>>>,
}

impl Agent {
    fn check(&self, header: &zbus::message::Header<'_>) -> Result<(), AgentError> {
        let bluez = self.bluez.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match (header.sender(), bluez) {
            (Some(sender), Some(bluez)) if sender.as_str() == bluez.as_str() => Ok(()),
            _ => Err(AgentError::Rejected("only BlueZ may ask".into())),
        }
    }

    async fn ask(
        &self,
        header: &zbus::message::Header<'_>,
        device: OwnedObjectPath,
        kind: AgentRequestKind,
    ) -> Result<AgentAnswer, AgentError> {
        self.check(header)?;
        let (reply, answer) = async_channel::bounded(1);
        self.events
            .send(AgentEvent::Ask { device, kind, reply })
            .await
            .map_err(|_| AgentError::Canceled("lebedia is gone".into()))?;
        let timeout = async {
            async_io::Timer::after(ANSWER_TIMEOUT).await;
            Err(AgentError::Canceled("no answer".into()))
        };
        let answered = async { answer.recv().await.map_err(|_| AgentError::Rejected("declined".into())) };
        match answered.or(timeout).await? {
            AgentAnswer::No => Err(AgentError::Rejected("declined".into())),
            answer => Ok(answer),
        }
    }

    async fn show(&self, header: &zbus::message::Header<'_>, device: OwnedObjectPath, kind: AgentRequestKind) -> Result<(), AgentError> {
        self.check(header)?;
        let _ = self.events.send(AgentEvent::Show { device, kind }).await;
        Ok(())
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn release(&self) {}

    async fn request_pin_code(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: OwnedObjectPath) -> Result<String, AgentError> {
        match self.ask(&header, device, AgentRequestKind::PinCode).await? {
            AgentAnswer::Pin(pin) if !pin.is_empty() => Ok(pin.expose().to_string()),
            _ => Err(AgentError::Rejected("no PIN".into())),
        }
    }

    async fn display_pin_code(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        device: OwnedObjectPath,
        pincode: String,
    ) -> Result<(), AgentError> {
        self.show(&header, device, AgentRequestKind::DisplayPinCode { pin: pincode }).await
    }

    async fn request_passkey(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: OwnedObjectPath) -> Result<u32, AgentError> {
        match self.ask(&header, device, AgentRequestKind::Passkey).await? {
            AgentAnswer::Passkey(passkey) if passkey <= 999_999 => Ok(passkey),
            _ => Err(AgentError::Rejected("no passkey".into())),
        }
    }

    async fn display_passkey(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        device: OwnedObjectPath,
        passkey: u32,
        entered: u16,
    ) -> Result<(), AgentError> {
        self.show(&header, device, AgentRequestKind::DisplayPasskey { passkey, entered }).await
    }

    async fn request_confirmation(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), AgentError> {
        self.ask(&header, device, AgentRequestKind::Confirm { passkey }).await.map(|_| ())
    }

    async fn request_authorization(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: OwnedObjectPath) -> Result<(), AgentError> {
        self.ask(&header, device, AgentRequestKind::Authorize).await.map(|_| ())
    }

    async fn authorize_service(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        device: OwnedObjectPath,
        uuid: String,
    ) -> Result<(), AgentError> {
        self.ask(&header, device, AgentRequestKind::AuthorizeService { uuid }).await.map(|_| ())
    }

    async fn cancel(&self, #[zbus(header)] header: zbus::message::Header<'_>) {
        if self.check(&header).is_ok() {
            let _ = self.events.send(AgentEvent::Cancel).await;
        }
    }
}

/// Serves the agent and registers it with BlueZ.
async fn register_agent(connection: &zbus::Connection, agent: Agent) -> anyhow::Result<()> {
    let server = connection.object_server();
    let _ = server.remove::<Agent, _>(AGENT_PATH).await;
    server.at(AGENT_PATH, agent).await?;
    announce_agent(connection).await
}

async fn announce_agent(connection: &zbus::Connection) -> anyhow::Result<()> {
    let path = ObjectPath::try_from(AGENT_PATH)?;
    match connection.call_method(Some(SERVICE), "/org/bluez", Some(AGENT_MANAGER), "RegisterAgent", &(path, "KeyboardDisplay")).await {
        Ok(_) => Ok(()),
        Err(err) if is_error(&err, "org.bluez.Error.AlreadyExists") => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Makes our agent BlueZ's default (devices that start pairing ask it), or a plain one again.
/// BlueZ can't drop the default role alone, so the agent leaves and comes back, which puts the
/// earlier default (another session's) back in front.
async fn set_default_agent(connection: &zbus::Connection, default: bool) -> anyhow::Result<()> {
    let path = ObjectPath::try_from(AGENT_PATH)?;
    if default {
        connection.call_method(Some(SERVICE), "/org/bluez", Some(AGENT_MANAGER), "RequestDefaultAgent", &(path,)).await?;
    } else {
        let _ = connection.call_method(Some(SERVICE), "/org/bluez", Some(AGENT_MANAGER), "UnregisterAgent", &(path,)).await;
        announce_agent(connection).await?;
    }
    Ok(())
}

/// Something done to a device, as a task of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Connect,
    Disconnect,
    Pair,
    Forget,
}

/// An operation that finished.
struct Done {
    address: String,
    what: String,
    result: anyhow::Result<()>,
}

/// Runs `op` as a task of its own; its result comes back on `done`.
fn start(
    spawner: &async_executor::LocalExecutor<'static>,
    done: &async_channel::Sender<Done>,
    address: String,
    what: String,
    op: impl std::future::Future<Output = anyhow::Result<()>> + 'static,
) {
    let done = done.clone();
    spawner
        .spawn(async move {
            let result = op.await;
            let _ = done.send(Done { address, what, result }).await;
        })
        .detach();
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<BluetoothCmd>,
    spawner: Rc<async_executor::LocalExecutor<'static>>,
    foreground: Rc<Cell<bool>>,
) -> anyhow::Result<()> {
    let manager = zbus::fdo::ObjectManagerProxy::builder(&connection).destination(SERVICE)?.path("/")?.build().await?;
    let dbus = zbus::fdo::DBusProxy::new(&connection).await?;
    let owner = dbus.get_name_owner(SERVICE.try_into()?).await.context("BlueZ isn't running")?;
    let mut restarts = dbus.receive_name_owner_changed_with_args(&[(0, SERVICE)]).await?;
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(SERVICE)?.build();
    let mut changes = zbus::MessageStream::for_match_rule(rule, &connection, None).await?;

    let (agent_tx, agent_rx) = async_channel::unbounded::<AgentEvent>();
    let agent = Agent { events: agent_tx, bluez: Arc::new(Mutex::new(Some(owner))) };
    let mut agent_ok = match register_agent(&connection, agent).await {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("bluetooth: no pairing agent, so devices that need a PIN can't pair: {err:#}");
            false
        }
    };
    if agent_ok && foreground.get() {
        if let Err(err) = set_default_agent(&connection, true).await {
            tracing::warn!("bluetooth: not the default pairing agent: {err:#}");
        }
    }
    let (done_tx, done_rx) = async_channel::unbounded::<Done>();
    let mut busy: HashMap<String, &'static str> = HashMap::new();
    let mut request: Option<AgentRequest> = None;
    let mut reply: Option<async_channel::Sender<AgentAnswer>> = None;
    let mut next_id: u32 = 0;
    let mut visible = false;
    let mut discovering = false;

    enum Next {
        Changed,
        Gone,
        Restarted,
        Request(Option<BluetoothCmd>),
        Done(Done),
        Agent(AgentEvent),
    }
    loop {
        let objects: Objects = manager
            .get_managed_objects()
            .await
            .context("reading BlueZ's devices")?
            .into_iter()
            .map(|(path, ifaces)| {
                let ifaces = ifaces
                    .into_iter()
                    .map(|(iface, props)| (iface.to_string(), props.into_iter().collect::<HashMap<String, OwnedValue>>()))
                    .collect();
                (path, ifaces)
            })
            .collect();
        let (adapter, mut state) = parse(&objects);
        // Discover while the page shows (and stop when it doesn't, if we started it). Inquiry
        // gets in the way of connecting and pairing, so it pauses for those.
        if let Some(adapter) = &adapter {
            let want = visible && state.powered && busy.is_empty();
            if want && !discovering && !state.discovering {
                discovering = call(&connection, adapter.as_str(), ADAPTER, "StartDiscovery").await.is_ok();
            } else if !want && discovering {
                let _ = call(&connection, adapter.as_str(), ADAPTER, "StopDiscovery").await;
                discovering = false;
            }
        }
        state.busy = busy.iter().map(|(a, what)| (a.clone(), what.to_string())).collect();
        state.busy.sort();
        state.request = request.clone();
        events.send(ServiceEvent::Bluetooth(state.clone())).context("lebedia is gone")?;

        let changed = async {
            match changes.next().await {
                Some(_) => {
                    // Devices report in bursts (RSSI while discovering); let them settle.
                    async_io::Timer::after(Duration::from_millis(500)).await;
                    Next::Changed
                }
                None => Next::Gone,
            }
        };
        let restarted = async {
            restarts.next().await;
            Next::Restarted
        };
        let request_next = async { Next::Request(requests.recv().await.ok()) };
        let finished = async {
            match done_rx.recv().await {
                Ok(done) => Next::Done(done),
                Err(_) => std::future::pending().await,
            }
        };
        let asked = async {
            match agent_rx.recv().await {
                Ok(event) => Next::Agent(event),
                Err(_) => std::future::pending().await,
            }
        };
        let cmd = match changed.or(restarted).or(request_next).or(finished).or(asked).await {
            Next::Changed => continue,
            Next::Gone => anyhow::bail!("BlueZ went away"),
            Next::Restarted => anyhow::bail!("BlueZ restarted"),
            Next::Request(None) => return Ok(()),
            Next::Request(Some(cmd)) => cmd,
            Next::Done(done) => {
                busy.remove(&done.address);
                if request.as_ref().is_some_and(|r| r.address == done.address) {
                    request = None;
                    reply = None;
                }
                if let Err(err) = &done.result {
                    tracing::warn!("bluetooth: {} failed: {err:#}", done.what);
                    let _ = events.send(ServiceEvent::Failed { what: done.what, error: friendly(err) });
                }
                continue;
            }
            Next::Agent(event) => {
                match event {
                    // A paired device's services are let through: the user said yes when pairing.
                    AgentEvent::Ask { device, kind: AgentRequestKind::AuthorizeService { .. }, reply: answer } if paired(&objects, &device) => {
                        let _ = answer.try_send(AgentAnswer::Yes);
                    }
                    AgentEvent::Ask { device, kind, reply: answer } => {
                        next_id += 1;
                        let (address, name) = describe(&objects, &device);
                        request = Some(AgentRequest { id: next_id, address, name, kind });
                        // A question still open is declined by dropping its sender.
                        reply = Some(answer);
                    }
                    AgentEvent::Show { device, kind } => {
                        next_id += 1;
                        let (address, name) = describe(&objects, &device);
                        request = Some(AgentRequest { id: next_id, address, name, kind });
                        reply = None;
                    }
                    AgentEvent::Cancel => {
                        request = None;
                        reply = None;
                    }
                }
                continue;
            }
        };

        let (op, address) = match cmd {
            BluetoothCmd::Visible(shown) => {
                visible = shown;
                continue;
            }
            BluetoothCmd::Foreground(front) => {
                if agent_ok && let Err(err) = set_default_agent(&connection, front).await {
                    tracing::warn!("bluetooth: changing the default pairing agent failed: {err:#}");
                    agent_ok = announce_agent(&connection).await.is_ok();
                }
                continue;
            }
            BluetoothCmd::Power(on) => {
                let result = async {
                    let adapter = adapter.as_ref().context("no Bluetooth adapter")?;
                    match set(&connection, adapter.as_str(), ADAPTER, "Powered", on).await {
                        Err(err) if on && err.to_string().contains("Blocked") => {
                            rfkill_unblock().context("unblocking Bluetooth")?;
                            async_io::Timer::after(Duration::from_millis(300)).await;
                            set(&connection, adapter.as_str(), ADAPTER, "Powered", true).await?;
                            Ok(())
                        }
                        other => Ok(other?),
                    }
                }
                .await;
                if let Err(err) = result {
                    let what = format!("Turning Bluetooth {}", if on { "on" } else { "off" });
                    tracing::warn!("bluetooth: {what} failed: {err:#}");
                    let _ = events.send(ServiceEvent::Failed { what, error: friendly(&err) });
                }
                continue;
            }
            BluetoothCmd::Answer { id, answer } => {
                let Some(open) = request.take_if(|r| r.id == id) else { continue };
                match reply.take() {
                    Some(reply) => {
                        let _ = reply.try_send(answer);
                    }
                    // Only shown (a passkey to type): cancelling stops the pairing.
                    None if answer == AgentAnswer::No => {
                        if let Some(path) = device_path(&objects, &open.address) {
                            let _ = call(&connection, path.as_str(), DEVICE, "CancelPairing").await;
                        }
                    }
                    None => {}
                }
                continue;
            }
            BluetoothCmd::Connect(address) => (Op::Connect, address),
            BluetoothCmd::Disconnect(address) => (Op::Disconnect, address),
            BluetoothCmd::Pair(address) => (Op::Pair, address),
            BluetoothCmd::Forget(address) => (Op::Forget, address),
        };
        if busy.contains_key(&address) {
            continue;
        }
        let device = state.devices.iter().find(|d| d.address == address);
        let name = device.map_or(address.clone(), |d| d.name.clone());
        let connected = device.is_some_and(|d| d.connected);
        let (label, what) = match op {
            Op::Connect => ("Connecting…", format!("Connecting {name}")),
            Op::Disconnect => ("Disconnecting…", format!("Disconnecting {name}")),
            Op::Pair => ("Pairing…", format!("Pairing {name}")),
            Op::Forget => ("Removing…", format!("Forgetting {name}")),
        };
        let Some(path) = device_path(&objects, &address) else {
            let _ = events.send(ServiceEvent::Failed { what, error: "the device is gone".into() });
            continue;
        };
        busy.insert(address.clone(), label);
        let c = connection.clone();
        match op {
            Op::Connect => start(&spawner, &done_tx, address, what, async move { Ok(call(&c, path.as_str(), DEVICE, "Connect").await?) }),
            Op::Disconnect => {
                start(&spawner, &done_tx, address, what, async move { Ok(call(&c, path.as_str(), DEVICE, "Disconnect").await?) })
            }
            Op::Pair => start(&spawner, &done_tx, address, what, async move {
                match call(&c, path.as_str(), DEVICE, "Pair").await {
                    Err(err) if !is_error(&err, "org.bluez.Error.AlreadyExists") => return Err(err.into()),
                    _ => {}
                }
                set(&c, path.as_str(), DEVICE, "Trusted", true).await?;
                Ok(call(&c, path.as_str(), DEVICE, "Connect").await?)
            }),
            Op::Forget => {
                let adapter = adapter.clone();
                start(&spawner, &done_tx, address, what, async move {
                    let adapter = adapter.context("no Bluetooth adapter")?;
                    // Removing waits for a disconnect anyway; asking first lets it go cleanly.
                    if connected {
                        let _ = call(&c, path.as_str(), DEVICE, "Disconnect").await;
                    }
                    c.call_method(Some(SERVICE), adapter.as_str(), Some(ADAPTER), "RemoveDevice", &(path,)).await?;
                    Ok(())
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::OwnedValue;

    use super::*;

    fn props(values: &[(&str, Value<'static>)]) -> Props {
        values.iter().map(|(k, v)| (k.to_string(), OwnedValue::try_from(v.clone()).unwrap())).collect()
    }

    #[test]
    fn tree_to_state() {
        let mut objects: Objects = HashMap::new();
        let path = |p: &str| OwnedObjectPath::try_from(p).unwrap();
        objects.insert(
            path("/org/bluez/hci0"),
            HashMap::from([(ADAPTER.to_string(), props(&[("Alias", Value::from("cachy")), ("Powered", Value::Bool(true))]))]),
        );
        let device = |name: &str, addr: &str, paired: bool, connected: bool, rssi: Option<i16>| {
            let mut values = vec![
                ("Address", Value::from(addr.to_string())),
                ("Alias", Value::from(name.to_string())),
                ("Paired", Value::Bool(paired)),
                ("Connected", Value::Bool(connected)),
                ("Icon", Value::from("audio-headset")),
            ];
            if let Some(rssi) = rssi {
                values.push(("RSSI", Value::I16(rssi)));
            }
            props(&values)
        };
        objects.insert(
            path("/org/bluez/hci0/dev_40"),
            HashMap::from([
                (DEVICE.to_string(), device("OnePlus Buds Pro 3", "40:72", true, true, None)),
                (BATTERY.to_string(), props(&[("Percentage", Value::U8(80))])),
            ]),
        );
        objects.insert(path("/org/bluez/hci0/dev_00"), HashMap::from([(DEVICE.to_string(), device("Bose", "00:0C", true, false, None))]));
        objects.insert(path("/org/bluez/hci0/dev_AA"), HashMap::from([(DEVICE.to_string(), device("Phone", "AA:BB", false, false, Some(-60)))]));
        objects.insert(path("/org/bluez/hci0/dev_CC"), HashMap::from([(DEVICE.to_string(), device("Far", "CC:DD", false, false, Some(-90)))]));
        let (adapter, state) = parse(&objects);
        assert_eq!(adapter.unwrap().as_str(), "/org/bluez/hci0");
        assert_eq!((state.adapter.as_deref(), state.powered), (Some("cachy"), true));
        let names: Vec<&str> = state.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["OnePlus Buds Pro 3", "Bose", "Far", "Phone"], "by name, not by signal");
        assert_eq!(state.devices[0].battery, Some(80));
        assert_eq!(device_path(&objects, "00:0C").unwrap().as_str(), "/org/bluez/hci0/dev_00");
        assert_eq!(describe(&objects, &ObjectPath::try_from("/org/bluez/hci0/dev_AA").unwrap()), ("AA:BB".into(), "Phone".into()));
        assert!(paired(&objects, &ObjectPath::try_from("/org/bluez/hci0/dev_00").unwrap()), "Bose was paired");
        assert!(!paired(&objects, &ObjectPath::try_from("/org/bluez/hci0/dev_AA").unwrap()), "the phone wasn't");
    }

    #[test]
    fn failures_read_like_bluez_says_them() {
        let err = anyhow::Error::from(zbus::Error::MethodError(
            "org.bluez.Error.AuthenticationRejected".try_into().unwrap(),
            Some("Authentication Rejected".into()),
            zbus::message::Message::method_call("/", "Ping").unwrap().build(&()).unwrap(),
        ));
        assert_eq!(friendly(&err), "Authentication Rejected");
        assert_eq!(crate::services::state::passkey_label(4821), "004821");
    }
}
