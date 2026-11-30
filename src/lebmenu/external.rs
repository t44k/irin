//! External plugins: any program that speaks JSON lines on stdin/stdout (see docs/plugins.md).
//!
//! `[plugins.<id>] exec = "…"` starts one. It announces itself with `hello`, then sends widget
//! views, its page and a tile as node trees whenever they change; lebedia sends it events from
//! its page, the theme, its settings and `lebedia msg plugin <id> …` calls. A plugin that exits
//! is started again after 1 s, 2 s, 4 s… up to a minute. It never runs inside lebedia, so a
//! crash or a hang there can't freeze the session.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

use super::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::state::Lebedia;
use crate::theme::Role;
use crate::ui::node::{Node, UiEvent};

pub const API: u32 = 1;
const MAX_LINE: usize = 256 * 1024;
const MAX_QUEUED: usize = 1024 * 1024;
const MAX_NODES: usize = 2000;
const MAX_DEPTH: usize = 32;
/// Messages per second beyond which a plugin's updates are dropped.
const MAX_RATE: u32 = 30;

/// A widget view as plugins send it (colors are role names).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ViewMsg {
    glyph: Option<String>,
    text: Option<String>,
    progress: Option<u8>,
    color: Option<String>,
    bar: Option<String>,
    boxed: bool,
    reserve: Option<String>,
}

impl ViewMsg {
    fn into_view(self) -> WidgetView {
        let role = |name: Option<String>| name.and_then(|n| Role::from_name(n.split('/').next().unwrap_or(&n)));
        WidgetView {
            glyph: self.glyph.map(|g| g.chars().take(8).collect()),
            text: self.text.map(|t| t.chars().take(64).collect()),
            progress: self.progress.map(|p| p.min(100)),
            color: role(self.color),
            bar: role(self.bar),
            boxed: self.boxed,
            reserve: self.reserve.map(|t| t.chars().take(16).collect()),
            segments: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct WidgetDecl {
    id: String,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ToolDecl {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    glyph: Option<String>,
}

/// A toolbar button's look as plugins send it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ToolMsg {
    glyph: Option<String>,
    active: bool,
    badge: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum FromPlugin {
    Hello {
        api: u32,
        title: String,
        #[serde(default)]
        glyph: Option<String>,
        #[serde(default)]
        widgets: Vec<WidgetDecl>,
        #[serde(default)]
        tools: Vec<ToolDecl>,
        #[serde(default)]
        page: bool,
    },
    Widget {
        id: String,
        view: Option<ViewMsg>,
    },
    Tool {
        id: String,
        view: Option<ToolMsg>,
    },
    Flash {
        id: String,
    },
    Page {
        node: Option<Node>,
    },
    Tile {
        node: Option<Node>,
    },
    Log {
        #[serde(default)]
        level: String,
        message: String,
    },
    #[serde(other)]
    Unknown,
}

/// What a plugin is up to.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Exited (why, and when it comes back).
    Restarting(String),
}

struct Process {
    child: Child,
    stdin: ChildStdin,
    outbox: Vec<u8>,
    sources: Vec<RegistrationToken>,
}

pub struct External {
    info: PluginInfo,
    pub exec: String,
    pub settings: Value,
    pub status: Status,
    views: HashMap<String, WidgetView>,
    /// Its toolbar buttons (ids as `plugin:tool`) and how they look.
    tools: Vec<ToolSpec>,
    tool_views: HashMap<String, ToolView>,
    page: Option<Node>,
    tile: Option<Node>,
    process: Option<Process>,
    restarts: u32,
    /// Messages in the current second.
    rate: (Instant, u32),
    /// When the restart timer fires.
    restart_timer: Option<RegistrationToken>,
}

impl External {
    pub fn new(id: &str, exec: String, settings: Value) -> External {
        External {
            info: PluginInfo {
                id: id.to_string(),
                title: id.to_string(),
                glyph: "\u{f0431}".into(),
                widgets: Vec::new(),
                page: false,
            },
            exec,
            settings,
            status: Status::Starting,
            views: HashMap::new(),
            tools: Vec::new(),
            tool_views: HashMap::new(),
            page: None,
            tile: None,
            process: None,
            restarts: 0,
            rate: (Instant::now(), 0),
            restart_timer: None,
        }
    }

    /// Queues a message for the plugin's stdin and writes what fits without blocking.
    fn send(&mut self, message: &Value) {
        let Some(process) = &mut self.process else { return };
        if process.outbox.len() > MAX_QUEUED {
            tracing::warn!("plugin {} isn't reading its input; dropping a message", self.info.id);
            return;
        }
        process.outbox.extend_from_slice(message.to_string().as_bytes());
        process.outbox.push(b'\n');
        flush(process);
    }

    fn widget_id(&self, local: &str) -> String {
        format!("{}:{local}", self.info.id)
    }
}

fn flush(process: &mut Process) {
    while !process.outbox.is_empty() {
        match process.stdin.write(&process.outbox) {
            Ok(0) => break,
            Ok(n) => {
                process.outbox.drain(..n);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => break, // WouldBlock: the rest goes with the next message
        }
    }
}

/// An event as JSON for the plugin (`{"kind": "click"}` and friends).
fn event_json(event: &UiEvent) -> (String, Value) {
    match event {
        UiEvent::Click { id } => (id.clone(), json!({ "kind": "click" })),
        UiEvent::Toggle { id, value } => (id.clone(), json!({ "kind": "toggle", "value": value })),
        UiEvent::Select { id, index } => (id.clone(), json!({ "kind": "select", "index": index })),
        UiEvent::Slide { id, value, done } => (id.clone(), json!({ "kind": "slide", "value": value, "done": done })),
        UiEvent::Step { id, delta } => (id.clone(), json!({ "kind": "step", "delta": delta })),
        UiEvent::Item { list, key } => (list.clone(), json!({ "kind": "item", "key": key })),
        UiEvent::Submit { id, text } => (id.clone(), json!({ "kind": "submit", "text": text.expose() })),
    }
}

impl Plugin for External {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, _cx: &Cx<'_>) -> Option<WidgetView> {
        let local = id.strip_prefix(&format!("{}:", self.info.id))?;
        self.views.get(local).cloned()
    }

    fn tiles(&self, _cx: &Cx<'_>) -> Vec<Node> {
        self.tile.clone().into_iter().collect()
    }

    fn tools(&self) -> Vec<ToolSpec> {
        self.tools.clone()
    }

    fn tool(&self, id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        let local = id.strip_prefix(&format!("{}:", self.info.id))?;
        self.tool_views.get(local).cloned()
    }

    fn tool_input(&mut self, id: &str, input: WidgetInput, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {
        let Some(local) = id.strip_prefix(&format!("{}:", self.info.id)) else { return };
        let WidgetInput::Click { button } = input;
        self.send(&json!({ "type": "event", "id": format!("tool:{local}"), "event": { "kind": "click", "button": button } }));
    }

    fn page(&self, _cx: &Cx<'_>) -> Option<Node> {
        let mut children = vec![Node::styled(format!("From the {} plugin", self.info.id), crate::ui::node::TextStyle::Small)];
        if let Status::Restarting(reason) = &self.status {
            children.push(Node::styled(format!("Not running: {reason}"), crate::ui::node::TextStyle::Dim));
        }
        children.extend(self.page.clone());
        Some(Node::column(children))
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {
        let (id, event) = event_json(&event);
        self.send(&json!({ "type": "event", "id": id, "event": event }));
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {
        self.send(&json!({ "type": "visible", "page": visible }));
    }

    fn as_external(&mut self) -> Option<&mut External> {
        Some(self)
    }
}

/// The theme as plugins get it.
pub fn theme_json(lb: &Lebedia) -> Value {
    let theme = &lb.theme;
    let colors: serde_json::Map<String, Value> =
        Role::ALL.iter().map(|&role| (role.name().to_string(), json!(theme.palette.get(role).to_hex()))).collect();
    json!({ "mode": if theme.palette.dark { "dark" } else { "light" }, "colors": colors })
}

impl Lebedia {
    /// Starts the plugin's program and hooks its output to the event loop.
    pub fn start_external(&mut self, id: &str) {
        let env = crate::spawn::session_env(self);
        let theme = theme_json(self);
        let handle = self.loop_handle.clone();
        let Some(plugin) = self.lebmenu.external_mut(id) else { return };
        plugin.restart_timer = None;
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(format!("exec {}", plugin.exec)).envs(env).env("LEBEDIA_PLUGIN", id);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                // Gone with lebedia, even if it crashes.
                rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
                crate::priority::for_child();
                Ok(())
            });
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                tracing::warn!("plugin {id}: couldn't start `{}`: {err}", plugin.exec);
                plugin.status = Status::Restarting(err.to_string());
                return;
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            return;
        };
        // Files read through a shared reference, which is all an event source hands out.
        let stdout = std::fs::File::from(std::os::fd::OwnedFd::from(stdout));
        let stderr = std::fs::File::from(std::os::fd::OwnedFd::from(stderr));
        for fd in [&stdout as &dyn std::os::fd::AsFd, &stderr, &stdin] {
            let _ = rustix::fs::fcntl_getfl(fd.as_fd()).and_then(|flags| rustix::fs::fcntl_setfl(fd.as_fd(), flags | rustix::fs::OFlags::NONBLOCK));
        }
        let mut sources = Vec::new();
        let plugin_id = id.to_string();
        let mut pending = Vec::new();
        let out = handle.insert_source(Generic::new(stdout, Interest::READ, Mode::Level), move |_, stdout, state| {
            let mut chunk = [0u8; 8192];
            loop {
                match (&**stdout).read(&mut chunk) {
                    Ok(0) => {
                        state.lebedia.external_exited(&plugin_id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        state.lebedia.external_exited(&plugin_id);
                        return Ok(PostAction::Remove);
                    }
                }
            }
            while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                state.lebedia.external_line(&plugin_id, &line[..line.len() - 1]);
            }
            if pending.len() > MAX_LINE {
                tracing::warn!("plugin {plugin_id}: a line over {MAX_LINE} bytes, dropped");
                pending.clear();
            }
            state.run_effects();
            Ok(PostAction::Continue)
        });
        let log_id = id.to_string();
        let mut log_pending = Vec::new();
        let err = handle.insert_source(Generic::new(stderr, Interest::READ, Mode::Level), move |_, stderr, _| {
            let mut chunk = [0u8; 4096];
            loop {
                match (&**stderr).read(&mut chunk) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => log_pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            while let Some(end) = log_pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = log_pending.drain(..=end).collect();
                tracing::info!("plugin {log_id}: {}", String::from_utf8_lossy(&line[..line.len() - 1]));
            }
            if log_pending.len() > 16 * 1024 {
                log_pending.clear();
            }
            Ok(PostAction::Continue)
        });
        sources.extend(out.ok());
        sources.extend(err.ok());
        let Some(plugin) = self.lebmenu.external_mut(id) else { return };
        plugin.process = Some(Process { child, stdin, outbox: Vec::new(), sources });
        plugin.status = Status::Starting;
        let settings = plugin.settings.clone();
        plugin.send(&json!({ "type": "init", "api": API, "id": id, "settings": settings, "theme": theme }));
        tracing::info!("plugin {id} started");
    }

    /// Stops a plugin's program (asking nicely first).
    pub fn stop_external(&mut self, id: &str) {
        let handle = self.loop_handle.clone();
        let Some(plugin) = self.lebmenu.external_mut(id) else { return };
        if let Some(token) = plugin.restart_timer.take() {
            handle.remove(token);
        }
        plugin.send(&json!({ "type": "shutdown" }));
        if let Some(mut process) = plugin.process.take() {
            for token in process.sources.drain(..) {
                handle.remove(token);
            }
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }

    fn external_exited(&mut self, id: &str) {
        let handle = self.loop_handle.clone();
        let Some(plugin) = self.lebmenu.external_mut(id) else { return };
        let Some(mut process) = plugin.process.take() else { return };
        for token in process.sources.drain(1..) {
            handle.remove(token);
        }
        let code = process.child.wait().ok().and_then(|s| s.code());
        let delay = Duration::from_secs(1u64 << plugin.restarts.min(6)).min(Duration::from_secs(60));
        plugin.restarts += 1;
        let reason = format!("exited ({}); restarting in {} s", code.map_or("signal".into(), |c| c.to_string()), delay.as_secs());
        tracing::warn!("plugin {id} {reason}");
        plugin.status = Status::Restarting(reason);
        plugin.views.clear();
        let restart = id.to_string();
        plugin.restart_timer = handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                state.lebedia.start_external(&restart);
                TimeoutAction::Drop
            })
            .ok();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// One line from a plugin.
    fn external_line(&mut self, id: &str, line: &[u8]) {
        let Some(plugin) = self.lebmenu.external_mut(id) else { return };
        let now = Instant::now();
        if now.duration_since(plugin.rate.0) >= Duration::from_secs(1) {
            plugin.rate = (now, 0);
        }
        plugin.rate.1 += 1;
        if plugin.rate.1 > MAX_RATE {
            if plugin.rate.1 == MAX_RATE + 1 {
                tracing::warn!("plugin {id} sends more than {MAX_RATE} messages a second; dropping some");
            }
            return;
        }
        let message: FromPlugin = match serde_json::from_slice(line) {
            Ok(message) => message,
            Err(err) => {
                tracing::warn!("plugin {id}: bad message ({err})");
                return;
            }
        };
        let mut flash = None;
        let mut widgets_changed = false;
        match message {
            FromPlugin::Hello { api, title, glyph, widgets, tools, page } => {
                if api > API {
                    tracing::warn!("plugin {id} speaks api {api}; lebedia knows {API}");
                }
                plugin.info.title = title.chars().take(40).collect();
                if let Some(glyph) = glyph {
                    plugin.info.glyph = glyph.chars().take(4).collect();
                }
                plugin.info.widgets = widgets
                    .into_iter()
                    .take(16)
                    .map(|w| WidgetSpec::new(&format!("{id}:{}", w.id), w.title.as_deref().unwrap_or(&w.id)))
                    .collect();
                plugin.tools.clear();
                plugin.tool_views.clear();
                for tool in tools.into_iter().take(8) {
                    let glyph: String = tool.glyph.unwrap_or_else(|| plugin.info.glyph.clone()).chars().take(4).collect();
                    plugin.tools.push(ToolSpec::new(&format!("{id}:{}", tool.id), tool.title.as_deref().unwrap_or(&tool.id)));
                    plugin.tool_views.insert(tool.id, ToolView::new(&glyph, false));
                }
                plugin.info.page = page;
                plugin.status = Status::Running;
                plugin.restarts = 0;
                widgets_changed = true;
            }
            FromPlugin::Widget { id: widget, view } => match view {
                Some(view) => {
                    plugin.views.insert(widget, view.into_view());
                }
                None => {
                    plugin.views.remove(&widget);
                }
            },
            FromPlugin::Tool { id: tool, view } => match view {
                Some(view) => {
                    let glyph = view.glyph.map(|g| g.chars().take(4).collect::<String>());
                    let entry = plugin.tool_views.entry(tool).or_default();
                    if let Some(glyph) = glyph {
                        entry.glyph = glyph;
                    }
                    entry.active = view.active;
                    entry.badge = view.badge.map(|b| b.chars().take(4).collect());
                }
                None => {
                    plugin.tool_views.remove(&tool);
                }
            },
            FromPlugin::Flash { id: widget } => flash = Some(plugin.widget_id(&widget)),
            FromPlugin::Page { node } | FromPlugin::Tile { node } if node.as_ref().is_some_and(|n| n.count() > MAX_NODES || n.depth() > MAX_DEPTH) => {
                tracing::warn!("plugin {id}: a tree over {MAX_NODES} nodes or {MAX_DEPTH} levels, dropped");
            }
            FromPlugin::Page { node } => plugin.page = node,
            FromPlugin::Tile { node } => plugin.tile = node,
            FromPlugin::Log { level, message } => match level.as_str() {
                "error" => tracing::error!("plugin {id}: {message}"),
                "warn" | "warning" => tracing::warn!("plugin {id}: {message}"),
                _ => tracing::info!("plugin {id}: {message}"),
            },
            FromPlugin::Unknown => {}
        }
        if widgets_changed {
            self.lebmenu.refresh_widget_list();
        }
        if let Some(widget) = flash {
            self.pending_effects.push((None, Effect::Flash(widget)));
        }
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Hands `lebedia msg plugin <id> <args…>` to a plugin.
    pub fn plugin_ipc(&mut self, id: &str, args: Vec<String>) {
        match self.lebmenu.external_mut(id) {
            Some(plugin) => plugin.send(&json!({ "type": "ipc", "args": args })),
            None => tracing::warn!("no external plugin `{id}`"),
        }
    }

    /// Tells running plugins about a new theme.
    pub fn send_theme_to_plugins(&mut self) {
        let theme = theme_json(self);
        for plugin in self.lebmenu.externals_mut() {
            plugin.send(&json!({ "type": "theme", "theme": theme }));
        }
    }

    /// Starts, stops and updates external plugins to match `[plugins]`.
    pub fn sync_externals(&mut self) {
        let wanted: Vec<(String, String, Value)> = self
            .config
            .plugins
            .iter()
            .filter(|(_, table)| table.get("enabled").and_then(toml::Value::as_bool) != Some(false))
            .filter_map(|(id, table)| {
                let exec = table.get("exec")?.as_str()?;
                let mut settings = table.clone();
                settings.remove("exec");
                settings.remove("enabled");
                let settings = serde_json::to_value(&settings).unwrap_or(Value::Null);
                Some((id.clone(), crate::paths::expand_home(exec).display().to_string(), settings))
            })
            .collect();
        let running: Vec<String> = self.lebmenu.externals_mut().map(|p| p.info().id.clone()).collect();
        for id in running {
            match wanted.iter().find(|(w, _, _)| *w == id) {
                None => {
                    self.stop_external(&id);
                    self.lebmenu.remove_plugin(&id);
                }
                Some((_, exec, settings)) => {
                    let plugin = self.lebmenu.external_mut(&id).unwrap();
                    if plugin.exec != *exec {
                        plugin.exec = exec.clone();
                        self.stop_external(&id);
                        self.start_external(&id);
                    } else if plugin.settings != *settings {
                        plugin.settings = settings.clone();
                        let message = json!({ "type": "settings", "settings": settings });
                        plugin.send(&message);
                    }
                }
            }
        }
        for (id, exec, settings) in wanted {
            if self.lebmenu.external_mut(&id).is_none() {
                self.lebmenu.add_external(External::new(&id, exec, settings));
                self.start_external(&id);
            }
        }
        self.lebmenu.refresh_widget_list();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_parse() {
        let hello: FromPlugin =
            serde_json::from_str(r#"{"type":"hello","api":1,"title":"Fans","glyph":"x","widgets":[{"id":"rpm","title":"Fan speed"}],"page":true}"#).unwrap();
        assert!(matches!(hello, FromPlugin::Hello { api: 1, page: true, ref widgets, .. } if widgets[0].id == "rpm"));
        let widget: FromPlugin =
            serde_json::from_str(r#"{"type":"widget","id":"rpm","view":{"glyph":"f","text":"2.1k","progress":140,"color":"error/0.5"}}"#).unwrap();
        let FromPlugin::Widget { view: Some(view), .. } = widget else { panic!() };
        let view = view.into_view();
        assert_eq!((view.progress, view.color), (Some(100), Some(Role::Error)));
        assert!(matches!(serde_json::from_str::<FromPlugin>(r#"{"type":"widget","id":"rpm","view":null}"#).unwrap(), FromPlugin::Widget { view: None, .. }));
        assert!(matches!(serde_json::from_str::<FromPlugin>(r#"{"type":"telepathy"}"#).unwrap(), FromPlugin::Unknown));
        assert!(serde_json::from_str::<FromPlugin>("not json").is_err());
        let (id, event) = event_json(&UiEvent::Slide { id: "speed".into(), value: 0.5, done: true });
        assert_eq!((id.as_str(), event["kind"].as_str(), event["done"].as_bool()), ("speed", Some("slide"), Some(true)));
    }
}
