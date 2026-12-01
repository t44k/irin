//! Notifications from external plugins: a `notify` message posts one (or updates it: the
//! plugin's own key names it), `notify-close` takes it back. They go where D-Bus ones go (the
//! pop-ups, the notifications page, the user's modes and rules, do not disturb, sounds, the
//! history), and what happens to them goes back to the plugin as `notification` events: an
//! action picked, an answer typed, the reason it closed.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::services::state::{ButtonColor, Notification, NotifyImage, NotifyMode, ReadHow, Urgency};
use crate::state::Oppas;

/// Plugins' notifications have ids from here up, apart from D-Bus ones (which count up from 1
/// and seed the saved `next_id`).
pub const PLUGIN_IDS: u32 = 0x8000_0000;

const MAX_ACTIONS: usize = 8;
const MAX_LABEL: usize = 40;
const MAX_KEY: usize = 64;

/// A `notify` message.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NotifyMsg {
    /// The plugin's own key: the same key again updates that notification in place.
    pub id: String,
    pub summary: String,
    #[serde(default)]
    pub body: String,
    /// An icon name or a file path.
    #[serde(default)]
    pub icon: Option<String>,
    /// A picture: a file path (or an icon name).
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub urgency: Option<String>,
    /// `mute`, `temporary`, `normal` or `stationary`: asked for, the user's choice comes first.
    #[serde(default)]
    pub mode: Option<String>,
    /// How long its pop-up shows, in milliseconds.
    #[serde(default)]
    pub timeout: Option<u32>,
    /// A progress bar, 0..=100.
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub category: Option<String>,
    /// Where it's about inside the plugin: an account, a host.
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub actions: Vec<ActionMsg>,
    /// The action a click on the notification itself picks.
    #[serde(default)]
    pub default: Option<String>,
    /// A field to type an answer into.
    #[serde(default)]
    pub reply: Option<ReplyMsg>,
    /// Stays after an action was picked.
    #[serde(default)]
    pub resident: bool,
    /// Not kept in the history once it's gone.
    #[serde(default)]
    pub transient: bool,
    /// A sound name or file, or `false` for silence.
    #[serde(default)]
    pub sound: Option<SoundMsg>,
    /// On an update: pop it up again (with its sound), as if new. Updates are quiet otherwise:
    /// the text, the progress bar and the buttons change where it is (a timer counting down).
    #[serde(default)]
    pub alert: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ActionMsg {
    pub id: String,
    pub label: String,
    /// The button's fill: a role (`primary`), `role/alpha` or `#rrggbb`.
    #[serde(default)]
    pub color: Option<String>,
    /// Its text's colour (picked to suit the fill without one).
    #[serde(default)]
    pub text_color: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReplyMsg {
    #[serde(default)]
    pub placeholder: Option<String>,
    /// The send button's label.
    #[serde(default)]
    pub submit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SoundMsg {
    Name(String),
    On(bool),
}

/// What oppas keeps about a live plugin notification to answer it.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginNote {
    pub plugin: String,
    pub key: String,
    /// The plugin's action for a click on the notification itself.
    pub default: Option<String>,
}

fn color(spec: Option<String>, what: &str) -> Result<Option<String>, String> {
    match spec.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(spec) => crate::theme::ColorRef::try_from(spec.clone()).map(|_| Some(spec)).map_err(|err| format!("{what}: {err}")),
        None => Ok(None),
    }
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// `msg` from plugin `plugin` (titled `title`) as a notification (its id still to be given).
pub fn to_notification(plugin: &str, title: &str, msg: NotifyMsg) -> Result<Notification, String> {
    let key = msg.id.trim();
    if key.is_empty() || key.len() > MAX_KEY {
        return Err(format!("`id` must be 1 to {MAX_KEY} characters"));
    }
    let urgency = match msg.urgency.as_deref() {
        None | Some("normal") => Urgency::Normal,
        Some("low") => Urgency::Low,
        Some("critical") => Urgency::Critical,
        Some(other) => return Err(format!("unknown urgency `{other}` (low, normal or critical)")),
    };
    let requested_mode = match msg.mode.as_deref() {
        None => None,
        Some("mute") => Some(NotifyMode::Mute),
        Some("temporary") => Some(NotifyMode::Temporary),
        Some("normal") => Some(NotifyMode::Normal),
        Some("stationary") => Some(NotifyMode::Stationary),
        Some(other) => return Err(format!("unknown mode `{other}` (mute, temporary, normal or stationary)")),
    };
    let mut actions = Vec::new();
    let mut action_colors = std::collections::BTreeMap::new();
    for action in msg.actions.into_iter().take(MAX_ACTIONS) {
        let id = action.id.trim().to_string();
        if id.is_empty() || id.len() > MAX_KEY || matches!(id.as_str(), "default" | "inline-reply") {
            return Err(format!("action id `{id}` can't be used (empty, too long, or reserved)"));
        }
        let fill = color(action.color, &format!("action `{id}` color"))?;
        let text = color(action.text_color, &format!("action `{id}` text_color"))?;
        if let Some(fill) = fill {
            action_colors.insert(id.clone(), ButtonColor { fill, text });
        }
        actions.push((id, clip(&action.label, MAX_LABEL)));
    }
    if msg.default.is_some() {
        actions.push(("default".into(), String::new()));
    }
    let (reply_placeholder, reply_submit) = match msg.reply {
        Some(reply) => {
            actions.push(("inline-reply".into(), clip(reply.submit.as_deref().unwrap_or("Reply"), MAX_LABEL)));
            (reply.placeholder.map(|p| clip(&p, 80)), reply.submit.map(|s| clip(&s, MAX_LABEL)))
        }
        None => (None, None),
    };
    let (sound_name, sound_file, suppress_sound) = match msg.sound {
        Some(SoundMsg::On(false)) => (None, None, true),
        Some(SoundMsg::Name(sound)) if sound.starts_with('/') || sound.starts_with("file://") => (None, Some(sound), false),
        Some(SoundMsg::Name(sound)) => (Some(sound), None, false),
        Some(SoundMsg::On(true)) | None => (None, None, false),
    };
    Ok(Notification {
        app_name: clip(title, 64),
        app_icon: msg.icon.map(|i| crate::paths::expand_home(&i).display().to_string()).unwrap_or_default(),
        summary: clip(&msg.summary, 256),
        body: clip(&msg.body, 2048),
        actions,
        urgency,
        expire_timeout: msg.timeout.map_or(-1, |t| t.min(i32::MAX as u32) as i32),
        image: msg.image.map(|i| NotifyImage::Path(crate::paths::expand_home(&i).display().to_string())),
        origin: msg.origin.map(|o| clip(&o, 64)),
        category: msg.category,
        transient: msg.transient,
        resident: msg.resident,
        value: msg.progress.map(|p| p.clamp(0.0, 100.0).round() as u8),
        sound_file,
        sound_name,
        suppress_sound,
        reply_placeholder,
        reply_submit,
        plugin: Some(plugin.to_string()),
        action_colors,
        requested_mode,
        ..Notification::default()
    })
}

/// The next free id in the plugins' range after `last` (round, skipping ones in `taken`).
pub fn next_plugin_id(last: u32, taken: impl Fn(u32) -> bool) -> u32 {
    let mut id = last;
    loop {
        id = if id < PLUGIN_IDS || id == u32::MAX { PLUGIN_IDS } else { id + 1 };
        if !taken(id) {
            return id;
        }
    }
}

impl Oppas {
    /// A plugin posted (or updated) a notification.
    pub(crate) fn plugin_notify(&mut self, plugin: &str, msg: NotifyMsg) {
        let title = self
            .oppmenu
            .plugin_entries
            .iter()
            .find(|e| e.id == plugin)
            .map(|e| e.title.clone())
            .unwrap_or_else(|| plugin.to_string());
        let key = msg.id.trim().to_string();
        let default = msg.default.clone();
        let alert = msg.alert;
        let mut notification = match to_notification(plugin, &title, msg) {
            Ok(n) => n,
            Err(err) => {
                tracing::warn!("plugin {plugin}: notification `{key}` dropped: {err}");
                return;
            }
        };
        let live = |id: u32| self.services_state.notifications.list.iter().any(|n| n.id == id);
        let existing = self.notify_popups.plugin_notes.iter().find(|(id, note)| note.plugin == plugin && note.key == key && live(**id)).map(|(id, _)| *id);
        let id = existing.unwrap_or_else(|| {
            let notes = &self.notify_popups.plugin_notes;
            next_plugin_id(self.notify_popups.last_plugin_id, |id| notes.contains_key(&id) || live(id))
        });
        self.notify_popups.last_plugin_id = self.notify_popups.last_plugin_id.max(id);
        notification.id = id;
        notification.received = chrono::Local::now().timestamp();
        self.notify_popups.plugin_notes.insert(id, PluginNote { plugin: plugin.to_string(), key, default });
        match existing {
            Some(id) if alert => {
                // As if new: it pops up again, with its sound.
                self.services_state.notifications.list.retain(|n| n.id != id);
                self.notify_popups.list.retain(|p| p.id != id);
                self.notification_arrived(notification);
            }
            Some(_) => self.plugin_notification_update(notification),
            None => self.notification_arrived(notification),
        }
    }

    /// A live plugin notification changed: its text, progress and buttons change in place. It
    /// keeps its pop-up (and that pop-up's clock), its place under the bell and its age; if
    /// the change makes it delivered another way (urgency, mode), it arrives again instead.
    fn plugin_notification_update(&mut self, mut notification: Notification) {
        let config = &self.config;
        let mode = crate::config::notify::delivery(&config.compiled.notify_rules, &config.notifications.app, &notification);
        let list = &mut self.services_state.notifications.list;
        let Some(old) = list.iter_mut().find(|n| n.id == notification.id) else { return };
        if old.mode != mode || old.urgency != notification.urgency {
            return self.notification_arrived(notification);
        }
        notification.mode = mode;
        notification.received = old.received;
        *old = notification;
        self.refresh_menu();
        self.refresh_panel();
    }

    /// A plugin took its notification back.
    pub(crate) fn plugin_notify_close(&mut self, plugin: &str, key: &str) {
        let found = self.notify_popups.plugin_notes.iter().find(|(_, note)| note.plugin == plugin && note.key == key).map(|(id, _)| *id);
        if let Some(id) = found {
            self.retire(id, ReadHow::ClosedByApp);
            self.refresh_menu();
            self.refresh_panel();
        }
    }

    /// Sends a `notification` event about live notification `id` to its plugin; false when it
    /// isn't a plugin's (or its plugin can't be told any more).
    pub(crate) fn plugin_notification_event(&mut self, id: u32, event: Value) -> bool {
        let Some(note) = self.notify_popups.plugin_notes.get(&id).cloned() else { return false };
        self.plugin_send(&note.plugin, &json!({ "type": "notification", "id": note.key, "event": event }));
        true
    }

    /// An action picked on a plugin's notification: the plugin is told (a click on the
    /// notification itself is its `default` action; without one, its page opens). False when
    /// it isn't a plugin's.
    pub(crate) fn plugin_invoke(&mut self, n: &Notification, action: &str) -> bool {
        let Some(plugin) = n.plugin.clone() else { return false };
        let note = self.notify_popups.plugin_notes.get(&n.id).cloned();
        let key = match (&note, action) {
            (Some(note), "default") => note.default.clone(),
            (_, "default") => None,
            (_, action) => n.actions.iter().any(|(k, _)| k == action).then(|| action.to_string()),
        };
        if note.is_some() {
            let picked = key.clone().unwrap_or_else(|| "default".into());
            self.plugin_notification_event(n.id, json!({ "kind": "action", "action": picked }));
        }
        if action == "default" && key.is_none() && self.oppmenu.has_page(&plugin) {
            self.open_panel(None, Some(plugin));
        }
        true
    }

    /// A plugin is gone (switched off, uninstalled): its notifications stay, but nothing can
    /// be picked on them any more.
    pub(crate) fn plugin_gone(&mut self, plugin: &str) {
        let ids: Vec<u32> = self.notify_popups.plugin_notes.iter().filter(|(_, note)| note.plugin == plugin).map(|(id, _)| *id).collect();
        for id in ids {
            self.notify_popups.plugin_notes.remove(&id);
            if let Some(n) = self.services_state.notifications.list.iter_mut().find(|n| n.id == id) {
                n.actions.clear();
                n.action_colors.clear();
                n.resident = false;
            }
        }
    }
}

/// How a notification went, as a plugin is told (`ReadHow`'s names: `expired`, `dismissed`,
/// `opened`, `replaced`, `muted`, `overflow`, `marked-read`, `closed-by-app`…).
pub fn reason_name(how: ReadHow) -> Value {
    serde_json::to_value(how).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(text: &str) -> Result<Notification, String> {
        let msg: NotifyMsg = serde_json::from_str(text).map_err(|e| e.to_string())?;
        to_notification("demo", "Demo", msg)
    }

    #[test]
    fn a_full_message() {
        let n = msg(
            r##"{"id":"backup","summary":"Backup finished","body":"42 GB","icon":"drive-harddisk","urgency":"critical",
                "mode":"stationary","timeout":8000,"progress":40.4,"category":"transfer.complete",
                "actions":[{"id":"open","label":"Open","color":"primary"},{"id":"delete","label":"Delete","color":"#b3261e","text_color":"#ffffff"},{"id":"later","label":"Later"}],
                "default":"open","reply":{"placeholder":"Say…"},"resident":true,"transient":true,"sound":false}"##,
        )
        .unwrap();
        assert_eq!((n.app_name.as_str(), n.app_icon.as_str(), n.summary.as_str()), ("Demo", "drive-harddisk", "Backup finished"));
        assert_eq!((n.urgency, n.requested_mode, n.expire_timeout, n.value), (Urgency::Critical, Some(NotifyMode::Stationary), 8000, Some(40)));
        let keys: Vec<&str> = n.actions.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["open", "delete", "later", "default", "inline-reply"]);
        assert_eq!(n.action_colors["open"], ButtonColor { fill: "primary".into(), text: None });
        assert_eq!(n.action_colors["delete"].text.as_deref(), Some("#ffffff"));
        assert!(!n.action_colors.contains_key("later"));
        assert!(n.can_reply() && n.resident && n.transient && n.suppress_sound);
        assert_eq!((n.reply_placeholder.as_deref(), n.plugin.as_deref()), (Some("Say…"), Some("demo")));
        // Grouped and ruled by the plugin's id, never read by a window's focus.
        assert_eq!(n.app_key(), "demo");
        assert!(!n.matches_app_id("demo"));
    }

    #[test]
    fn limits_and_mistakes() {
        let long = "x".repeat(300);
        let actions: Vec<String> = (0..12).map(|i| format!(r#"{{"id":"a{i}","label":"{long}"}}"#)).collect();
        let n = msg(&format!(r#"{{"id":"k","summary":"{long}","actions":[{}]}}"#, actions.join(","))).unwrap();
        assert_eq!((n.summary.chars().count(), n.actions.len(), n.actions[0].1.chars().count()), (256, 8, 40));
        assert_eq!((n.urgency, n.requested_mode, n.expire_timeout), (Urgency::Normal, None, -1));
        assert!(msg(r#"{"id":"k","summary":"s","urgency":"loud"}"#).unwrap_err().contains("urgency"));
        assert!(msg(r#"{"id":"k","summary":"s","mode":"sometimes"}"#).unwrap_err().contains("mode"));
        assert!(msg(r#"{"id":"k","summary":"s","actions":[{"id":"a","label":"A","color":"chartreuse-ish"}]}"#).unwrap_err().contains("color"));
        assert!(msg(r#"{"id":"k","summary":"s","actions":[{"id":"default","label":"A"}]}"#).unwrap_err().contains("reserved"));
        assert!(msg(r#"{"id":" ","summary":"s"}"#).is_err());
        assert!(msg(r#"{"summary":"no id"}"#).is_err());
        // Fields this oppas doesn't know are left out (a newer plugin still works).
        assert!(msg(r#"{"id":"k","summary":"s","sparkles":true}"#).is_ok());
        let sound = msg(r#"{"id":"k","summary":"s","sound":"/usr/share/sounds/x.oga"}"#).unwrap();
        assert_eq!((sound.sound_file.as_deref(), sound.sound_name, sound.suppress_sound), (Some("/usr/share/sounds/x.oga"), None, false));
        assert_eq!(msg(r#"{"id":"k","summary":"s","sound":"bell"}"#).unwrap().sound_name.as_deref(), Some("bell"));
    }

    #[test]
    fn plugin_ids_stay_apart() {
        assert_eq!(next_plugin_id(0, |_| false), PLUGIN_IDS);
        assert_eq!(next_plugin_id(PLUGIN_IDS, |_| false), PLUGIN_IDS + 1);
        assert_eq!(next_plugin_id(PLUGIN_IDS, |id| id == PLUGIN_IDS + 1), PLUGIN_IDS + 2);
        assert_eq!(next_plugin_id(u32::MAX, |_| false), PLUGIN_IDS);
        // A D-Bus id never comes back from it.
        assert!(next_plugin_id(41, |_| false) >= PLUGIN_IDS);
    }

    #[test]
    fn close_reasons_have_names() {
        assert_eq!(reason_name(ReadHow::Expired), json!("expired"));
        assert_eq!(reason_name(ReadHow::ClosedByApp), json!("closed-by-app"));
        assert_eq!(reason_name(ReadHow::Dismissed), json!("dismissed"));
    }
}
