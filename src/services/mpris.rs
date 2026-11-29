//! Media players over MPRIS (session bus): what's playing, controls, and the position (polled
//! once a second while someone looks; MPRIS doesn't signal it).

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::fdo::{DBusProxy, PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::zvariant::{ObjectPath, Value};

use super::props::{self, Props};
use super::state::{PlaybackStatus, PlayerState};
use super::ServiceEvent;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCmd {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    /// Microseconds from the start.
    SetPosition(i64),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaCmd {
    Player { bus: String, cmd: PlayerCmd },
    /// Poll positions (a page shows them) or stop.
    Poll(bool),
    /// Make this player the one the controls act on (handled by lebedia itself).
    Choose(String),
}

fn string_of(value: &Value<'_>) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.to_string()),
        Value::Value(inner) => string_of(inner),
        Value::Array(array) => array.iter().find_map(string_of),
        _ => None,
    }
}

fn i64_of(value: &Value<'_>) -> Option<i64> {
    match value {
        Value::I64(v) => Some(*v),
        Value::U64(v) => i64::try_from(*v).ok(),
        Value::I32(v) => Some(i64::from(*v)),
        Value::U32(v) => Some(i64::from(*v)),
        Value::Value(inner) => i64_of(inner),
        _ => None,
    }
}

/// A player's state from its two property sets.
pub fn parse(bus: &str, root: &Props, player: &Props) -> PlayerState {
    let metadata: HashMap<String, Value<'_>> = match player.get("Metadata").map(|v| &**v) {
        Some(Value::Dict(dict)) => dict
            .iter()
            .filter_map(|(k, v)| match k {
                Value::Str(k) => Some((k.to_string(), v.clone())),
                _ => None,
            })
            .collect(),
        _ => HashMap::new(),
    };
    let meta = |key: &str| metadata.get(key).and_then(string_of);
    PlayerState {
        bus: bus.to_string(),
        identity: props::string(root, "Identity").unwrap_or_else(|| bus.trim_start_matches(PREFIX).to_string()),
        status: match props::string(player, "PlaybackStatus").as_deref() {
            Some("Playing") => PlaybackStatus::Playing,
            Some("Paused") => PlaybackStatus::Paused,
            _ => PlaybackStatus::Stopped,
        },
        title: meta("xesam:title").unwrap_or_default(),
        artist: meta("xesam:artist").unwrap_or_default(),
        album: meta("xesam:album").unwrap_or_default(),
        art_url: meta("mpris:artUrl").unwrap_or_default(),
        track_id: meta("mpris:trackid").unwrap_or_default(),
        length_us: metadata.get("mpris:length").and_then(i64_of).unwrap_or(0),
        position_us: player.get("Position").map(|v| &**v).and_then(i64_of).unwrap_or(0),
        can_next: props::bool(player, "CanGoNext").unwrap_or(false),
        can_previous: props::bool(player, "CanGoPrevious").unwrap_or(false),
        can_seek: props::bool(player, "CanSeek").unwrap_or(false),
        can_control: props::bool(player, "CanControl").unwrap_or(true),
    }
}

async fn read(connection: &zbus::Connection, bus: &str) -> anyhow::Result<PlayerState> {
    let proxy = PropertiesProxy::builder(connection).destination(bus.to_string())?.path(PATH)?.build().await?;
    let root = proxy.get_all(InterfaceName::from_static_str_unchecked(ROOT)).await.unwrap_or_default();
    let player = proxy.get_all(InterfaceName::from_static_str_unchecked(PLAYER)).await?;
    Ok(parse(bus, &root, &player))
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<MediaCmd>,
) -> anyhow::Result<()> {
    let dbus = DBusProxy::new(&connection).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(PATH)?
        .build();
    let mut changes = zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut buses: Vec<String> =
        dbus.list_names().await?.into_iter().map(|n| n.to_string()).filter(|n| n.starts_with(PREFIX)).collect();
    let mut polling = false;

    enum Next {
        Changed,
        Gone,
        Tick,
        Request(Option<MediaCmd>),
    }
    loop {
        let mut players = Vec::new();
        for bus in &buses {
            match read(&connection, bus).await {
                Ok(player) => players.push(player),
                Err(err) => tracing::debug!("mpris {bus}: {err:#}"),
            }
        }
        let playing = players.iter().any(|p| p.status == PlaybackStatus::Playing);
        events.send(ServiceEvent::Players(players)).context("lebedia is gone")?;

        let owner = async {
            match owners.next().await {
                Some(signal) => {
                    if let Ok(args) = signal.args()
                        && args.name().starts_with(PREFIX)
                    {
                        let name = args.name().to_string();
                        buses.retain(|b| *b != name);
                        if args.new_owner().is_some() {
                            buses.push(name);
                        }
                    }
                    Next::Changed
                }
                None => Next::Gone,
            }
        };
        let change = async {
            match changes.next().await {
                Some(_) => {
                    async_io::Timer::after(Duration::from_millis(150)).await;
                    Next::Changed
                }
                None => Next::Gone,
            }
        };
        let tick = async {
            if polling && playing {
                async_io::Timer::after(Duration::from_secs(1)).await;
                Next::Tick
            } else {
                std::future::pending().await
            }
        };
        let request = async { Next::Request(requests.recv().await.ok()) };
        match owner.or(change).or(tick).or(request).await {
            Next::Changed | Next::Tick => {}
            Next::Gone => anyhow::bail!("the session bus went away"),
            Next::Request(None) => return Ok(()),
            Next::Request(Some(MediaCmd::Poll(on))) => polling = on,
            Next::Request(Some(MediaCmd::Choose(_))) => {}
            Next::Request(Some(MediaCmd::Player { bus, cmd })) => {
                let player = zbus::Proxy::new(&connection, bus.clone(), PATH, PLAYER).await?;
                let result = match &cmd {
                    PlayerCmd::PlayPause => player.call_method("PlayPause", &()).await.map(|_| ()),
                    PlayerCmd::Play => player.call_method("Play", &()).await.map(|_| ()),
                    PlayerCmd::Pause => player.call_method("Pause", &()).await.map(|_| ()),
                    PlayerCmd::Next => player.call_method("Next", &()).await.map(|_| ()),
                    PlayerCmd::Previous => player.call_method("Previous", &()).await.map(|_| ()),
                    PlayerCmd::Stop => player.call_method("Stop", &()).await.map(|_| ()),
                    PlayerCmd::SetPosition(us) => {
                        let track = read(&connection, &bus).await.map(|p| p.track_id).unwrap_or_default();
                        match ObjectPath::try_from(track.as_str()) {
                            Ok(track) => player.call_method("SetPosition", &(track, *us)).await.map(|_| ()),
                            Err(_) => Ok(()),
                        }
                    }
                };
                if let Err(err) = result {
                    let _ = events.send(ServiceEvent::Failed { what: format!("{cmd:?}"), error: err.to_string() });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::OwnedValue;

    use super::*;

    #[test]
    fn metadata() {
        let mut meta: HashMap<String, Value<'static>> = HashMap::new();
        meta.insert("xesam:title".into(), Value::from("Song"));
        meta.insert("xesam:artist".into(), Value::from(vec!["Artist".to_string()]));
        meta.insert("mpris:length".into(), Value::I64(225_000_000));
        meta.insert("mpris:artUrl".into(), Value::from("file:///tmp/art.png"));
        let mut player = Props::new();
        player.insert("Metadata".into(), OwnedValue::try_from(Value::from(meta)).unwrap());
        player.insert("PlaybackStatus".into(), OwnedValue::try_from(Value::from("Playing")).unwrap());
        player.insert("Position".into(), OwnedValue::try_from(Value::I64(83_000_000)).unwrap());
        let mut root = Props::new();
        root.insert("Identity".into(), OwnedValue::try_from(Value::from("Chromium")).unwrap());
        let state = parse("org.mpris.MediaPlayer2.chromium.instance1", &root, &player);
        assert_eq!((state.identity.as_str(), state.title.as_str(), state.artist.as_str()), ("Chromium", "Song", "Artist"));
        assert_eq!((state.status, state.length_us, state.position_us), (PlaybackStatus::Playing, 225_000_000, 83_000_000));
        assert_eq!(state.art_url, "file:///tmp/art.png");
    }
}
