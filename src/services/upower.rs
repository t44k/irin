//! The battery, from UPower's display device (what desktops show), plus the battery's health.

use anyhow::Context;
use futures_lite::StreamExt;
use smithay::reexports::calloop::channel;
use zbus::fdo::PropertiesProxy;
use zbus::names::InterfaceName;
use zbus::zvariant::OwnedObjectPath;

use super::props::{self, Props};
use super::state::{BatteryState, ChargeState};
use super::ServiceEvent;

const SERVICE: &str = "org.freedesktop.UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
/// UPower's device type for batteries.
const BATTERY: u32 = 2;

async fn properties(connection: &zbus::Connection, path: &str) -> anyhow::Result<PropertiesProxy<'static>> {
    Ok(PropertiesProxy::builder(connection).destination(SERVICE)?.path(path.to_string())?.build().await?)
}

/// The laptop battery (for its health: the display device has no capacity).
async fn battery_path(connection: &zbus::Connection) -> Option<OwnedObjectPath> {
    let reply = connection
        .call_method(Some(SERVICE), "/org/freedesktop/UPower", Some(SERVICE), "EnumerateDevices", &())
        .await
        .ok()?;
    let paths: Vec<OwnedObjectPath> = reply.body().deserialize().ok()?;
    for path in paths {
        let Ok(proxy) = properties(connection, path.as_str()).await else { continue };
        let Ok(all) = proxy.get_all(InterfaceName::from_static_str_unchecked(DEVICE)).await else { continue };
        if props::u32(&all, "Type") == Some(BATTERY) && props::bool(&all, "PowerSupply") == Some(true) {
            return Some(path);
        }
    }
    None
}

pub fn parse(display: &Props, health: Option<f64>) -> Option<BatteryState> {
    if props::bool(display, "IsPresent") != Some(true) || props::u32(display, "Type") != Some(BATTERY) {
        return None;
    }
    Some(BatteryState {
        percent: props::f64(display, "Percentage").unwrap_or(0.0),
        state: ChargeState::from_upower(props::u32(display, "State").unwrap_or(0)),
        time_to_empty: props::u64(display, "TimeToEmpty").unwrap_or(0),
        time_to_full: props::u64(display, "TimeToFull").unwrap_or(0),
        rate: props::f64(display, "EnergyRate").unwrap_or(0.0),
        health: health.filter(|h| *h > 0.0),
    })
}

pub async fn run(connection: zbus::Connection, events: channel::Sender<ServiceEvent>) -> anyhow::Result<()> {
    let iface = InterfaceName::from_static_str_unchecked(DEVICE);
    let display = properties(&connection, DISPLAY).await?;
    let battery = match battery_path(&connection).await {
        Some(path) => Some(properties(&connection, path.as_str()).await?),
        None => None,
    };
    let mut changes = display.receive_properties_changed().await?;
    loop {
        let all = display.get_all(iface.clone()).await.context("reading the battery")?;
        let health = match &battery {
            Some(proxy) => proxy.get_all(iface.clone()).await.ok().and_then(|p| props::f64(&p, "Capacity")),
            None => None,
        };
        if let Some(state) = parse(&all, health) {
            events.send(ServiceEvent::Battery(state)).context("lebedia is gone")?;
        }
        changes.next().await.context("UPower went away")?;
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{OwnedValue, Value};

    use super::*;

    #[test]
    fn display_device() {
        let mut display = Props::new();
        let mut put = |k: &str, v: Value<'static>| {
            display.insert(k.to_string(), OwnedValue::try_from(v).unwrap());
        };
        put("IsPresent", Value::Bool(true));
        put("Type", Value::U32(2));
        put("Percentage", Value::F64(73.0));
        put("State", Value::U32(2));
        put("TimeToEmpty", Value::I64(45_833));
        put("TimeToFull", Value::I64(0));
        put("EnergyRate", Value::F64(4.554));
        let state = parse(&display, Some(98.9)).unwrap();
        assert_eq!((state.percent, state.state, state.time_to_empty), (73.0, ChargeState::Discharging, 45_833));
        assert_eq!(state.health, Some(98.9));
        display.insert("Type".into(), OwnedValue::try_from(Value::U32(1)).unwrap());
        assert!(parse(&display, None).is_none(), "a line-power display device means no battery");
    }
}
