//! The keyboard's backlight, through UPower (its sysfs file is root's): its level and how many
//! there are, followed as it changes (Fn+Space on a ThinkPad changes it in the firmware), and
//! set on request.

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::zvariant::OwnedObjectPath;

use super::ServiceEvent;
use super::state::KbdBacklightState;

const SERVICE: &str = "org.freedesktop.UPower";
const IFACE: &str = "org.freedesktop.UPower.KbdBacklight";
/// The one object older UPowers have (newer ones keep it, but it may stand for nothing).
const LEGACY: &str = "/org/freedesktop/UPower/KbdBacklight";

/// The backlight to use: one UPower lists with a device behind it, else the old single object
/// when it has levels at all.
async fn find(connection: &zbus::Connection) -> Option<OwnedObjectPath> {
    let listed: Vec<OwnedObjectPath> = match connection
        .call_method(Some(SERVICE), "/org/freedesktop/UPower", Some(SERVICE), "EnumerateKbdBacklights", &())
        .await
    {
        Ok(reply) => reply.body().deserialize().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    for path in &listed {
        let Ok(proxy) = zbus::Proxy::new(connection, SERVICE, path.as_str(), IFACE).await else { continue };
        let native: String = proxy.get_property("NativePath").await.unwrap_or_default();
        if !native.is_empty() {
            return Some(path.clone());
        }
    }
    if let Some(path) = listed.into_iter().next() {
        return Some(path);
    }
    let proxy = zbus::Proxy::new(connection, SERVICE, LEGACY, IFACE).await.ok()?;
    let max: i32 = proxy.call("GetMaxBrightness", &()).await.ok()?;
    (max > 0).then(|| OwnedObjectPath::try_from(LEGACY).ok()).flatten()
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<i32>,
) -> anyhow::Result<()> {
    let Some(path) = find(&connection).await else {
        // No backlight: nothing to follow, and requests go nowhere.
        while requests.recv().await.is_ok() {}
        return Ok(());
    };
    let proxy = zbus::Proxy::new(&connection, SERVICE, path.as_str(), IFACE).await?;
    let max: i32 = proxy.call("GetMaxBrightness", &()).await.context("the keyboard backlight's levels")?;
    let level: i32 = proxy.call("GetBrightness", &()).await.context("the keyboard backlight's level")?;
    tracing::info!("keyboard backlight {}: level {level} of {max}", path.as_str());
    events.send(ServiceEvent::KbdBacklight(KbdBacklightState { level, max })).context("oppas is gone")?;
    let mut changed = proxy.receive_signal("BrightnessChanged").await?;
    enum Next {
        Changed(Option<zbus::Message>),
        Request(Option<i32>),
    }
    loop {
        let next = async { Next::Changed(changed.next().await) }.or(async { Next::Request(requests.recv().await.ok()) }).await;
        match next {
            Next::Changed(None) => anyhow::bail!("UPower went away"),
            Next::Request(None) => return Ok(()),
            Next::Changed(Some(message)) => {
                let Ok(level) = message.body().deserialize::<i32>() else { continue };
                events.send(ServiceEvent::KbdBacklight(KbdBacklightState { level, max })).context("oppas is gone")?;
            }
            Next::Request(Some(level)) => {
                let level = level.clamp(0, max);
                if let Err(err) = proxy.call::<_, _, ()>("SetBrightness", &(level,)).await {
                    tracing::warn!("couldn't set the keyboard backlight: {err}");
                    continue;
                }
                // Some drivers don't say when it's set from here.
                events.send(ServiceEvent::KbdBacklight(KbdBacklightState { level, max })).context("oppas is gone")?;
            }
        }
    }
}
