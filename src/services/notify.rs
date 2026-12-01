//! The desktop notification server (`org.freedesktop.Notifications`, spec 1.2) on the session
//! bus. Notifications go to oppas whole; oppas says when one was clicked or went away, and
//! the server signals the app.
//!
//! The name is never taken from another server (noctalia, mako, …) holding it: oppas queues
//! for it and gets it when that one exits, or on `TakeOver` if that one allows replacement.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::names::{BusName, WellKnownName};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use super::ServiceEvent;
use super::state::{Notification, NotifyImage, NotifyOwner, Urgency};
use crate::secret::Secret;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Pictures are kept this small (drawn at 40 px at most).
const IMAGE_MAX: usize = 96;

/// Why a notification went away, numbered as the spec does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Expired = 1,
    Dismissed = 2,
    /// The app took it back (`CloseNotification`).
    Closed = 3,
    /// Anything else: another one with its tag took its place.
    Undefined = 4,
}

/// The ids handed out and not closed yet. One book for every run of the server, so a restart
/// neither hands out ids again nor forgets which are still open.
#[derive(Debug, Default)]
pub struct Ids {
    next: u32,
    open: HashSet<u32>,
}

impl Ids {
    /// Fresh ids from `first` on (past the saved history's).
    pub fn starting_at(first: u32) -> Ids {
        Ids { next: first.max(1), open: HashSet::new() }
    }

    /// The id for a notification: `replaces` while that one is still open, else a fresh one.
    pub fn assign(&mut self, replaces: u32) -> u32 {
        if replaces != 0 && self.open.contains(&replaces) {
            return replaces;
        }
        let id = self.next.max(1);
        self.next = id.wrapping_add(1).max(1);
        self.open.insert(id);
        id
    }

    /// Closes `id`: whether it was open (only then does its app hear about it).
    pub fn close(&mut self, id: u32) -> bool {
        self.open.remove(&id)
    }
}

pub type SharedIds = Arc<Mutex<Ids>>;

#[derive(Debug, Clone, PartialEq)]
pub enum NotifyCmd {
    /// An action was picked ("default": the notification itself), with a token the app may use
    /// to bring its window up.
    Invoke { id: u32, action: String, token: Option<String> },
    /// It went away, for `reason`; the app hears it once.
    Closed { id: u32, reason: CloseReason },
    /// An answer typed in place ("inline-reply").
    Reply { id: u32, text: Secret },
    /// Takes the name from the server holding it, if that one allows it.
    TakeOver,
}

/// The body without its markup: tags dropped (line breaks kept), entities decoded.
pub fn plain(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(i) = rest.find(['<', '&']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else { break };
            let tag = rest[1..end].trim().trim_start_matches('/').to_ascii_lowercase();
            if tag.starts_with("br") || tag == "p" {
                out.push('\n');
            }
            rest = &rest[end + 1..];
            continue;
        }
        let entity = rest.find(';').filter(|&end| end <= 10).map(|end| (&rest[1..end], end));
        let decoded = entity.and_then(|(name, end)| {
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
                n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// RGB(A) rows shrunk to fit `IMAGE_MAX`, as cairo's premultiplied ARGB32.
pub fn pixels(width: i32, height: i32, stride: i32, channels: i32, data: &[u8]) -> Option<NotifyImage> {
    let (w, h, stride, ch) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?, usize::try_from(stride).ok()?, usize::try_from(channels).ok()?);
    if w == 0 || h == 0 || !(3..=4).contains(&ch) || stride < w * ch || data.len() < stride * (h - 1) + w * ch {
        return None;
    }
    let scale = (IMAGE_MAX as f64 / w.max(h) as f64).min(1.0);
    let ow = ((w as f64 * scale).round() as usize).max(1);
    let oh = ((h as f64 * scale).round() as usize).max(1);
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        let (y0, y1) = (y * h / oh, ((y + 1) * h / oh).max(y * h / oh + 1));
        for x in 0..ow {
            let (x0, x1) = (x * w / ow, ((x + 1) * w / ow).max(x * w / ow + 1));
            // The average of the source pixels this one covers, premultiplied.
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = sy * stride + sx * ch;
                    let a = if ch == 4 { u32::from(data[p + 3]) } else { 255 };
                    for (c, total) in sum.iter_mut().take(3).enumerate() {
                        *total += u32::from(data[p + c]) * a / 255;
                    }
                    sum[3] += a;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * ow + x) * 4;
            // Little-endian ARGB32 is B, G, R, A in memory.
            out[o] = (sum[2] / n) as u8;
            out[o + 1] = (sum[1] / n) as u8;
            out[o + 2] = (sum[0] / n) as u8;
            out[o + 3] = (sum[3] / n) as u8;
        }
    }
    Some(NotifyImage::Pixels { width: ow as u32, height: oh as u32, data: out })
}

/// `image-data` (iiibiiay: width, height, rowstride, has alpha, bits, channels, bytes).
fn image_data(value: &Value<'_>) -> Option<NotifyImage> {
    let Value::Structure(s) = value else { return None };
    let fields = s.fields();
    let int = |i: usize| match fields.get(i)? {
        Value::I32(v) => Some(*v),
        _ => None,
    };
    let data: Vec<u8> = match fields.get(6)? {
        Value::Array(array) => array.iter().filter_map(|v| if let Value::U8(b) = v { Some(*b) } else { None }).collect(),
        _ => return None,
    };
    pixels(int(0)?, int(1)?, int(2)?, int(5)?, &data)
}

fn truncate(text: String, max: usize) -> String {
    if text.chars().count() <= max { text } else { text.chars().take(max).collect() }
}

/// A notification from `Notify`'s arguments.
#[allow(clippy::too_many_arguments)]
fn parse(
    id: u32,
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: &HashMap<String, OwnedValue>,
    expire_timeout: i32,
) -> Notification {
    let hint = |key: &str| hints.get(key).map(|v| &**v);
    let string = |key: &str| match hint(key) {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    let flag = |key: &str| matches!(hint(key), Some(Value::Bool(true)));
    let urgency = match hint("urgency") {
        Some(Value::U8(0)) => Urgency::Low,
        Some(Value::U8(2)) => Urgency::Critical,
        _ => Urgency::Normal,
    };
    let image = ["image-data", "image_data", "icon_data"]
        .iter()
        .find_map(|key| hint(key).and_then(image_data))
        .or_else(|| string("image-path").or_else(|| string("image_path")).map(NotifyImage::Path));
    let value = match hint("value") {
        Some(Value::I32(v)) => Some((*v).clamp(0, 100) as u8),
        Some(Value::U32(v)) => Some((*v).min(100) as u8),
        _ => None,
    };
    Notification {
        id,
        app_name: truncate(app_name, 64),
        app_icon: truncate(app_icon, 512),
        summary: truncate(plain(&summary), 256),
        body: truncate(plain(&body), 2048),
        actions: actions.as_chunks::<2>().0.iter().take(8).map(|[key, label]| (key.clone(), truncate(label.clone(), 40))).collect(),
        urgency,
        expire_timeout,
        image,
        desktop_entry: string("desktop-entry"),
        display_name: string("x-kde-display-appname").map(|t| truncate(t, 64)),
        origin: string("x-kde-origin-name").map(|t| truncate(t, 128)),
        category: string("category"),
        transient: flag("transient"),
        resident: flag("resident"),
        stack_tag: string("x-canonical-private-synchronous").or_else(|| string("x-dunst-stack-tag")).or_else(|| string("synchronous")),
        value,
        received: chrono::Local::now().timestamp(),
        sound_file: string("sound-file"),
        sound_name: string("sound-name"),
        suppress_sound: flag("suppress-sound"),
        reply_placeholder: string("x-kde-reply-placeholder-text").map(|t| truncate(t, 80)),
        reply_submit: string("x-kde-reply-submit-button-text").map(|t| truncate(t, 24)),
        mode: Default::default(),
        plugin: None,
        action_colors: Default::default(),
        requested_mode: None,
    }
}

struct Server {
    ids: SharedIds,
    events: channel::Sender<ServiceEvent>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["actions", "body", "body-markup", "icon-static", "inline-reply", "persistence", "sound"]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = self.ids.lock().map(|mut ids| ids.assign(replaces_id)).unwrap_or(replaces_id.max(1));
        let notification = parse(id, app_name, app_icon, summary, body, actions, &hints, expire_timeout);
        let _ = self.events.send(ServiceEvent::Notified(Box::new(notification)));
        id
    }

    /// An app takes its notification back; one that's gone already gets an empty error, as the
    /// spec says, and no second signal.
    async fn close_notification(&self, id: u32, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> zbus::fdo::Result<()> {
        if !self.ids.lock().is_ok_and(|mut ids| ids.close(id)) {
            return Err(zbus::fdo::Error::Failed(String::new()));
        }
        let _ = self.events.send(ServiceEvent::NotificationGone(id));
        Self::notification_closed(&emitter, id, CloseReason::Closed as u32).await?;
        Ok(())
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        ("oppas".into(), "oppas".into(), env!("CARGO_PKG_VERSION").into(), "1.2".into())
    }

    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activation_token(emitter: &SignalEmitter<'_>, id: u32, activation_token: &str) -> zbus::Result<()>;

    /// KDE's extension for answers typed in place.
    #[zbus(signal)]
    async fn notification_replied(emitter: &SignalEmitter<'_>, id: u32, text: &str) -> zbus::Result<()>;
}

/// Who holds the name now: us, or which program.
async fn owner(session: &zbus::Connection, dbus: &DBusProxy<'_>) -> NotifyOwner {
    let name = BusName::try_from(NAME).expect("a valid bus name");
    let holder = dbus.get_name_owner(name).await.ok();
    let owned = match (&holder, session.unique_name()) {
        (Some(holder), Some(me)) => holder.as_str() == me.as_str(),
        _ => false,
    };
    let mut other = None;
    if let (false, Some(holder)) = (owned, holder) {
        let pid = dbus.get_connection_unix_process_id(BusName::from(holder.clone())).await.ok();
        other = Some(
            pid.and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
                .map(|comm| comm.trim().to_string())
                .unwrap_or_else(|| holder.to_string()),
        );
    }
    NotifyOwner { running: true, owned, other }
}

pub async fn run(
    session: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<NotifyCmd>,
    take_over: bool,
    ids: SharedIds,
) -> anyhow::Result<()> {
    let server = session.object_server();
    let _ = server.remove::<Server, _>(PATH).await;
    // Ids go on from the saved history's (and from the last run's), so new notifications never
    // take restored or live ones' ids.
    server.at(PATH, Server { ids: ids.clone(), events: events.clone() }).await?;
    let iface = server.interface::<_, Server>(PATH).await?;
    let dbus = DBusProxy::new(&session).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, NAME)]).await?;
    let polite = RequestNameFlags::AllowReplacement.into();
    let pushy = RequestNameFlags::AllowReplacement | RequestNameFlags::ReplaceExisting;
    // Asked of the bus directly: zbus answers a second request from its own books ("in the
    // queue") without asking again, which would make taking over impossible.
    let name = WellKnownName::try_from(NAME)?;
    // Queued unless taking over: whoever holds the name keeps it until it leaves.
    dbus.request_name(name.clone(), if take_over { pushy } else { polite }).await?;
    events.send(ServiceEvent::NotifyOwner(owner(&session, &dbus).await))?;

    enum Next {
        Owner,
        Request(Option<NotifyCmd>),
    }
    loop {
        let changed = async {
            owners.next().await;
            Next::Owner
        };
        let request = async { Next::Request(requests.recv().await.ok()) };
        match changed.or(request).await {
            Next::Owner => events.send(ServiceEvent::NotifyOwner(owner(&session, &dbus).await))?,
            Next::Request(None) => return Ok(()),
            Next::Request(Some(NotifyCmd::Invoke { id, action, token })) => {
                let emitter = iface.signal_emitter();
                if let Some(token) = token {
                    let _ = Server::activation_token(emitter, id, &token).await;
                }
                let _ = Server::action_invoked(emitter, id, &action).await;
            }
            Next::Request(Some(NotifyCmd::Closed { id, reason })) => {
                if ids.lock().is_ok_and(|mut ids| ids.close(id)) {
                    let _ = Server::notification_closed(iface.signal_emitter(), id, reason as u32).await;
                }
            }
            Next::Request(Some(NotifyCmd::Reply { id, text })) => {
                let _ = Server::notification_replied(iface.signal_emitter(), id, text.expose()).await;
            }
            Next::Request(Some(NotifyCmd::TakeOver)) => {
                if let Err(err) = dbus.request_name(name.clone(), pushy).await {
                    tracing::warn!("notifications: taking over failed: {err}");
                }
                events.send(ServiceEvent::NotifyOwner(owner(&session, &dbus).await))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_comes_out_plain() {
        assert_eq!(plain("<b>Bold</b> &amp; <i>it</i>"), "Bold & it");
        assert_eq!(plain("one<br/>two"), "one\ntwo");
        assert_eq!(plain("a &lt; b &#39;q&#x27; &bogus; &"), "a < b 'q' &bogus; &");
        assert_eq!(plain("<a href=\"https://x\">link</a>"), "link");
        assert_eq!(plain("a <b unclosed"), "a <b unclosed", "a lone < is text");
    }

    #[test]
    fn pixels_shrink_and_premultiply() {
        // 2×1, RGBA: opaque red, then half-transparent white.
        let image = pixels(2, 1, 8, 4, &[255, 0, 0, 255, 255, 255, 255, 128]).unwrap();
        let NotifyImage::Pixels { width, height, data } = image else { panic!() };
        assert_eq!((width, height), (2, 1));
        assert_eq!(&data[..4], &[0, 0, 255, 255], "B, G, R, A");
        assert_eq!(&data[4..], &[128, 128, 128, 128], "premultiplied");
        let big = vec![10u8; 300 * 200 * 3];
        let NotifyImage::Pixels { width, height, .. } = pixels(300, 200, 900, 3, &big).unwrap() else { panic!() };
        assert_eq!((width, height), (96, 64));
        assert!(pixels(10, 10, 5, 3, &big).is_none(), "a stride shorter than a row");
    }

    #[test]
    fn ids_reuse_only_what_is_open() {
        let mut ids = Ids::starting_at(5);
        assert_eq!(ids.assign(0), 5);
        assert_eq!(ids.assign(0), 6);
        assert_eq!(ids.assign(5), 5, "an open one is replaced in place");
        assert_eq!(ids.assign(4242), 7, "one never handed out gets a fresh id");
        assert!(ids.close(5));
        assert!(!ids.close(5), "closed once");
        assert!(!ids.close(99), "never open");
        assert_eq!(ids.assign(5), 8, "a closed one isn't taken back");
        assert_eq!(Ids::starting_at(0).assign(0), 1, "ids start at 1");
    }

    #[test]
    fn notify_arguments_become_a_notification() {
        let hints: HashMap<String, OwnedValue> = [
            ("urgency".to_string(), OwnedValue::from(2u8)),
            ("desktop-entry".to_string(), OwnedValue::try_from(Value::from("firefox")).unwrap()),
            ("transient".to_string(), OwnedValue::from(true)),
            ("x-kde-display-appname".to_string(), OwnedValue::try_from(Value::from("Firefox Nightly")).unwrap()),
            ("x-kde-origin-name".to_string(), OwnedValue::try_from(Value::from("github.com")).unwrap()),
        ]
        .into_iter()
        .collect();
        let actions = vec!["default".to_string(), "Open".into(), "reply".into(), "Reply".into(), "odd".into()];
        let n = parse(7, "Firefox".into(), "firefox".into(), "Hi".into(), "<b>there</b>".into(), actions, &hints, -1);
        assert_eq!((n.id, n.urgency, n.body.as_str(), n.transient), (7, Urgency::Critical, "there", true));
        assert_eq!(n.desktop_entry.as_deref(), Some("firefox"));
        assert_eq!(n.actions.len(), 2, "the odd one out is dropped");
        assert_eq!(n.buttons().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["reply"]);
        assert_eq!((n.display_name.as_deref(), n.origin.as_deref()), (Some("Firefox Nightly"), Some("github.com")));
        assert_eq!(n.app_title(), "Firefox Nightly");
    }

    #[test]
    fn links_keep_their_text() {
        // `body-hyperlinks` isn't offered, so a link shows as its text.
        assert_eq!(plain("see <a href=\"https://example.com\">the page</a>"), "see the page");
    }
}
