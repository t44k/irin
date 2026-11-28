//! `lebedia msg`: a small JSON-lines socket for scripts and tests.
//!
//! Request: `{"action": "workspace 3"}` or `{"query": "windows"}`. Response: one JSON line.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use smithay::reexports::calloop::generic::Generic;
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
    Some(PathBuf::from(runtime).join(format!("lebedia.{name}.sock")))
}

pub fn start(state: &mut State) -> anyhow::Result<PathBuf> {
    let path = socket_path_for(&state.lebedia.socket_name).context("XDG_RUNTIME_DIR is not set")?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    listener.set_nonblocking(true)?;
    state
        .lebedia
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

impl State {
    fn handle_ipc_client(&mut self, stream: UnixStream) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let mut line = String::new();
        let mut reader = BufReader::new(&stream);
        if reader.read_line(&mut line).is_err() {
            return;
        }
        let request = match serde_json::from_str::<Value>(&line) {
            Ok(request) => request,
            Err(err) => {
                let mut stream = &stream;
                let _ = writeln!(stream, "{}", json!({ "ok": false, "error": format!("bad request: {err}") }));
                return;
            }
        };
        if request.get("query").and_then(Value::as_str) == Some("event-stream") {
            // Keep the connection: it gets a line whenever the state changes.
            let _ = stream.set_nonblocking(true);
            let snapshot = self.lebedia.ipc_snapshot();
            let mut s = &stream;
            if writeln!(s, "{snapshot}").is_ok() {
                self.lebedia.ipc_subscribers.push(stream);
            }
            return;
        }
        let response = self.handle_ipc_request(&request);
        let mut stream = &stream;
        let _ = writeln!(stream, "{response}");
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
        let lb = &self.lebedia;
        match request.get("query").and_then(Value::as_str) {
            Some("version") => json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
            Some("windows") => {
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
                            "workspace": lb.workspace(w.workspace).map(|ws| ws.name()),
                            "floating": w.floating,
                            "fullscreen": w.fullscreen,
                            "maximized": w.maximized,
                            "focused": lb.focused_window() == Some(w.id),
                            "set": set.map(|i| i + 1),
                            "group": tabs,
                            "visual": visual,
                            "rect": placement.map(|p| [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h]),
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
                        })
                    })
                    .collect();
                json!({ "ok": true, "workspaces": workspaces })
            }
            Some("outputs") => {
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
                        })
                    })
                    .collect();
                json!({ "ok": true, "outputs": outputs })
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

const QUERIES: &[&str] = &["version", "windows", "workspaces", "outputs", "focused", "event-stream"];

impl crate::state::Lebedia {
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

/// `lebedia msg [--json] <action…|query>`
pub fn client(args: &[String]) -> anyhow::Result<()> {
    let json_out = args.first().is_some_and(|a| a == "--json" || a == "-j");
    let words: Vec<&str> = args.iter().skip(usize::from(json_out)).map(String::as_str).collect();
    if words.is_empty() || words[0] == "--help" {
        println!("usage: lebedia msg [--json] <action>|{}", QUERIES.join("|"));
        println!("example: lebedia msg workspace 2; lebedia msg stage cycle-next; lebedia msg windows");
        return Ok(());
    }
    let joined = words.join(" ");
    let request = if words.len() == 1 && QUERIES.contains(&words[0]) {
        json!({ "query": words[0] })
    } else {
        Action::parse(&joined)?;
        json!({ "action": joined })
    };
    let path = match std::env::var_os("LEBEDIA_SOCKET") {
        Some(path) => PathBuf::from(path),
        None => {
            let display = std::env::var_os("WAYLAND_DISPLAY").context("neither LEBEDIA_SOCKET nor WAYLAND_DISPLAY is set")?;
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
