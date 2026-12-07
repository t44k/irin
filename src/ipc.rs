//! `oppas msg`: a small JSON-lines socket for scripts and tests.
//!
//! Request: `{"action": "workspace 3"}` or `{"query": "windows"}`. Response: one JSON line.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use tracing::{info, warn};

use crate::config::Action;
use crate::layout::Visual;
use crate::state::State;
use crate::wm::{WorkspaceKind, output_geometry};

pub fn socket_path_for(wayland_display: &OsStr) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let name = PathBuf::from(wayland_display);
    let name = name.file_name()?.to_string_lossy().into_owned();
    Some(PathBuf::from(runtime).join(format!("oppas.{name}.sock")))
}

pub fn start(state: &mut State) -> anyhow::Result<PathBuf> {
    let path = socket_path_for(&state.oppas.socket_name).context("XDG_RUNTIME_DIR is not set")?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    listener.set_nonblocking(true)?;
    state
        .oppas
        .loop_handle
        .insert_source(Generic::new(listener, Interest::READ, Mode::Level), |_, listener, state| {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => state.handle_ipc_client(stream),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) => {
                        warn!("ipc accept failed: {err}");
                        break;
                    }
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| anyhow::anyhow!("inserting the ipc source: {err}"))?;
    info!("ipc listening on {}", path.display());
    Ok(path)
}

/// Longest request line a client may send.
const MAX_REQUEST: usize = 64 * 1024;
/// A client that hasn't sent a full request by then is dropped.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

impl State {
    /// Each client gets its own event source, so a slow or silent one never stalls the
    /// compositor; it is answered once a full line has arrived.
    fn handle_ipc_client(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let mut pending = Vec::new();
        let source = Generic::new(stream, Interest::READ, Mode::Level);
        let inserted = self.oppas.loop_handle.insert_source(source, move |_, stream, state| {
            let stream: &UnixStream = stream;
            let mut chunk = [0u8; 4096];
            loop {
                match (&*stream).read(&mut chunk) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => {
                        pending.extend_from_slice(&chunk[..n]);
                        if let Some(end) = pending.iter().position(|&b| b == b'\n') {
                            let line = String::from_utf8_lossy(&pending[..end]).into_owned();
                            state.answer_ipc(stream, &line);
                            return Ok(PostAction::Remove);
                        }
                        if pending.len() > MAX_REQUEST {
                            return Ok(PostAction::Remove);
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                    Err(_) => return Ok(PostAction::Remove),
                }
            }
        });
        match inserted {
            Ok(token) => {
                let handle = self.oppas.loop_handle.clone();
                let _ = self.oppas.loop_handle.insert_source(Timer::from_duration(REQUEST_TIMEOUT), move |_, _, _| {
                    // Answered clients removed themselves already; their token is stale then.
                    handle.remove(token);
                    TimeoutAction::Drop
                });
            }
            Err(err) => warn!("ipc client source failed: {err}"),
        }
    }

    fn answer_ipc(&mut self, stream: &UnixStream, line: &str) {
        let request = match serde_json::from_str::<Value>(line) {
            Ok(request) => request,
            Err(err) => {
                send_line(stream, &json!({ "ok": false, "error": format!("bad request: {err}") }).to_string());
                return;
            }
        };
        if request.get("query").and_then(Value::as_str) == Some("event-stream") {
            // Keep the connection: it gets a line whenever the state changes. The source owns
            // this handle, so the subscriber list keeps a duplicate.
            let snapshot = self.oppas.ipc_snapshot();
            if send_line(stream, &snapshot.to_string())
                && let Ok(subscriber) = stream.try_clone()
            {
                self.oppas.ipc_subscribers.push(subscriber);
            }
            return;
        }
        if request.get("query").and_then(Value::as_str) == Some("share-pick") {
            self.start_share_pick(stream);
            return;
        }
        let response = self.handle_ipc_request(&request);
        send_line(stream, &response.to_string());
    }

    /// `oppas share-pick`: opens the share picker and keeps the connection to answer with the
    /// choice once it's made (`{"pick": "Monitor: …" | "Window: …" | null}`). The caller going
    /// away closes the picker; a second pick answers the first with nothing.
    fn start_share_pick(&mut self, stream: &UnixStream) {
        let nothing = json!({ "ok": true, "pick": null }).to_string();
        self.oppas.finish_share_pick();
        // A window mapped this very moment gets its identifier first.
        self.oppas.foreign_toplevel_refresh();
        let (Ok(answer), Ok(watch)) = (stream.try_clone(), stream.try_clone()) else {
            send_line(stream, &nothing);
            return;
        };
        self.overlay_action(|lb| {
            lb.open_share_picker();
        });
        let open = matches!(self.oppas.overlay_active().map(|o| &o.kind), Some(crate::wm::overlay::OverlayKind::Share { .. }));
        if !open {
            send_line(stream, &nothing);
            return;
        }
        let token = self
            .oppas
            .loop_handle
            .insert_source(Generic::new(watch, Interest::READ, Mode::Level), |_, stream, state| {
                let stream: &UnixStream = stream;
                let mut chunk = [0u8; 256];
                loop {
                    match (&*stream).read(&mut chunk) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(err) if err.kind() == ErrorKind::Interrupted => {}
                        Err(err) if err.kind() == ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                        Err(_) => break,
                    }
                }
                // The caller went away: nobody to answer, and the picker closes.
                state.oppas.share_pick = None;
                if matches!(state.oppas.overlay_active().map(|o| &o.kind), Some(crate::wm::overlay::OverlayKind::Share { .. })) {
                    state.oppas.close_overlay();
                }
                Ok(PostAction::Remove)
            })
            .ok();
        self.oppas.share_pick = Some(crate::wm::share::PendingSharePick { stream: answer, watch: token, answer: None });
    }

    fn handle_ipc_request(&mut self, request: &Value) -> Value {
        if let Some(action) = request.get("action").and_then(Value::as_str) {
            return match Action::parse(action) {
                Ok(action) => {
                    self.do_action(action, smithay::backend::input::InputTime::now());
                    json!({ "ok": true })
                }
                Err(err) => json!({ "ok": false, "error": format!("{err:#}") }),
            };
        }
        let lb = &self.oppas;
        match request.get("query").and_then(Value::as_str) {
            Some("version") => json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
            Some("pointer") => {
                let pos = lb.pointer_location();
                // The cursor oppas shows itself (resizing, moving), and whether a drag runs.
                let cursor = lb.cursor_override.or(lb.hover_cursor).map(|c| c.name());
                json!({ "ok": true, "pointer": [pos.x, pos.y], "cursor": cursor, "dragging": lb.dragging.is_some() })
            }
            Some("windows") => {
                let captured = lb.captured_windows();
                let windows: Vec<Value> = lb
                    .windows
                    .iter()
                    .map(|w| {
                        let placement = lb.placement(w.id);
                        let visual = placement.map(|p| match p.visual {
                            Visual::Live { .. } => "live",
                            Visual::Strip(_) => "strip",
                            Visual::Hidden => "hidden",
                        });
                        let ws = lb.workspace(w.workspace);
                        let set = ws.and_then(|ws| ws.strip.set_of_window(w.id));
                        let tabs = ws
                            .and_then(|ws| ws.set_of(w.id))
                            .and_then(|s| s.tile_of(w.id).and_then(|t| s.tile(t)))
                            .filter(|t| t.has_tabs())
                            .map(|t| json!({ "tabs": t.windows.iter().map(|id| id.0).collect::<Vec<_>>(), "active": t.active }));
                        json!({
                            "id": w.id.0,
                            "app_id": w.app_id,
                            "title": w.title,
                            "identifier": lb.ext_identifier(w.id),
                            "captured": captured.contains(&w.id),
                            "content_type": crate::handlers::window_content_type(&w.window),
                            "workspace": lb.workspace(w.workspace).map(|ws| ws.name()),
                            "floating": w.floating,
                            "pinned": ws.and_then(|ws| {
                                if ws.pinned_tiles.iter().any(|p| p.id == w.id) {
                                    Some("tile")
                                } else if ws.pinned_floating.contains(&w.id) {
                                    Some("floating")
                                } else {
                                    None
                                }
                            }),
                            "fullscreen": w.fullscreen,
                            "maximized": w.maximized,
                            "focused": lb.focused_window() == Some(w.id),
                            "set": set.map(|i| i + 1),
                            "group": tabs,
                            "visual": visual,
                            "rect": placement.map(|p| [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h]),
                            // What the app itself drew (a tile it won't fit shows it bigger),
                            // and how small it says it can get.
                            "size": [w.window.geometry().size.w, w.window.geometry().size.h],
                            "min_size": [lb.window_min_size(w.id).0, lb.window_min_size(w.id).1],
                            "opacity": w.opacity,
                            "drawn_opacity": lb.see_through(w.id),
                            "moving": lb.animations.is_moving(w.id),
                        })
                    })
                    .collect();
                json!({ "ok": true, "windows": windows })
            }
            Some("workspaces") => {
                let workspaces: Vec<Value> = lb
                    .workspaces
                    .iter()
                    .map(|ws| {
                        json!({
                            "name": ws.name(),
                            "special": matches!(ws.kind, WorkspaceKind::Special(_)),
                            "output": lb.workspace_output(ws.id).map(|o| o.name()),
                            "visible": lb.is_visible(ws.id),
                            "sets": ws.strip.sets.iter().map(|s| json!({
                                "windows": s.windows().map(|id| id.0).collect::<Vec<_>>(),
                                "layout": s.tiling.name(),
                            })).collect::<Vec<_>>(),
                            "current_set": ws.strip.current + 1,
                            // The rail as laid out: pinned boards first (in the island's band
                            // with the menu on), ghosts living in other workspaces.
                            "slots": ws.slots.iter().map(|s| json!({
                                "rect": [s.slot.loc.x, s.slot.loc.y, s.slot.size.w, s.slot.size.h],
                                "pinned": s.pinned,
                                "ghost": s.ghost.and_then(|g| lb.workspace(g)).map(|w| w.name()),
                                "current": s.current,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                json!({ "ok": true, "workspaces": workspaces })
            }
            Some("outputs") => {
                let backend = &self.backend;
                let outputs: Vec<Value> = lb
                    .outputs
                    .iter()
                    .map(|os| {
                        let geo = output_geometry(&os.output);
                        json!({
                            "name": os.output.name(),
                            "geometry": [geo.loc.x, geo.loc.y, geo.size.w, geo.size.h],
                            "scale": os.output.current_scale().fractional_scale(),
                            "workspace": lb.workspace(os.workspace).map(|w| w.name()),
                            "special": os.special.and_then(|s| lb.workspace(s)).map(|w| w.name()),
                            "work_area": [os.work_area.loc.x, os.work_area.loc.y, os.work_area.size.w, os.work_area.size.h],
                            "focused": lb.focused_output.as_ref() == Some(&os.output),
                            "rail": lb.rail_mode(&os.output).name(),
                            "rail_side": lb.rail_side(&os.output).name(),
                            "rail_peek": lb.peek_progress(&os.output),
                            "night": lb.night.outputs.get(&os.output.name()).map(|n| night_json(*n)),
                            "touchscreens": lb.monitors_cx.monitors.iter()
                                .find(|m| m.name == os.output.name())
                                .map(|m| m.touchscreens.clone())
                                .unwrap_or_default(),
                            "touch": lb.touch_enabled(&os.output),
                            "vrr": backend.vrr_info(&os.output),
                            "vrr_wanted": lb.vrr_wanted(&os.output),
                            "island": lb.island_snapshot(&os.output),
                        })
                    })
                    .collect();
                json!({ "ok": true, "outputs": outputs })
            }
            Some("theme") => {
                let theme = &lb.theme;
                let roles: serde_json::Map<String, Value> = crate::theme::Role::ALL
                    .iter()
                    .map(|&role| (role.name().to_string(), json!(theme.palette.get(role).to_hex())))
                    .collect();
                let c = &theme.colors;
                json!({
                    "ok": true,
                    "mode": if theme.palette.dark { "dark" } else { "light" },
                    "roles": roles,
                    "colors": {
                        "accent": c.accent.to_hex(), "on_accent": c.on_accent.to_hex(), "inactive": c.inactive.to_hex(),
                        "bg": c.bg.to_hex(), "fg": c.fg.to_hex(), "dim": c.dim.to_hex(), "highlight": c.highlight.to_hex(),
                        "titlebar": c.titlebar.to_hex(), "warning": c.warning.to_hex(), "special": c.special.to_hex(),
                    },
                })
            }
            Some("panel") => json!({ "ok": true, "panel": lb.panel_snapshot() }),
            Some("services") => json!({ "ok": true, "mode": format!("{:?}", lb.services.mode), "state": lb.services_state }),
            Some("widgets") => json!({ "ok": true, "widgets": lb.widget_list() }),
            Some("night") => {
                let plan = lb.night.plan(&lb.config, chrono::Local::now());
                let time = |t: chrono::DateTime<chrono::Local>| t.to_rfc3339();
                json!({
                    "ok": true,
                    "schedule": lb.config.night.schedule.as_str(),
                    "source": format!("{:?}", plan.source),
                    "active": plan.active,
                    "scheduled": plan.scheduled,
                    "fading": plan.fading,
                    "temperature": plan.temperature,
                    "preview": lb.night.preview,
                    "manual": plan.manual.map(|m| json!({ "on": m.on, "until": m.until.map(time) })),
                    "window": plan.window.map(|(start, end)| [time(start), time(end)]),
                    "next_change": plan.next_change.map(time),
                    "outputs": lb.outputs.iter().map(|os| {
                        let name = os.output.name();
                        json!({
                            "name": name,
                            "night": lb.night.outputs.get(&name).map(|n| night_json(*n)),
                            "applied": lb.night.applied.get(&name),
                        })
                    }).collect::<Vec<_>>(),
                })
            }
            Some("clipboard") => json!({ "ok": true, "clipboard": lb.clipboard_snapshot() }),
            Some("notifications") => json!({ "ok": true, "notifications": lb.notifications_snapshot() }),
            Some("interactions") => {
                let entry = |id: crate::wm::WindowId| {
                    lb.window(id).map(|w| json!({
                        "id": w.id.0,
                        "app_id": w.app_id,
                        "title": w.title,
                        "workspace": lb.workspace(w.workspace).map(|ws| ws.name()),
                    }))
                };
                json!({
                    "ok": true,
                    "interactions": lb.interactions.iter().map(|id| id.0).collect::<Vec<_>>(),
                    "order": lb.recent_windows().into_iter().filter_map(entry).collect::<Vec<_>>(),
                })
            }
            Some("overlay") => json!({ "ok": true, "overlay": lb.overlay_snapshot() }),
            Some("captures") => json!({ "ok": true, "captures": lb.capture_snapshot() }),
            Some("idle") => json!({ "ok": true, "idle": lb.idle_snapshot() }),
            Some("input") => json!({ "ok": true, "input": lb.input_snapshot() }),
            Some("plugins") => {
                let mut snapshot = lb.plugins_snapshot();
                snapshot["ok"] = json!(true);
                snapshot
            }
            Some("focused") => {
                let w = lb.focused_window().and_then(|id| lb.window(id));
                json!({ "ok": true, "window": w.map(|w| json!({ "id": w.id.0, "app_id": w.app_id, "title": w.title })) })
            }
            Some(other) => json!({ "ok": false, "error": format!("unknown query `{other}`") }),
            None => json!({ "ok": false, "error": "expected `action` or `query`" }),
        }
    }
}

/// Writes one response line. Responses are small, so this rarely waits; if the client's buffer
/// is full, it gets a short blocking grace period instead of a half-written line.
fn send_line(stream: &UnixStream, line: &str) -> bool {
    let bytes = format!("{line}\n").into_bytes();
    let mut written = 0;
    while written < bytes.len() {
        match (&*stream).write(&bytes[written..]) {
            Ok(0) => return false,
            Ok(n) => written += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                let blocking = stream.set_nonblocking(false).is_ok()
                    && stream.set_write_timeout(Some(Duration::from_millis(200))).is_ok();
                let finished = blocking && (&*stream).write_all(&bytes[written..]).is_ok();
                let _ = stream.set_nonblocking(true);
                return finished;
            }
            Err(_) => return false,
        }
    }
    true
}

const QUERIES: &[&str] = &[
    "version", "windows", "workspaces", "outputs", "focused", "pointer", "theme", "panel", "widgets", "services", "clipboard", "night",
    "notifications", "interactions", "overlay", "plugins", "captures", "idle", "input", "event-stream",
];

/// What night light does on a monitor.
fn night_json(night: crate::night::OutputNight) -> Value {
    use crate::night::OutputNight;
    match night {
        OutputNight::Applied(kelvin) => json!({ "state": "applied", "temperature": kelvin }),
        OutputNight::Excluded => json!({ "state": "excluded" }),
        OutputNight::NoGamma => json!({ "state": "no-gamma" }),
        OutputNight::Client => json!({ "state": "client" }),
    }
}

impl crate::state::Oppas {
    /// Compact state for event-stream subscribers.
    pub fn ipc_snapshot(&self) -> Value {
        let workspaces: Vec<Value> = self
            .workspaces
            .iter()
            .map(|ws| {
                json!({
                    "name": ws.name(),
                    "special": ws.is_special(),
                    "output": self.workspace_output(ws.id).map(|o| o.name()),
                    "active": self.is_visible(ws.id),
                    "windows": ws.strip.windows().count(),
                    "sets": ws.strip.sets.len(),
                    "current_set": ws.strip.current + 1,
                    "urgent": ws.strip.windows().any(|id| self.window(id).is_some_and(|w| w.urgent)),
                })
            })
            .collect();
        let focused = self.focused_window().and_then(|id| self.window(id)).map(|w| {
            json!({ "id": w.id.0, "app_id": w.app_id, "title": w.title })
        });
        let outputs: Vec<Value> = self
            .outputs
            .iter()
            .map(|o| {
                json!({
                    "name": o.output.name(),
                    "workspace": self.workspace(o.workspace).map(|w| w.name()),
                    "special": o.special.and_then(|s| self.workspace(s)).map(|w| w.name()),
                    "focused": self.focused_output.as_ref() == Some(&o.output),
                })
            })
            .collect();
        json!({ "event": "state", "workspaces": workspaces, "focused": focused, "outputs": outputs, "locked": self.is_locked() })
    }

    /// Sends the state to event-stream subscribers if it changed.
    pub fn ipc_broadcast(&mut self) {
        if self.ipc_subscribers.is_empty() {
            return;
        }
        let snapshot = self.ipc_snapshot();
        if self.ipc_last_snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        let line = format!("{snapshot}\n");
        self.ipc_subscribers.retain(|stream| {
            let mut s = stream;
            s.write_all(line.as_bytes()).is_ok()
        });
        self.ipc_last_snapshot = Some(snapshot);
    }
}

/// `oppas msg [--json] <action…|query>`
/// `oppas share-pick`: what a screencast should show, chosen in the share picker. Prints
/// `Monitor: <output>` or `Window: <identifier>` (what xdg-desktop-portal-wlr's chooser
/// prints), or nothing when cancelled. Waits as long as the picker stays open.
pub fn share_pick_client() -> anyhow::Result<()> {
    let path = match std::env::var_os("OPPAS_SOCKET") {
        Some(path) => PathBuf::from(path),
        None => {
            let display = std::env::var_os("WAYLAND_DISPLAY").context("neither OPPAS_SOCKET nor WAYLAND_DISPLAY is set")?;
            socket_path_for(&display).context("XDG_RUNTIME_DIR is not set")?
        }
    };
    let mut stream = UnixStream::connect(&path).with_context(|| format!("connecting to {}", path.display()))?;
    writeln!(stream, "{}", json!({ "query": "share-pick" }))?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let answer: Value = serde_json::from_str(line.trim()).context("reading the answer")?;
    if let Some(pick) = answer.get("pick").and_then(Value::as_str) {
        println!("{pick}");
    }
    Ok(())
}

pub fn client(args: &[String]) -> anyhow::Result<()> {
    let json_out = args.first().is_some_and(|a| a == "--json" || a == "-j");
    let words: Vec<&str> = args.iter().skip(usize::from(json_out)).map(String::as_str).collect();
    if words.is_empty() || words[0] == "--help" {
        println!("usage: oppas msg [--json] <action>|{}", QUERIES.join("|"));
        println!("example: oppas msg workspace 2; oppas msg board next; oppas msg windows");
        return Ok(());
    }
    let joined = words.join(" ");
    let request = if words.len() == 1 && QUERIES.contains(&words[0]) {
        json!({ "query": words[0] })
    } else {
        Action::parse(&joined)?;
        json!({ "action": joined })
    };
    let path = match std::env::var_os("OPPAS_SOCKET") {
        Some(path) => PathBuf::from(path),
        None => {
            let display = std::env::var_os("WAYLAND_DISPLAY").context("neither OPPAS_SOCKET nor WAYLAND_DISPLAY is set")?;
            socket_path_for(&display).context("XDG_RUNTIME_DIR is not set")?
        }
    };
    let mut stream = UnixStream::connect(&path).with_context(|| format!("connecting to {}", path.display()))?;
    writeln!(stream, "{request}")?;
    if words == ["event-stream"] {
        for line in BufReader::new(&stream).lines() {
            println!("{}", line?);
        }
        return Ok(());
    }
    let mut response = String::new();
    BufReader::new(&stream).read_line(&mut response)?;
    let value: Value = serde_json::from_str(&response).context("bad response")?;
    if value.get("ok") != Some(&Value::Bool(true)) {
        bail!("{}", value.get("error").and_then(Value::as_str).unwrap_or("request failed"));
    }
    if json_out || request.get("query").is_some() {
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}
