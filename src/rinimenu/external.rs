//! External plugins: any program that speaks JSON lines on stdin/stdout (see docs/plugins.md).
//!
//! `[plugins.<id>] exec = "…"` starts one. It announces itself with `hello`, then sends widget
//! views, its page and a tile as node trees whenever they change; rini sends it events from
//! its page, the theme, its settings and `rini msg plugin <id> …` calls. A plugin that exits
//! is started again after 1 s, 2 s, 4 s… up to a minute. It never runs inside rini, so a
//! crash or a hang there can't freeze the session.

use std::collections::{BTreeMap, HashMap};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

use super::installed::Installed;
use super::plugin::{Cx, Effect, Plugin, PluginEntry, PluginInfo, PluginState, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::state::Rini;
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
    hint: Option<String>,
}

impl ViewMsg {
    fn into_view(self) -> WidgetView {
        // Any colour (a role, `role/alpha`, hex); one that isn't a colour is left out.
        let role = |spec: Option<String>| spec.and_then(|s| crate::theme::ColorRef::try_from(s).ok());
        WidgetView {
            glyph: self.glyph.map(|g| g.chars().take(8).collect()),
            text: self.text.map(|t| t.chars().take(64).collect()),
            progress: self.progress.map(|p| p.min(100)),
            color: role(self.color),
            bar: role(self.bar),
            boxed: self.boxed,
            reserve: self.reserve.map(|t| t.chars().take(16).collect()),
            segments: Vec::new(),
            hint: self.hint.map(|t| t.chars().take(200).collect()),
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
    Notify(Box<super::plugin_notify::NotifyMsg>),
    NotifyClose {
        id: String,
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
    /// Where it runs: its folder, for an installed one.
    pub cwd: Option<PathBuf>,
    pub settings: Value,
    pub status: Status,
    /// The last line it wrote to stderr (shown in Settings when it isn't running).
    pub last_error: Option<String>,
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
    pub fn new(wanted: Wanted, title: Option<String>, glyph: Option<String>) -> External {
        External {
            info: PluginInfo {
                id: wanted.id.clone(),
                title: title.unwrap_or_else(|| wanted.id.clone()),
                glyph: glyph.map(|g| g.chars().take(4).collect()).unwrap_or_else(|| "\u{f0431}".into()),
                widgets: Vec::new(),
                page: false,
            },
            exec: wanted.exec,
            cwd: wanted.cwd,
            settings: wanted.settings,
            status: Status::Starting,
            last_error: None,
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

    /// Whether its program is running (it may not have said hello yet).
    pub fn running(&self) -> bool {
        self.process.is_some()
    }

    /// Queues a message for the plugin's stdin and writes what fits without blocking.
    pub(super) fn send(&mut self, message: &Value) {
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
pub fn theme_json(lb: &Rini) -> Value {
    let theme = &lb.theme;
    let colors: serde_json::Map<String, Value> =
        Role::ALL.iter().map(|&role| (role.name().to_string(), json!(theme.palette.get(role).to_hex()))).collect();
    json!({ "mode": if theme.palette.dark { "dark" } else { "light" }, "colors": colors })
}

impl Rini {
    /// Starts the plugin's program and hooks its output to the event loop.
    pub fn start_external(&mut self, id: &str) {
        let env = crate::spawn::session_env(self);
        let theme = theme_json(self);
        let handle = self.loop_handle.clone();
        let Some(plugin) = self.rinimenu.external_mut(id) else { return };
        plugin.restart_timer = None;
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(format!("exec {}", plugin.exec)).envs(env).env("RINI_PLUGIN", id);
        if let Some(dir) = &plugin.cwd {
            command.current_dir(dir).env("RINI_PLUGIN_DIR", dir);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                // Gone with rini, even if it crashes.
                rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
                crate::priority::for_child();
                Ok(())
            });
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                tracing::warn!("plugin {id}: couldn't start `{}`: {err}", plugin.exec);
                plugin.status = Status::Restarting(format!("couldn't start: {err}"));
                self.refresh_plugin_entries();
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
            let mut ended = false;
            loop {
                match (&**stdout).read(&mut chunk) {
                    Ok(0) => {
                        ended = true;
                        break;
                    }
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        ended = true;
                        break;
                    }
                }
            }
            // What it said before going still counts.
            while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                state.rini.external_line(&plugin_id, &line[..line.len() - 1]);
            }
            if pending.len() > MAX_LINE {
                tracing::warn!("plugin {plugin_id}: a line over {MAX_LINE} bytes, dropped");
                pending.clear();
            }
            if ended {
                state.rini.external_exited(&plugin_id);
            }
            state.run_effects();
            Ok(if ended { PostAction::Remove } else { PostAction::Continue })
        });
        let log_id = id.to_string();
        let mut log_pending = Vec::new();
        let err = handle.insert_source(Generic::new(stderr, Interest::READ, Mode::Level), move |_, stderr, state| {
            let mut chunk = [0u8; 4096];
            let mut ended = false;
            loop {
                match (&**stderr).read(&mut chunk) {
                    Ok(0) => {
                        ended = true;
                        break;
                    }
                    Ok(n) => log_pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            // At the end, a last line without its newline too: often why it went.
            if ended && !log_pending.is_empty() && log_pending.last() != Some(&b'\n') {
                log_pending.push(b'\n');
            }
            while let Some(end) = log_pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = log_pending.drain(..=end).collect();
                let text = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
                tracing::info!("plugin {log_id}: {text}");
                let text = text.trim();
                if !text.is_empty()
                    && let Some(plugin) = state.rini.rinimenu.external_mut(&log_id)
                {
                    plugin.last_error = Some(text.chars().take(200).collect());
                    // Said after it exited: why, for Settings.
                    if !plugin.running() {
                        state.rini.refresh_plugin_entries();
                        state.rini.refresh_panel();
                    }
                }
            }
            if log_pending.len() > 16 * 1024 {
                log_pending.clear();
            }
            Ok(if ended { PostAction::Remove } else { PostAction::Continue })
        });
        sources.extend(out.ok());
        sources.extend(err.ok());
        let Some(plugin) = self.rinimenu.external_mut(id) else { return };
        plugin.process = Some(Process { child, stdin, outbox: Vec::new(), sources });
        plugin.status = Status::Starting;
        let settings = plugin.settings.clone();
        plugin.send(&json!({ "type": "init", "api": API, "id": id, "settings": settings, "theme": theme }));
        tracing::info!("plugin {id} started");
        self.refresh_plugin_entries();
    }

    /// Stops a plugin's program (asking nicely first).
    pub fn stop_external(&mut self, id: &str) {
        let handle = self.loop_handle.clone();
        let Some(plugin) = self.rinimenu.external_mut(id) else { return };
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
        let Some(plugin) = self.rinimenu.external_mut(id) else { return };
        // Its stderr source stays until it's read to the end: the last lines say why it went.
        let Some(mut process) = plugin.process.take() else { return };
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
                state.rini.start_external(&restart);
                TimeoutAction::Drop
            })
            .ok();
        self.refresh_plugin_entries();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// One line from a plugin.
    fn external_line(&mut self, id: &str, line: &[u8]) {
        let Some(plugin) = self.rinimenu.external_mut(id) else { return };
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
        let mut notify = None;
        let mut notify_close = None;
        match message {
            FromPlugin::Hello { api, title, glyph, widgets, tools, page } => {
                if api > API {
                    tracing::warn!("plugin {id} speaks api {api}; rini knows {API}");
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
            FromPlugin::Notify(message) => notify = Some(*message),
            FromPlugin::NotifyClose { id: key } => notify_close = Some(key),
            FromPlugin::Unknown => {}
        }
        if widgets_changed {
            self.rinimenu.refresh_widget_list();
            self.refresh_plugin_entries();
        }
        if let Some(message) = notify {
            self.plugin_notify(id, message);
        }
        if let Some(key) = notify_close {
            self.plugin_notify_close(id, &key);
        }
        if let Some(widget) = flash {
            self.pending_effects.push((None, Effect::Flash(widget)));
        }
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Sends a message to a running external plugin (dropped when it isn't).
    pub(crate) fn plugin_send(&mut self, id: &str, message: &Value) {
        if let Some(plugin) = self.rinimenu.external_mut(id) {
            plugin.send(message);
        }
    }

    /// Hands `rini msg plugin <id> <args…>` to a plugin.
    pub fn plugin_ipc(&mut self, id: &str, args: Vec<String>) {
        match self.rinimenu.external_mut(id) {
            Some(plugin) => plugin.send(&json!({ "type": "ipc", "args": args })),
            None => tracing::warn!("no external plugin `{id}`"),
        }
    }

    /// Tells running plugins about a new theme.
    pub fn send_theme_to_plugins(&mut self) {
        let theme = theme_json(self);
        for plugin in self.rinimenu.externals_mut() {
            plugin.send(&json!({ "type": "theme", "theme": theme }));
        }
    }

    /// Looks for plugin folders again.
    pub fn rescan_plugins(&mut self) {
        let found = super::installed::scan(&super::installed::plugins_dir(), super::plugins::BUILTIN_PLUGINS);
        if found != self.rinimenu.installed {
            self.rinimenu.installed = found;
            self.sync_externals();
        }
    }

    /// Starts, stops and updates external plugins to match `[plugins]` and the plugin folders.
    pub fn sync_externals(&mut self) {
        self.rinimenu.installed = super::installed::scan(&super::installed::plugins_dir(), super::plugins::BUILTIN_PLUGINS);
        let wanted = wanted(&self.config.plugins, &self.rinimenu.installed);
        let running: Vec<String> = self.rinimenu.externals_mut().map(|p| p.info().id.clone()).collect();
        for id in running {
            match wanted.iter().find(|w| w.id == id) {
                None => {
                    self.stop_external(&id);
                    self.rinimenu.remove_plugin(&id);
                    self.plugin_gone(&id);
                }
                Some(w) => {
                    let plugin = self.rinimenu.external_mut(&id).unwrap();
                    if plugin.exec != w.exec || plugin.cwd != w.cwd {
                        plugin.exec = w.exec.clone();
                        plugin.cwd = w.cwd.clone();
                        plugin.settings = w.settings.clone();
                        self.stop_external(&id);
                        self.start_external(&id);
                    } else if plugin.settings != w.settings {
                        plugin.settings = w.settings.clone();
                        let message = json!({ "type": "settings", "settings": w.settings });
                        plugin.send(&message);
                    }
                }
            }
        }
        for w in wanted {
            if self.rinimenu.external_mut(&w.id).is_none() {
                let manifest = self.rinimenu.installed.iter().find(|p| p.id == w.id).and_then(|p| p.manifest());
                let (title, glyph) = (manifest.and_then(|m| m.name.clone()), manifest.and_then(|m| m.glyph.clone()));
                let id = w.id.clone();
                self.rinimenu.add_external(External::new(w, title, glyph));
                self.start_external(&id);
            }
        }
        self.rinimenu.refresh_widget_list();
        self.refresh_plugin_entries();
    }

    /// Rebuilds the plugin list the settings page shows.
    pub fn refresh_plugin_entries(&mut self) {
        let mut runs: HashMap<String, Run> = HashMap::new();
        for plugin in self.rinimenu.externals_mut() {
            let info = plugin.info();
            runs.insert(
                info.id.clone(),
                Run {
                    status: plugin.status.clone(),
                    last_error: plugin.last_error.clone(),
                    title: info.title.clone(),
                    glyph: info.glyph.clone(),
                    widgets: info.widgets.iter().map(|w| w.title.clone()).collect(),
                },
            );
        }
        self.rinimenu.plugin_entries = plugin_entries(&self.config.plugins, &self.rinimenu.installed, &runs);
    }
}

impl Rini {
    /// The `plugins` query: the plugins folder and every external plugin with its state.
    pub fn plugins_snapshot(&self) -> Value {
        let plugins: Vec<Value> = self
            .rinimenu
            .plugin_entries
            .iter()
            .map(|e| {
                let (state, reason, error) = match &e.state {
                    PluginState::Off => ("off", None, None),
                    PluginState::Starting => ("starting", None, None),
                    PluginState::Running => ("running", None, None),
                    PluginState::NotRunning { reason, error } => ("not-running", Some(reason.clone()), error.clone()),
                    PluginState::NotInstalled => ("not-installed", None, None),
                    PluginState::Broken(err) => ("broken", None, Some(err.clone())),
                };
                json!({
                    "id": e.id,
                    "title": e.title,
                    "description": e.description,
                    "installed": e.installed,
                    "enabled": e.enabled,
                    "state": state,
                    "reason": reason,
                    "error": error,
                    "widgets": e.widgets,
                })
            })
            .collect();
        json!({ "folder": super::installed::plugins_dir(), "plugins": plugins })
    }
}

/// An external plugin to run: what, where, and its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub id: String,
    pub exec: String,
    pub cwd: Option<PathBuf>,
    pub settings: Value,
}

/// The external plugins `[plugins]` and the plugin folders ask for: a table's own `exec`, else
/// its installed plugin's (run in its folder); none for a table switched off, or a folder no
/// table switched on. Settings are the table's, over the manifest's defaults.
pub fn wanted(plugins: &BTreeMap<String, toml::Table>, installed: &[Installed]) -> Vec<Wanted> {
    plugins
        .iter()
        .filter(|(_, table)| table.get("enabled").and_then(toml::Value::as_bool) != Some(false))
        .filter_map(|(id, table)| {
            let found = installed.iter().find(|p| p.id == *id).and_then(|p| p.manifest().map(|m| (p, m)));
            let (exec, cwd) = match (table.get("exec").and_then(toml::Value::as_str), found) {
                (Some(exec), _) => (crate::paths::expand_home(exec).display().to_string(), None),
                (None, Some((plugin, manifest))) => (manifest.exec.clone(), Some(plugin.dir.clone())),
                (None, None) => return None,
            };
            let mut settings = found.map(|(_, m)| m.settings.clone()).unwrap_or_default();
            for (key, value) in table.iter().filter(|(key, _)| !matches!(key.as_str(), "exec" | "enabled")) {
                settings.insert(key.clone(), value.clone());
            }
            Some(Wanted { id: id.clone(), exec, cwd, settings: serde_json::to_value(&settings).unwrap_or(Value::Null) })
        })
        .collect()
}

/// What a running plugin says about itself, for its settings entry.
#[derive(Debug, Clone)]
pub struct Run {
    pub status: Status,
    pub last_error: Option<String>,
    pub title: String,
    pub glyph: String,
    pub widgets: Vec<String>,
}

/// Every external plugin as the settings page lists it: the installed ones by id, then the
/// ones only the config names.
pub fn plugin_entries(plugins: &BTreeMap<String, toml::Table>, installed: &[Installed], runs: &HashMap<String, Run>) -> Vec<PluginEntry> {
    let enabled = |id: &str| plugins.get(id).is_some_and(|t| t.get("enabled").and_then(toml::Value::as_bool) != Some(false));
    let state_of = |id: &str| match runs.get(id).map(|r| &r.status) {
        Some(Status::Running) => PluginState::Running,
        Some(Status::Restarting(reason)) => PluginState::NotRunning { reason: reason.clone(), error: runs[id].last_error.clone() },
        Some(Status::Starting) | None => PluginState::Starting,
    };
    let running_title = |id: &str| runs.get(id).filter(|r| r.status == Status::Running).map(|r| r.title.clone());
    let widgets = |id: &str| runs.get(id).map(|r| r.widgets.clone()).unwrap_or_default();
    let mut entries: Vec<PluginEntry> = installed
        .iter()
        .map(|plugin| {
            let id = plugin.id.as_str();
            let manifest = plugin.manifest();
            let on = enabled(id);
            let own_exec = plugins.get(id).is_some_and(|t| t.contains_key("exec"));
            let state = match &plugin.manifest {
                Err(err) if !own_exec => PluginState::Broken(err.clone()),
                _ if !on => PluginState::Off,
                _ => state_of(id),
            };
            PluginEntry {
                id: id.to_string(),
                title: running_title(id).or_else(|| manifest.and_then(|m| m.name.clone())).unwrap_or_else(|| id.to_string()),
                description: manifest.and_then(|m| m.description.clone()),
                installed: true,
                enabled: on,
                widgets: widgets(id),
                glyph: runs.get(id).map(|r| r.glyph.clone()).or_else(|| manifest.and_then(|m| m.glyph.clone())),
                state,
            }
        })
        .collect();
    for (id, table) in plugins {
        if installed.iter().any(|p| p.id == *id) || super::plugins::BUILTIN_PLUGINS.contains(&id.as_str()) {
            continue;
        }
        let on = enabled(id);
        let state = match (table.contains_key("exec"), on) {
            (false, _) => PluginState::NotInstalled,
            (true, false) => PluginState::Off,
            (true, true) => state_of(id),
        };
        entries.push(PluginEntry {
            id: id.clone(),
            title: running_title(id).unwrap_or_else(|| id.clone()),
            description: None,
            installed: false,
            enabled: on,
            widgets: widgets(id),
            glyph: runs.get(id).map(|r| r.glyph.clone()),
            state,
        });
    }
    entries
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
        assert_eq!((view.progress, view.color), (Some(100), Some(crate::theme::ColorRef::Role(Role::Error, Some(0.5)))));
        // Hex works as everywhere; what isn't a colour is left out.
        let hex: FromPlugin = serde_json::from_str(r##"{"type":"widget","id":"rpm","view":{"color":"#ff9800","bar":"orange"}}"##).unwrap();
        let FromPlugin::Widget { view: Some(hex), .. } = hex else { panic!() };
        let hex = hex.into_view();
        assert!(matches!(hex.color, Some(crate::theme::ColorRef::Hex(_))));
        assert_eq!(hex.bar, None);
        let warning: FromPlugin = serde_json::from_str(r#"{"type":"widget","id":"rpm","view":{"color":"warning"}}"#).unwrap();
        let FromPlugin::Widget { view: Some(warning), .. } = warning else { panic!() };
        assert_eq!(warning.into_view().color, Some(crate::theme::ColorRef::Role(Role::Warning, None)));
        assert!(matches!(serde_json::from_str::<FromPlugin>(r#"{"type":"widget","id":"rpm","view":null}"#).unwrap(), FromPlugin::Widget { view: None, .. }));
        assert!(matches!(serde_json::from_str::<FromPlugin>(r#"{"type":"telepathy"}"#).unwrap(), FromPlugin::Unknown));
        let notify: FromPlugin = serde_json::from_str(
            r#"{"type":"notify","id":"timer","summary":"Tea","progress":30,"actions":[{"id":"stop","label":"Stop","color":"error"}],"alert":true}"#,
        )
        .unwrap();
        let FromPlugin::Notify(notify) = notify else { panic!() };
        assert_eq!((notify.id.as_str(), notify.progress, notify.actions[0].color.as_deref(), notify.alert), ("timer", Some(30.0), Some("error"), true));
        assert!(matches!(serde_json::from_str::<FromPlugin>(r#"{"type":"notify-close","id":"timer"}"#).unwrap(), FromPlugin::NotifyClose { ref id } if id == "timer"));
        assert!(serde_json::from_str::<FromPlugin>("not json").is_err());
        let (id, event) = event_json(&UiEvent::Slide { id: "speed".into(), value: 0.5, done: true });
        assert_eq!((id.as_str(), event["kind"].as_str(), event["done"].as_bool()), ("speed", Some("slide"), Some(true)));
    }

    fn tables(text: &str) -> BTreeMap<String, toml::Table> {
        let doc: toml::Table = toml::from_str(text).unwrap();
        doc.into_iter().map(|(k, v)| (k, v.as_table().unwrap().clone())).collect()
    }

    fn installed(id: &str, manifest: &str) -> Installed {
        Installed { id: id.into(), dir: PathBuf::from(format!("/plugins/{id}")), manifest: super::super::installed::parse_manifest(manifest) }
    }

    #[test]
    fn which_plugins_run() {
        let folders = [
            installed("fans", "exec = \"./fan-speed\"\n[settings]\nunits = \"krpm\"\nstep = 2"),
            installed("idle", "exec = \"./idle\""),
            installed("broken", "exec = "),
            installed("dev", "exec = \"./dev\""),
        ];
        let config = tables(
            r#"
            [fans]
            units = "rpm"
            [broken]
            [manual]
            exec = "~/bin/thing"
            [off]
            exec = "x"
            enabled = false
            [dev]
            exec = "/home/me/dev/run"
            [weather]
            location = "Budapest"
            [gone]
            "#,
        );
        let wanted = wanted(&config, &folders);
        let ids: Vec<&str> = wanted.iter().map(|w| w.id.as_str()).collect();
        // Not `idle` (no table), `off`, `broken`, `weather` (built in) or `gone` (no folder).
        assert_eq!(ids, ["dev", "fans", "manual"]);
        let get = |id: &str| wanted.iter().find(|w| w.id == id).unwrap();
        let fans = get("fans");
        assert_eq!((fans.exec.as_str(), fans.cwd.as_deref()), ("./fan-speed", Some(std::path::Path::new("/plugins/fans"))));
        // The table's settings over the manifest's.
        assert_eq!(fans.settings, json!({ "units": "rpm", "step": 2 }));
        // Its own exec wins over the folder's.
        assert_eq!((get("dev").exec.as_str(), get("dev").cwd.as_ref()), ("/home/me/dev/run", None));
        assert!(get("manual").exec.ends_with("/bin/thing") && !get("manual").exec.starts_with('~'));
        assert_eq!(get("manual").settings, json!({}));
    }

    #[test]
    fn settings_lists_every_plugin() {
        // As `scan` gives them: by id.
        let folders = [installed("broken", "nope"), installed("fans", "name = \"Fan speed\"\nexec = \"./f\""), installed("idle", "exec = \"./i\"")];
        let config = tables("[fans]\n[manual]\nexec = \"x\"\n[gone]\n[weather]\nlocation = \"x\"\n[idle]\nenabled = false");
        let mut runs = HashMap::new();
        runs.insert("fans".to_string(), Run { status: Status::Running, last_error: None, title: "Fans".into(), glyph: "f".into(), widgets: vec!["Fan speed".into()] });
        runs.insert("manual".to_string(), Run { status: Status::Restarting("exited (1)".into()), last_error: Some("boom".into()), title: "manual".into(), glyph: "m".into(), widgets: vec![] });
        let entries = plugin_entries(&config, &folders, &runs);
        let summary: Vec<(&str, bool, bool, &PluginState)> = entries.iter().map(|e| (e.id.as_str(), e.installed, e.enabled, &e.state)).collect();
        assert_eq!(summary.len(), 5);
        assert!(matches!(summary[0], ("broken", true, false, PluginState::Broken(_))));
        assert_eq!(summary[1], ("fans", true, true, &PluginState::Running));
        assert_eq!(summary[2], ("idle", true, false, &PluginState::Off));
        assert_eq!(summary[3], ("gone", false, true, &PluginState::NotInstalled));
        assert_eq!(summary[4].0, "manual");
        assert_eq!(entries[4].state, PluginState::NotRunning { reason: "exited (1)".into(), error: Some("boom".into()) });
        // The title it said hello with, while running.
        assert_eq!((entries[1].title.as_str(), entries[1].widgets.as_slice()), ("Fans", ["Fan speed".to_string()].as_slice()));
        assert_eq!(entries[2].title, "idle");
    }
}
