//! Wi-Fi through NetworkManager: the radio, the current network, the networks around (only
//! while the Wi-Fi page is open, which is also when it scans), connecting and forgetting.
//!
//! While connected, NetworkManager hardly scans and drops access points it hasn't seen for a
//! few minutes, so its list can shrink to the current network alone. The page therefore asks
//! for a scan when it opens (and every half minute, or on the Scan button) and keeps looking
//! until `LastScan` moves.
//!
//! A new network is added with AddAndActivateConnection; if that doesn't come up (a wrong
//! password, usually) the half-made profile is deleted again, as nmcli does.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::Context;
use futures_lite::FutureExt;
use smithay::reexports::calloop::channel;
use zbus::fdo::PropertiesProxy;
use zbus::names::InterfaceName;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::props::{self, Props};
use super::state::{Network, SavedNetwork, Security, WifiState};
use super::{Changes, ServiceEvent};
use crate::secret::Secret;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const DEVICE_TYPE_WIFI: u32 = 2;
/// NetworkManager device states.
const STATE_DISCONNECTED: u32 = 30;
const STATE_ACTIVATED: u32 = 100;
const STATE_FAILED: u32 = 120;
/// How long a new network may take to come up before it counts as failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
/// How often to scan while the page is open (NetworkManager limits it anyway).
const SCAN_EVERY: Duration = Duration::from_secs(30);
/// How long a scan may take before we stop waiting for it.
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
/// How often to look while a scan runs.
const SCAN_POLL: Duration = Duration::from_millis(1500);
/// How long the list of saved profiles is trusted while the page is open.
const SAVED_FOR: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum WifiCmd {
    Enabled(bool),
    /// The Wi-Fi page is shown (scan and list the networks) or hidden.
    Visible(bool),
    /// Looks for networks now.
    Scan,
    Connect { ssid: Vec<u8>, password: Option<Secret> },
    Disconnect,
    Forget { uuid: String },
}

/// Security from an access point's flags.
pub fn security(flags: u32, wpa: u32, rsn: u32) -> Security {
    const PSK: u32 = 0x100;
    const EAP: u32 = 0x200;
    const SAE: u32 = 0x400;
    const OWE: u32 = 0x800;
    let both = wpa | rsn;
    if both & EAP != 0 {
        Security::Enterprise
    } else if both & PSK != 0 {
        Security::Wpa
    } else if rsn & SAE != 0 {
        Security::Wpa3
    } else if both & OWE != 0 {
        Security::Open
    } else if flags & 1 != 0 {
        Security::Wep
    } else {
        Security::Open
    }
}

pub fn ssid_key(ssid: &[u8]) -> String {
    ssid.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn ssid_from_key(key: &str) -> Option<Vec<u8>> {
    (0..key.len()).step_by(2).map(|i| key.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

fn bytes(props: &Props, name: &str) -> Vec<u8> {
    match props.get(name).map(|v| &**v) {
        Some(Value::Array(array)) => array.iter().filter_map(|v| if let Value::U8(b) = v { Some(*b) } else { None }).collect(),
        _ => Vec::new(),
    }
}

/// Signal bars (1 to 4) for a strength in percent.
pub fn signal_bars(strength: u8) -> u8 {
    match strength {
        0..=24 => 1,
        25..=49 => 2,
        50..=74 => 3,
        _ => 4,
    }
}

/// Access points grouped by SSID, the strongest of each kept. The current network comes first,
/// then by signal bars and name, so rows don't trade places on every small change.
pub fn group(points: Vec<(Vec<u8>, u8, Security)>, active: &[u8], saved: &[SavedNetwork]) -> Vec<Network> {
    let mut best: HashMap<Vec<u8>, (u8, Security)> = HashMap::new();
    for (ssid, strength, security) in points {
        if ssid.is_empty() {
            continue; // Hidden networks need their name typed in; not handled here.
        }
        let entry = best.entry(ssid).or_insert((strength, security));
        if strength > entry.0 {
            *entry = (strength, security);
        }
    }
    let mut networks: Vec<Network> = best
        .into_iter()
        .map(|(ssid, (strength, security))| Network {
            key: ssid_key(&ssid),
            name: String::from_utf8_lossy(&ssid).into_owned(),
            strength,
            security,
            saved: saved.iter().any(|s| s.key == ssid_key(&ssid)),
            active: ssid == active,
        })
        .collect();
    networks.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then(signal_bars(b.strength).cmp(&signal_bars(a.strength)))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    networks
}

struct Nm<'a> {
    connection: &'a zbus::Connection,
    root: PropertiesProxy<'static>,
}

impl Nm<'_> {
    async fn props(&self, path: &str) -> anyhow::Result<PropertiesProxy<'static>> {
        Ok(PropertiesProxy::builder(self.connection).destination(SERVICE)?.path(path.to_string())?.build().await?)
    }

    async fn get_all(&self, path: &str, iface: &'static str) -> anyhow::Result<Props> {
        Ok(self.props(path).await?.get_all(InterfaceName::from_static_str_unchecked(iface)).await?)
    }

    async fn call<B, R>(&self, path: &str, iface: &str, method: &str, body: &B) -> anyhow::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        let reply = self.connection.call_method(Some(SERVICE), path, Some(iface), method, body).await?;
        Ok(reply.body().deserialize()?)
    }

    /// A call whose reply has nothing in it.
    async fn call_unit<B>(&self, path: &str, iface: &str, method: &str, body: &B) -> anyhow::Result<()>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.connection.call_method(Some(SERVICE), path, Some(iface), method, body).await?;
        Ok(())
    }

    async fn wifi_device(&self) -> anyhow::Result<Option<OwnedObjectPath>> {
        let devices: Vec<OwnedObjectPath> = self.call(ROOT, SERVICE, "GetDevices", &()).await?;
        for device in devices {
            let all = self.get_all(device.as_str(), DEVICE).await?;
            if props::u32(&all, "DeviceType") == Some(DEVICE_TYPE_WIFI) {
                return Ok(Some(device));
            }
        }
        Ok(None)
    }

    async fn saved(&self) -> anyhow::Result<Vec<(SavedNetwork, OwnedObjectPath)>> {
        let paths: Vec<OwnedObjectPath> =
            self.call(&format!("{ROOT}/Settings"), "org.freedesktop.NetworkManager.Settings", "ListConnections", &()).await?;
        let mut saved = Vec::new();
        for path in paths {
            let settings: HashMap<String, HashMap<String, OwnedValue>> = match self
                .call(path.as_str(), "org.freedesktop.NetworkManager.Settings.Connection", "GetSettings", &())
                .await
            {
                Ok(settings) => settings,
                Err(_) => continue,
            };
            let connection = settings.get("connection");
            let kind = connection.and_then(|c| props::string(c, "type"));
            if kind.as_deref() != Some("802-11-wireless") {
                continue;
            }
            let ssid = settings.get("802-11-wireless").map(|w| bytes(w, "ssid")).unwrap_or_default();
            let uuid = connection.and_then(|c| props::string(c, "uuid")).unwrap_or_default();
            if !ssid.is_empty() {
                let name = String::from_utf8_lossy(&ssid).into_owned();
                saved.push((SavedNetwork { key: ssid_key(&ssid), name, uuid }, path));
            }
        }
        Ok(saved)
    }

    /// The state, with the networks around when `saved` is given (the page is open), and the
    /// device's `LastScan`.
    async fn snapshot(
        &self,
        device: Option<&OwnedObjectPath>,
        saved: Option<&[SavedNetwork]>,
    ) -> anyhow::Result<(WifiState, Option<u64>)> {
        let root = self.root.get_all(InterfaceName::from_static_str_unchecked(SERVICE)).await?;
        let mut state = WifiState {
            enabled: props::bool(&root, "WirelessEnabled").unwrap_or(false),
            hardware: props::bool(&root, "WirelessHardwareEnabled").unwrap_or(true),
            ..WifiState::default()
        };
        let Some(device) = device else { return Ok((state, None)) };
        let dev = self.get_all(device.as_str(), DEVICE).await?;
        let wireless = self.get_all(device.as_str(), WIRELESS).await?;
        let last_scan = props::u64(&wireless, "LastScan");
        state.device = props::string(&dev, "Interface");
        let device_state = props::u32(&dev, "State").unwrap_or(0);
        state.connecting = (40..STATE_ACTIVATED).contains(&device_state);
        let mut active_ssid = Vec::new();
        if let Some(ap) = props::string(&wireless, "ActiveAccessPoint").filter(|p| p != "/") {
            let ap = self.get_all(&ap, AP).await?;
            active_ssid = bytes(&ap, "Ssid");
            state.signal = props::u32(&ap, "Strength").map(|s| s.min(100) as u8);
            if device_state == STATE_ACTIVATED {
                state.connected = Some(String::from_utf8_lossy(&active_ssid).into_owned());
            }
        }
        if let Some(saved) = saved {
            state.saved = saved.to_vec();
            let paths: Vec<OwnedObjectPath> = self.call(device.as_str(), WIRELESS, "GetAllAccessPoints", &()).await?;
            let mut points = Vec::new();
            for path in paths {
                let Ok(ap) = self.get_all(path.as_str(), AP).await else { continue };
                let security = security(
                    props::u32(&ap, "Flags").unwrap_or(0),
                    props::u32(&ap, "WpaFlags").unwrap_or(0),
                    props::u32(&ap, "RsnFlags").unwrap_or(0),
                );
                points.push((bytes(&ap, "Ssid"), props::u32(&ap, "Strength").unwrap_or(0).min(100) as u8, security));
            }
            state.networks = group(points, if device_state == STATE_ACTIVATED { &active_ssid } else { &[] }, &state.saved);
            state.listed = true;
        }
        Ok((state, last_scan))
    }

    /// The access point for `ssid` with the best signal, for AddAndActivateConnection.
    async fn access_point(&self, device: &OwnedObjectPath, ssid: &[u8]) -> anyhow::Result<(OwnedObjectPath, Security)> {
        let paths: Vec<OwnedObjectPath> = self.call(device.as_str(), WIRELESS, "GetAllAccessPoints", &()).await?;
        let mut best: Option<(OwnedObjectPath, u32, Security)> = None;
        for path in paths {
            let Ok(ap) = self.get_all(path.as_str(), AP).await else { continue };
            if bytes(&ap, "Ssid") != ssid {
                continue;
            }
            let strength = props::u32(&ap, "Strength").unwrap_or(0);
            if best.as_ref().is_none_or(|(_, s, _)| strength > *s) {
                let security = security(
                    props::u32(&ap, "Flags").unwrap_or(0),
                    props::u32(&ap, "WpaFlags").unwrap_or(0),
                    props::u32(&ap, "RsnFlags").unwrap_or(0),
                );
                best = Some((path, strength, security));
            }
        }
        best.map(|(path, _, security)| (path, security)).context("the network is out of range")
    }
}

/// A scan we asked for, until `LastScan` moves past `before`.
struct Scan {
    since: Instant,
    before: Option<u64>,
}

/// A connection being brought up, to clean up after if it fails.
struct Pending {
    name: String,
    /// The profile we added (deleted on failure); `None` for a saved one.
    added: Option<OwnedObjectPath>,
    since: Instant,
    seen_progress: bool,
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<WifiCmd>,
    ex: Rc<async_executor::LocalExecutor<'static>>,
) -> anyhow::Result<()> {
    let root = PropertiesProxy::builder(&connection).destination(SERVICE)?.path(ROOT)?.build().await?;
    let nm = Nm { connection: &connection, root };
    let device = nm.wifi_device().await?;
    let root_changes = Changes::new(&ex, nm.root.receive_properties_changed().await?);
    let device_changes = match &device {
        Some(device) => Some(Changes::new(&ex, nm.props(device.as_str()).await?.receive_properties_changed().await?)),
        None => None,
    };
    // Everything NetworkManager changes (access points too), only listened to while shown.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SERVICE)?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .build();
    let mut everything: Option<Changes> = None;
    let mut visible = false;
    let mut last_request: Option<Instant> = None;
    let mut scan: Option<Scan> = None;
    let mut scan_now = false;
    let mut saved: Option<(Instant, Vec<SavedNetwork>)> = None;
    let mut pending: Option<Pending> = None;

    enum Next {
        Changed,
        Gone,
        Tick,
        Request(Option<WifiCmd>),
    }
    loop {
        if visible && saved.as_ref().is_none_or(|(at, _)| at.elapsed() > SAVED_FOR) {
            let list = nm.saved().await.context("reading saved networks")?;
            saved = Some((Instant::now(), list.into_iter().map(|(s, _)| s).collect()));
        }
        let listed = saved.as_ref().filter(|_| visible).map(|(_, list)| list.as_slice());
        let (mut state, last_scan) = nm.snapshot(device.as_ref(), listed).await.context("reading Wi-Fi")?;
        // A connection we started that failed, or never came up.
        if let Some(p) = &mut pending {
            let device_state = match &device {
                Some(device) => nm.get_all(device.as_str(), DEVICE).await.ok().and_then(|d| props::u32(&d, "State")),
                None => None,
            };
            p.seen_progress |= state.connecting;
            let failed = device_state == Some(STATE_FAILED)
                || (p.seen_progress && device_state == Some(STATE_DISCONNECTED))
                || p.since.elapsed() > CONNECT_TIMEOUT;
            if device_state == Some(STATE_ACTIVATED) && !state.connecting {
                pending = None;
            } else if failed {
                let p = pending.take().unwrap();
                if let Some(added) = &p.added {
                    let _ = nm.call_unit(added.as_str(), "org.freedesktop.NetworkManager.Settings.Connection", "Delete", &()).await;
                }
                let error = if p.added.is_some() { "couldn't connect (wrong password?)" } else { "couldn't connect" };
                let _ = events.send(ServiceEvent::Failed { what: p.name, error: error.into() });
            }
        }
        // A scan we asked for is done once LastScan moves (or we stop waiting).
        if scan.as_ref().is_some_and(|s| last_scan != s.before || s.since.elapsed() > SCAN_TIMEOUT) {
            scan = None;
        }
        if let Some(device) = device.as_ref().filter(|_| visible && state.enabled)
            && scan.is_none()
            && (scan_now || last_request.is_none_or(|t| t.elapsed() >= SCAN_EVERY))
        {
            scan_now = false;
            last_request = Some(Instant::now());
            let options: HashMap<String, Value<'_>> = HashMap::new();
            match nm.call_unit(device.as_str(), WIRELESS, "RequestScan", &(options,)).await {
                Ok(()) => scan = Some(Scan { since: Instant::now(), before: last_scan }),
                Err(err) => tracing::warn!("wifi: scan request refused: {err:#}"),
            }
        }
        state.scanning = scan.is_some();
        events.send(ServiceEvent::Wifi(state)).context("lebedia is gone")?;

        let changed_root = async { if root_changes.next(Duration::ZERO).await { Next::Changed } else { Next::Gone } };
        let changed_device = async {
            match &device_changes {
                Some(changes) => {
                    if changes.next(Duration::ZERO).await {
                        Next::Changed
                    } else {
                        Next::Gone
                    }
                }
                None => std::future::pending().await,
            }
        };
        let changed_any = async {
            match &everything {
                // Access points report often; let a burst settle.
                Some(changes) => {
                    if changes.next(Duration::from_millis(700)).await {
                        Next::Changed
                    } else {
                        Next::Gone
                    }
                }
                None => std::future::pending().await,
            }
        };
        let tick = async {
            let after = if scan.is_some() {
                SCAN_POLL
            } else if pending.is_some() {
                Duration::from_secs(1)
            } else if visible {
                Duration::from_secs(10)
            } else {
                return std::future::pending().await;
            };
            async_io::Timer::after(after).await;
            Next::Tick
        };
        let request = async { Next::Request(requests.recv().await.ok()) };
        match changed_root.or(changed_device).or(changed_any).or(tick).or(request).await {
            Next::Changed | Next::Tick => {}
            Next::Gone => anyhow::bail!("NetworkManager went away"),
            Next::Request(None) => return Ok(()),
            Next::Request(Some(cmd)) => {
                let what = match &cmd {
                    WifiCmd::Connect { ssid, .. } => format!("Connecting to {}", String::from_utf8_lossy(ssid)),
                    WifiCmd::Enabled(on) => format!("Turning Wi-Fi {}", if *on { "on" } else { "off" }),
                    WifiCmd::Disconnect => "Disconnecting".into(),
                    WifiCmd::Forget { .. } => "Forgetting the network".into(),
                    WifiCmd::Visible(_) | WifiCmd::Scan => String::new(),
                };
                // Our own changes make the saved list stale.
                if matches!(cmd, WifiCmd::Connect { .. } | WifiCmd::Forget { .. }) {
                    saved = None;
                }
                let result: anyhow::Result<()> = async {
                    match cmd {
                        WifiCmd::Visible(shown) => {
                            visible = shown;
                            everything = if shown {
                                Some(Changes::new(&ex, zbus::MessageStream::for_match_rule(rule.clone(), &connection, None).await?))
                            } else {
                                None
                            };
                            if shown {
                                scan_now = true;
                                saved = None;
                            } else {
                                scan = None;
                            }
                        }
                        WifiCmd::Scan => scan_now = true,
                        WifiCmd::Enabled(on) => {
                            nm.root.set(InterfaceName::from_static_str_unchecked(SERVICE), "WirelessEnabled", Value::from(on)).await?;
                        }
                        WifiCmd::Disconnect => {
                            let device = device.as_ref().context("no Wi-Fi device")?;
                            nm.call_unit(device.as_str(), DEVICE, "Disconnect", &()).await?;
                        }
                        WifiCmd::Forget { uuid } => {
                            let saved = nm.saved().await?;
                            let (_, path) = saved.into_iter().find(|(s, _)| s.uuid == uuid).context("no such saved network")?;
                            nm.call_unit(path.as_str(), "org.freedesktop.NetworkManager.Settings.Connection", "Delete", &()).await?;
                        }
                        WifiCmd::Connect { ssid, password } => {
                            let device = device.as_ref().context("no Wi-Fi device")?;
                            let name = String::from_utf8_lossy(&ssid).into_owned();
                            let saved = nm.saved().await?;
                            if let Some((_, path)) = saved.into_iter().find(|(s, _)| s.key == ssid_key(&ssid)) {
                                let root_path = OwnedObjectPath::try_from("/")?;
                                let _: OwnedObjectPath =
                                    nm.call(ROOT, SERVICE, "ActivateConnection", &(path, device, root_path)).await?;
                                pending = Some(Pending { name, added: None, since: Instant::now(), seen_progress: false });
                            } else {
                                let (ap, security) = nm.access_point(device, &ssid).await?;
                                let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
                                match security {
                                    Security::Open => {}
                                    Security::Wpa | Security::Wpa3 => {
                                        let psk = password.as_ref().filter(|p| !p.is_empty()).context("a password is needed")?;
                                        let len = psk.expose().len();
                                        let hex = len == 64 && psk.expose().bytes().all(|b| b.is_ascii_hexdigit());
                                        anyhow::ensure!((8..=63).contains(&len) || hex, "a Wi-Fi password has 8 to 63 characters");
                                        let key_mgmt = if security == Security::Wpa3 { "sae" } else { "wpa-psk" };
                                        let mut wsec = HashMap::new();
                                        wsec.insert("key-mgmt", Value::from(key_mgmt));
                                        // Copies inside the D-Bus message can't be wiped; NetworkManager keeps it anyway.
                                        wsec.insert("psk", Value::from(psk.expose().to_string()));
                                        settings.insert("802-11-wireless-security", wsec);
                                    }
                                    Security::Wep | Security::Enterprise => {
                                        anyhow::bail!("this kind of network isn't supported here; use nmtui or nm-connection-editor")
                                    }
                                }
                                let (added, _active): (OwnedObjectPath, OwnedObjectPath) =
                                    nm.call(ROOT, SERVICE, "AddAndActivateConnection", &(settings, device, ap)).await?;
                                pending = Some(Pending { name, added: Some(added), since: Instant::now(), seen_progress: false });
                            }
                        }
                    }
                    Ok(())
                }
                .await;
                if let Err(err) = result {
                    let _ = events.send(ServiceEvent::Failed { what, error: format!("{err:#}") });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_from_flags() {
        assert_eq!(security(0, 0, 0), Security::Open);
        assert_eq!(security(1, 0, 0), Security::Wep);
        assert_eq!(security(1, 0, 0x188), Security::Wpa);
        assert_eq!(security(1, 0, 0x400), Security::Wpa3);
        assert_eq!(security(1, 0, 0x588), Security::Wpa, "mixed WPA2/WPA3 uses the PSK");
        assert_eq!(security(1, 0, 0x200), Security::Enterprise);
    }

    #[test]
    fn grouping_and_keys() {
        let ssid = "T’s iPad".as_bytes().to_vec();
        assert_eq!(ssid_from_key(&ssid_key(&ssid)), Some(ssid.clone()));
        let saved = vec![SavedNetwork { key: ssid_key(b"kotyo"), name: "kotyo".into(), uuid: "u".into() }];
        let networks = group(
            vec![
                (b"kotyo".to_vec(), 60, Security::Wpa),
                (b"kotyo".to_vec(), 81, Security::Wpa),
                (b"cafe".to_vec(), 90, Security::Open),
                (ssid.clone(), 40, Security::Wpa),
                (Vec::new(), 99, Security::Wpa),
            ],
            b"kotyo",
            &saved,
        );
        assert_eq!(networks.len(), 3, "grouped by SSID, hidden ones left out");
        assert_eq!((networks[0].name.as_str(), networks[0].strength, networks[0].active, networks[0].saved), ("kotyo", 81, true, true));
        assert_eq!(networks[1].name, "cafe");
        assert_eq!(networks[2].name, "T’s iPad");
    }

    #[test]
    fn small_signal_changes_keep_the_order() {
        let order = |a: u8, b: u8| -> Vec<String> {
            group(vec![(b"alpha".to_vec(), a, Security::Wpa), (b"beta".to_vec(), b, Security::Wpa)], b"", &[])
                .into_iter()
                .map(|n| n.name)
                .collect()
        };
        // Within the same bars, by name, whichever is a little stronger.
        assert_eq!(order(52, 70), ["alpha", "beta"]);
        assert_eq!(order(70, 52), ["alpha", "beta"]);
        // A whole bar more wins.
        assert_eq!(order(40, 80), ["beta", "alpha"]);
        assert_eq!(signal_bars(0), 1);
        assert_eq!(signal_bars(100), 4);
    }
}
