//! Bluetooth through BlueZ: the adapter's power, discovery while the page is open, and the
//! devices (connect, disconnect, pair, forget, battery levels).
//!
//! Pairing uses BlueZ's "just works" path (no agent here), which covers headsets, speakers
//! and mice; devices that need a PIN typed in aren't handled yet.

use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::props::{self, Props};
use super::state::{BluetoothDevice, BluetoothState};
use super::ServiceEvent;

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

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
    // Connected first, then paired, then the strongest of the rest; nameless strangers last.
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(b.rssi.unwrap_or(-200).cmp(&a.rssi.unwrap_or(-200)))
            .then(a.name.cmp(&b.name))
    });
    let state = BluetoothState {
        adapter: props::string(adapter, "Alias"),
        powered: props::bool(adapter, "Powered").unwrap_or(false),
        discovering: props::bool(adapter, "Discovering").unwrap_or(false),
        devices,
    };
    (Some(adapter_path.clone()), state)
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

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<BluetoothCmd>,
) -> anyhow::Result<()> {
    let manager = zbus::fdo::ObjectManagerProxy::builder(&connection).destination(SERVICE)?.path("/")?.build().await?;
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(SERVICE)?.build();
    let mut changes = zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut visible = false;
    let mut discovering = false;

    enum Next {
        Changed,
        Gone,
        Request(Option<BluetoothCmd>),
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
        let (adapter, state) = parse(&objects);
        // Discover while the page shows (and stop when it doesn't, if we started it).
        if let Some(adapter) = &adapter {
            let want = visible && state.powered;
            if want && !discovering && !state.discovering {
                discovering = call(&connection, adapter.as_str(), ADAPTER, "StartDiscovery").await.is_ok();
            } else if !want && discovering {
                let _ = call(&connection, adapter.as_str(), ADAPTER, "StopDiscovery").await;
                discovering = false;
            }
        }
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
        let request = async { Next::Request(requests.recv().await.ok()) };
        match changed.or(request).await {
            Next::Changed => {}
            Next::Gone => anyhow::bail!("BlueZ went away"),
            Next::Request(None) => return Ok(()),
            Next::Request(Some(cmd)) => {
                let device_path = |address: &str| {
                    state.devices.iter().find(|d| d.address == address).and_then(|_| {
                        objects
                            .iter()
                            .find(|(_, ifaces)| ifaces.get(DEVICE).and_then(|d| props::string(d, "Address")).as_deref() == Some(address))
                            .map(|(path, _)| path.clone())
                    })
                };
                let name = |address: &str| state.devices.iter().find(|d| d.address == address).map_or(address.to_string(), |d| d.name.clone());
                let (what, result): (String, anyhow::Result<()>) = match cmd {
                    BluetoothCmd::Visible(shown) => {
                        visible = shown;
                        (String::new(), Ok(()))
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
                        (format!("Turning Bluetooth {}", if on { "on" } else { "off" }), result)
                    }
                    BluetoothCmd::Connect(address) => {
                        let result = async {
                            let path = device_path(&address).context("no such device")?;
                            Ok(call(&connection, path.as_str(), DEVICE, "Connect").await?)
                        }
                        .await;
                        (format!("Connecting {}", name(&address)), result)
                    }
                    BluetoothCmd::Disconnect(address) => {
                        let result = async {
                            let path = device_path(&address).context("no such device")?;
                            Ok(call(&connection, path.as_str(), DEVICE, "Disconnect").await?)
                        }
                        .await;
                        (format!("Disconnecting {}", name(&address)), result)
                    }
                    BluetoothCmd::Pair(address) => {
                        let result = async {
                            let path = device_path(&address).context("no such device")?;
                            call(&connection, path.as_str(), DEVICE, "Pair").await?;
                            set(&connection, path.as_str(), DEVICE, "Trusted", true).await?;
                            Ok(call(&connection, path.as_str(), DEVICE, "Connect").await?)
                        }
                        .await;
                        (format!("Pairing {}", name(&address)), result)
                    }
                    BluetoothCmd::Forget(address) => {
                        let result = async {
                            let adapter = adapter.as_ref().context("no Bluetooth adapter")?;
                            let path = device_path(&address).context("no such device")?;
                            connection
                                .call_method(Some(SERVICE), adapter.as_str(), Some(ADAPTER), "RemoveDevice", &(path,))
                                .await?;
                            Ok(())
                        }
                        .await;
                        (format!("Forgetting {}", name(&address)), result)
                    }
                };
                if let Err(err) = result {
                    let _ = events.send(ServiceEvent::Failed { what, error: format!("{err:#}") });
                }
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
        assert_eq!(names, vec!["OnePlus Buds Pro 3", "Bose", "Phone", "Far"]);
        assert_eq!(state.devices[0].battery, Some(80));
    }
}
