//! The tray (StatusNotifierItem): apps such as Bitwarden or Tailscale register an icon with the
//! watcher (`org.kde.StatusNotifierWatcher`, which lebedia runs unless another program does),
//! and lebedia, the host, reads each icon, follows its changes, and passes clicks and menu
//! (com.canonical.dbusmenu) choices back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::names::WellKnownName;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use super::ServiceEvent;
use super::state::{TrayItem, TrayMenu, TrayMenuItem, TrayPixmap};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
/// Icon pixmaps are taken at this size, or the nearest above it.
const PIXMAP_SIZE: i32 = 48;

#[derive(Debug, Clone, PartialEq)]
pub enum TrayCmd {
    /// A click (at the pointer, global logical).
    Activate { key: String, x: i32, y: i32 },
    SecondaryActivate { key: String, x: i32, y: i32 },
    /// The app's own context menu (items without a dbusmenu).
    ContextMenu { key: String, x: i32, y: i32 },
    /// Reads the item's menu: answered with `ServiceEvent::TrayMenu`.
    OpenMenu { key: String },
    /// An entry of its menu was chosen.
    MenuClicked { key: String, id: i32 },
}

/// The bus name and object path an item was registered as (`:1.42` + `/StatusNotifierItem`,
/// a name alone, a name with a path, or a path alone from its sender).
pub fn item_address(arg: &str, sender: Option<&str>) -> Option<(String, String)> {
    if arg.starts_with('/') {
        return Some((sender?.to_string(), arg.to_string()));
    }
    match arg.find('/') {
        Some(i) => Some((arg[..i].to_string(), arg[i..].to_string())),
        None if !arg.is_empty() => Some((arg.to_string(), "/StatusNotifierItem".to_string())),
        None => None,
    }
}

/// The pixmap nearest `PIXMAP_SIZE` (the smallest above it, else the largest), from network
/// byte order ARGB to cairo's premultiplied ARGB32.
pub fn pixmap(icons: &[(i32, i32, Vec<u8>)]) -> Option<TrayPixmap> {
    let usable = icons.iter().filter(|(w, h, data)| *w > 0 && *h > 0 && data.len() >= (*w * *h * 4) as usize);
    let (w, h, data) = usable
        .clone()
        .filter(|(w, _, _)| *w >= PIXMAP_SIZE)
        .min_by_key(|(w, _, _)| *w)
        .or_else(|| usable.max_by_key(|(w, _, _)| *w))?;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for px in data.chunks_exact(4).take((w * h) as usize) {
        let [a, r, g, b] = [px[0], px[1], px[2], px[3]];
        let pre = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        out.extend_from_slice(&[pre(b), pre(g), pre(r), a]);
    }
    Some(TrayPixmap { width: *w as u32, height: *h as u32, data: out })
}

/// A dbusmenu layout node, `(ia{sv}av)`: the entry and its children.
pub fn menu_item(value: &Value<'_>) -> Option<TrayMenuItem> {
    let value = match value {
        Value::Value(inner) => inner.as_ref(),
        other => other,
    };
    let Value::Structure(s) = value else { return None };
    let fields = s.fields();
    let Value::I32(id) = fields.first()? else { return None };
    let props: HashMap<String, Value<'_>> = match fields.get(1)? {
        Value::Dict(dict) => dict
            .iter()
            .filter_map(|(k, v)| {
                let Value::Str(k) = k else { return None };
                let v = match v {
                    Value::Value(inner) => inner.as_ref().try_clone().ok()?,
                    other => other.try_clone().ok()?,
                };
                Some((k.to_string(), v))
            })
            .collect(),
        _ => HashMap::new(),
    };
    let text = |k: &str| match props.get(k) {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    };
    let flag = |k: &str, default: bool| match props.get(k) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    };
    if !flag("visible", true) {
        return None;
    }
    let toggle = text("toggle-type").filter(|t| !t.is_empty()).map(|_| matches!(props.get("toggle-state"), Some(Value::I32(1))));
    let children = match fields.get(2) {
        Some(Value::Array(array)) => array.iter().filter_map(menu_item).collect(),
        _ => Vec::new(),
    };
    Some(TrayMenuItem {
        id: *id,
        // `_` marks the mnemonic; `__` is an underscore.
        label: text("label").unwrap_or_default().replace("__", "\u{0}").replace('_', "").replace('\u{0}', "_"),
        enabled: flag("enabled", true),
        separator: text("type").as_deref() == Some("separator"),
        toggle,
        children,
    })
}

/// The watcher apps register with, when lebedia runs it.
struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
    found: async_channel::Sender<Change>,
}

/// Items coming and going.
enum Change {
    Added(String, String),
    Gone(String),
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let sender = header.sender().map(|s| s.to_string());
        let Some((bus, path)) = item_address(service, sender.as_deref()) else { return };
        let key = format!("{bus}{path}");
        {
            let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            if items.contains(&key) {
                return;
            }
            items.push(key.clone());
        }
        let _ = Self::status_notifier_item_registered(&emitter, &key).await;
        let _ = self.found.send(Change::Added(bus, path)).await;
    }

    fn register_status_notifier_host(&self, _service: &str) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(emitter: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(emitter: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// An item's properties as a `TrayItem`.
async fn read_item(session: &zbus::Connection, bus: &str, path: &str) -> anyhow::Result<TrayItem> {
    let props = zbus::fdo::PropertiesProxy::builder(session).destination(bus.to_string())?.path(path.to_string())?.build().await?;
    let all = props.get_all(zbus::names::InterfaceName::try_from(ITEM)?).await?;
    let text = |k: &str| all.get(k).and_then(|v| String::try_from(v.clone()).ok()).filter(|s| !s.is_empty());
    let flag = |k: &str| all.get(k).and_then(|v| bool::try_from(v.clone()).ok()).unwrap_or(false);
    let status = text("Status").unwrap_or_default();
    let attention = status == "NeedsAttention";
    let pixmaps = |k: &str| all.get(k).and_then(|v| Vec::<(i32, i32, Vec<u8>)>::try_from(v.clone()).ok()).unwrap_or_default();
    let (icon_name, pixels) = if attention && (text("AttentionIconName").is_some() || !pixmaps("AttentionIconPixmap").is_empty()) {
        (text("AttentionIconName"), pixmaps("AttentionIconPixmap"))
    } else {
        (text("IconName"), pixmaps("IconPixmap"))
    };
    // ToolTip: (icon name, icon pixmaps, title, description).
    let tooltip = all
        .get("ToolTip")
        .and_then(|v| <(String, Vec<(i32, i32, Vec<u8>)>, String, String)>::try_from(v.clone()).ok())
        .map(|(_, _, title, body)| if body.is_empty() { title } else { format!("{title}: {body}") })
        .filter(|t| !t.is_empty());
    let menu = all.get("Menu").and_then(|v| zbus::zvariant::OwnedObjectPath::try_from(v.clone()).ok());
    let title = text("Title").or_else(|| text("Id")).unwrap_or_default();
    Ok(TrayItem {
        key: format!("{bus}{path}"),
        id: text("Id").unwrap_or_default(),
        tooltip: tooltip.unwrap_or_else(|| title.clone()),
        title,
        icon_name,
        icon_theme_path: text("IconThemePath"),
        pixmap: pixmap(&pixels),
        attention,
        has_menu: menu.as_ref().is_some_and(|m| m.as_str() != "/"),
        item_is_menu: flag("ItemIsMenu"),
    })
    .map(|item| if status == "Passive" { TrayItem { key: item.key, ..TrayItem::default() } } else { item })
}

/// What lebedia knows of the items, and the tasks following each.
#[derive(Default)]
struct Host {
    /// In the order they came; a passive one has an empty `id` and no icon.
    items: Vec<TrayItem>,
    menus: HashMap<String, String>,
}

impl Host {
    fn shown(&self) -> Vec<TrayItem> {
        self.items.iter().filter(|i| i.icon_name.is_some() || i.pixmap.is_some() || !i.title.is_empty()).cloned().collect()
    }
}

/// Splits a key back into its bus name and path.
fn split_key(key: &str) -> Option<(&str, &str)> {
    key.find('/').map(|i| (&key[..i], &key[i..]))
}

pub async fn run(
    session: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<TrayCmd>,
    spawner: Rc<async_executor::LocalExecutor<'static>>,
) -> anyhow::Result<()> {
    let (found_tx, found) = async_channel::unbounded::<Change>();
    let items = Arc::new(Mutex::new(Vec::new()));
    let server = session.object_server();
    let _ = server.remove::<Watcher, _>(WATCHER_PATH).await;
    server.at(WATCHER_PATH, Watcher { items: items.clone(), found: found_tx.clone() }).await?;
    let dbus = DBusProxy::new(&session).await?;
    let name = WellKnownName::try_from(WATCHER)?;
    let ours = matches!(dbus.request_name(name.clone(), RequestNameFlags::DoNotQueue.into()).await?, RequestNameReply::PrimaryOwner);
    if ours {
        tracing::info!("tray: watching for icons");
        let iface = server.interface::<_, Watcher>(WATCHER_PATH).await?;
        let _ = Watcher::status_notifier_host_registered(iface.signal_emitter()).await;
    } else {
        // Another watcher runs: be its host.
        tracing::info!("tray: showing the icons of the running watcher");
        let _ = server.remove::<Watcher, _>(WATCHER_PATH).await;
        let watcher = zbus::Proxy::new(&session, WATCHER, WATCHER_PATH, WATCHER).await?;
        let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
        let _ = dbus.request_name(WellKnownName::try_from(host.as_str())?, RequestNameFlags::DoNotQueue.into()).await;
        let _ = watcher.call_method("RegisterStatusNotifierHost", &(host.as_str(),)).await;
        let registered: Vec<String> = watcher.get_property("RegisteredStatusNotifierItems").await.unwrap_or_default();
        for key in registered {
            if let Some((bus, path)) = item_address(&key, None) {
                let _ = found_tx.send(Change::Added(bus, path)).await;
            }
        }
        let mut added = watcher.receive_signal("StatusNotifierItemRegistered").await?;
        let mut removed = watcher.receive_signal("StatusNotifierItemUnregistered").await?;
        let found_tx = found_tx.clone();
        spawner
            .spawn(async move {
                loop {
                    let next = async { added.next().await.map(|m| (true, m)) }.or(async { removed.next().await.map(|m| (false, m)) }).await;
                    let Some((add, message)) = next else { return };
                    let Ok(key) = message.body().deserialize::<String>() else { continue };
                    let change = match (add, item_address(&key, None)) {
                        (true, Some((bus, path))) => Change::Added(bus, path),
                        (false, Some((bus, path))) => Change::Gone(format!("{bus}{path}")),
                        _ => continue,
                    };
                    if found_tx.send(change).await.is_err() {
                        return;
                    }
                }
            })
            .detach();
    }

    // Items go away with their bus name.
    let mut owners = dbus.receive_name_owner_changed().await?;
    let host = Rc::new(RefCell::new(Host::default()));
    let mut followers: HashMap<String, async_executor::Task<()>> = HashMap::new();
    let (changed_tx, changed) = async_channel::unbounded::<TrayItem>();
    enum Next {
        Found(Option<Change>),
        Changed(Option<TrayItem>),
        Owner(Option<zbus::fdo::NameOwnerChanged>),
        Request(Option<TrayCmd>),
    }
    loop {
        let next = async { Next::Found(found.recv().await.ok()) }
            .or(async { Next::Changed(changed.recv().await.ok()) })
            .or(async { Next::Owner(owners.next().await) })
            .or(async { Next::Request(requests.recv().await.ok()) })
            .await;
        match next {
            Next::Found(None) | Next::Changed(None) | Next::Request(None) => return Ok(()),
            Next::Owner(None) => anyhow::bail!("name changes stopped"),
            Next::Found(Some(Change::Added(bus, path))) => {
                let key = format!("{bus}{path}");
                if followers.contains_key(&key) {
                    continue;
                }
                // Follow it: read it, and again whenever it says something changed.
                let (session, changed_tx) = (session.clone(), changed_tx.clone());
                let follower = spawner.spawn(async move {
                    let Ok(proxy) = zbus::Proxy::new(&session, bus.clone(), path.clone(), ITEM).await else { return };
                    let Ok(mut signals) = proxy.receive_all_signals().await else { return };
                    loop {
                        match read_item(&session, &bus, &path).await {
                            Ok(item) => {
                                if changed_tx.send(item).await.is_err() {
                                    return;
                                }
                            }
                            Err(err) => tracing::debug!("tray: {bus}{path}: {err}"),
                        }
                        if signals.next().await.is_none() {
                            return;
                        }
                    }
                });
                followers.insert(key, follower);
            }
            Next::Found(Some(Change::Gone(key))) => {
                followers.remove(&key);
                host.borrow_mut().items.retain(|i| i.key != key);
                events.send(ServiceEvent::Tray(host.borrow().shown()))?;
            }
            Next::Changed(Some(item)) => {
                let mut h = host.borrow_mut();
                if let Some((bus, path)) = split_key(&item.key) {
                    // Remember where its menu is.
                    if let Ok(props) = zbus::fdo::PropertiesProxy::builder(&session).destination(bus.to_string())?.path(path.to_string())?.build().await
                        && let Ok(menu) = props.get(zbus::names::InterfaceName::try_from(ITEM)?, "Menu").await
                        && let Ok(menu) = zbus::zvariant::OwnedObjectPath::try_from(menu)
                    {
                        h.menus.insert(item.key.clone(), menu.to_string());
                    }
                }
                match h.items.iter_mut().find(|i| i.key == item.key) {
                    Some(old) => *old = item,
                    None => h.items.push(item),
                }
                events.send(ServiceEvent::Tray(h.shown()))?;
            }
            Next::Owner(Some(change)) => {
                let Ok(args) = change.args() else { continue };
                if args.new_owner().is_some() {
                    continue;
                }
                let gone = args.name().to_string();
                let keys: Vec<String> = followers.keys().filter(|k| split_key(k).is_some_and(|(bus, _)| bus == gone)).cloned().collect();
                if keys.is_empty() {
                    continue;
                }
                let iface = if ours { server.interface::<_, Watcher>(WATCHER_PATH).await.ok() } else { None };
                for key in keys {
                    followers.remove(&key);
                    host.borrow_mut().items.retain(|i| i.key != key);
                    items.lock().unwrap_or_else(|e| e.into_inner()).retain(|k| *k != key);
                    if let Some(iface) = &iface {
                        let _ = Watcher::status_notifier_item_unregistered(iface.signal_emitter(), &key).await;
                    }
                }
                events.send(ServiceEvent::Tray(host.borrow().shown()))?;
            }
            Next::Request(Some(cmd)) => {
                if let Err(err) = request(&session, &host, &events, cmd).await {
                    tracing::debug!("tray: {err}");
                }
            }
        }
    }
}

/// Passes a click or a menu choice on to the item.
async fn request(session: &zbus::Connection, host: &Rc<RefCell<Host>>, events: &channel::Sender<ServiceEvent>, cmd: TrayCmd) -> anyhow::Result<()> {
    let item = |key: &str| -> anyhow::Result<(String, String)> {
        let (bus, path) = split_key(key).ok_or_else(|| anyhow::anyhow!("no such item {key}"))?;
        Ok((bus.to_string(), path.to_string()))
    };
    let menu_of = |key: &str| host.borrow().menus.get(key).cloned();
    let (key, method, x, y) = match cmd {
        TrayCmd::Activate { key, x, y } => (key, "Activate", x, y),
        TrayCmd::SecondaryActivate { key, x, y } => (key, "SecondaryActivate", x, y),
        TrayCmd::ContextMenu { key, x, y } => (key, "ContextMenu", x, y),
        TrayCmd::OpenMenu { key } => return open_menu(session, events, &key, item(&key)?.0, menu_of(&key)).await,
        TrayCmd::MenuClicked { key, id } => {
            let (bus, _) = item(&key)?;
            let path = menu_of(&key).ok_or_else(|| anyhow::anyhow!("{key} has no menu"))?;
            let menu = zbus::Proxy::new(session, bus, path, MENU).await?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
            menu.call_method("Event", &(id, "clicked", Value::from(""), now)).await?;
            return Ok(());
        }
    };
    let (bus, path) = item(&key)?;
    let proxy = zbus::Proxy::new(session, bus, path, ITEM).await?;
    proxy.call_method(method, &(x, y)).await?;
    Ok(())
}

/// Reads an item's menu and hands it to lebedia.
async fn open_menu(session: &zbus::Connection, events: &channel::Sender<ServiceEvent>, key: &str, bus: String, path: Option<String>) -> anyhow::Result<()> {
    let path = path.ok_or_else(|| anyhow::anyhow!("{key} has no menu"))?;
    let menu = zbus::Proxy::new(session, bus, path, MENU).await?;
    let _ = menu.call_method("AboutToShow", &(0i32,)).await;
    let reply = menu.call_method("GetLayout", &(0i32, -1i32, Vec::<&str>::new())).await?;
    let (_, (_, _, children)): (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)) = reply.body().deserialize()?;
    let items = children.iter().filter_map(|child| menu_item(child)).collect();
    events.send(ServiceEvent::TrayMenu(TrayMenu { key: key.to_string(), items }))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrations_name_a_bus_and_a_path() {
        assert_eq!(item_address(":1.42", None), Some((":1.42".into(), "/StatusNotifierItem".into())));
        assert_eq!(item_address("/org/ayatana/NotificationItem/x", Some(":1.7")), Some((":1.7".into(), "/org/ayatana/NotificationItem/x".into())));
        assert_eq!(item_address("org.kde.StatusNotifierItem-12-1/StatusNotifierItem", None), Some(("org.kde.StatusNotifierItem-12-1".into(), "/StatusNotifierItem".into())));
        assert_eq!(item_address("/path", None), None);
    }

    #[test]
    fn pixmaps_become_premultiplied_argb32() {
        // 2×1: opaque red, half-transparent white; and a bigger one that's preferred.
        let small = (2, 1, vec![255, 255, 0, 0, 128, 255, 255, 255]);
        let big = (48, 48, vec![255u8; 48 * 48 * 4]);
        let p = pixmap(&[small.clone()]).unwrap();
        assert_eq!((p.width, p.height), (2, 1));
        assert_eq!(p.data, vec![0, 0, 255, 255, 128, 128, 128, 128]);
        assert_eq!(pixmap(&[small, big]).unwrap().width, 48);
        assert!(pixmap(&[(4, 4, vec![0; 3])]).is_none(), "too short");
    }
}
