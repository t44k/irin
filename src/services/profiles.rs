//! Power profiles (power-profiles-daemon, or tuned's compatible API).

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::fdo::PropertiesProxy;
use zbus::names::InterfaceName;
use zbus::zvariant::Value;

use super::props::{self, Props};
use super::state::ProfilesState;
use super::ServiceEvent;

/// The current name first, then the one older daemons use.
const NAMES: [(&str, &str); 2] = [
    ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles"),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

/// The `Profile` entry of one `a{sv}` in `Profiles`.
fn profile_name(entry: &Value<'_>) -> Option<String> {
    // `aa{sv}` gives dicts; an array of variants wraps each one.
    let entry = match entry {
        Value::Value(inner) => &**inner,
        other => other,
    };
    let Value::Dict(dict) = entry else { return None };
    dict.iter().find_map(|(key, value)| {
        let Value::Str(key) = key else { return None };
        if key.as_str() != "Profile" {
            return None;
        }
        match value {
            Value::Value(inner) => match &**inner {
                Value::Str(name) => Some(name.to_string()),
                _ => None,
            },
            Value::Str(name) => Some(name.to_string()),
            _ => None,
        }
    })
}

pub fn parse(all: &Props) -> ProfilesState {
    let available = match all.get("Profiles").map(|v| &**v) {
        Some(Value::Array(array)) => array.iter().filter_map(profile_name).collect(),
        _ => Vec::new(),
    };
    ProfilesState {
        active: props::string(all, "ActiveProfile").unwrap_or_default(),
        available,
        degraded: props::string(all, "PerformanceDegraded").unwrap_or_default(),
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<String>,
) -> anyhow::Result<()> {
    let mut found = None;
    for (name, path) in NAMES {
        let proxy = PropertiesProxy::builder(&connection).destination(name)?.path(path)?.build().await?;
        let iface = InterfaceName::from_static_str_unchecked(name);
        if let Ok(all) = proxy.get_all(iface.clone()).await {
            found = Some((proxy, iface, all));
            break;
        }
    }
    let (proxy, iface, mut all) = found.context("no power profiles daemon")?;
    let mut changes = proxy.receive_properties_changed().await?;
    loop {
        events.send(ServiceEvent::Profiles(parse(&all))).context("lebedia is gone")?;
        enum Next {
            Changed(bool),
            Request(Option<String>),
        }
        let next = async { Next::Changed(changes.next().await.is_some()) }
            .or(async { Next::Request(requests.recv().await.ok()) })
            .await;
        match next {
            Next::Changed(false) => anyhow::bail!("the daemon went away"),
            Next::Changed(true) => {}
            Next::Request(None) => return Ok(()),
            Next::Request(Some(profile)) => {
                if let Err(err) = proxy.set(iface.clone(), "ActiveProfile", Value::from(profile.as_str())).await {
                    let _ = events.send(ServiceEvent::Failed { what: format!("Switching to {profile}"), error: err.to_string() });
                }
            }
        }
        all = proxy.get_all(iface.clone()).await.context("reading the profiles")?;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::{Array, OwnedValue};

    use super::*;

    #[test]
    fn profiles_from_properties() {
        let entry = |name: &str| {
            let mut map: HashMap<String, Value<'static>> = HashMap::new();
            map.insert("Profile".into(), Value::from(name.to_string()));
            map.insert("Driver".into(), Value::from("multiple".to_string()));
            Value::from(map)
        };
        let mut all = Props::new();
        all.insert("ActiveProfile".into(), OwnedValue::try_from(Value::from("balanced")).unwrap());
        let profiles: Array<'static> = vec![entry("performance"), entry("balanced"), entry("power-saver")].try_into().unwrap();
        all.insert("Profiles".into(), OwnedValue::try_from(Value::Array(profiles)).unwrap());
        let state = parse(&all);
        assert_eq!(state.active, "balanced");
        assert_eq!(state.available, vec!["performance", "balanced", "power-saver"]);
    }
}
