mod backend;
mod pacing;
mod capture;
mod clipboard;
mod clipview;
mod config;
mod cursor;
mod handlers;
mod input;
mod ipc;
mod layout;
mod oppmenu;
mod night;
mod paths;
mod power;
mod priority;
mod protocols;
mod render;
mod secret;
mod services;
mod screenshot;
mod spawn;
mod state;
mod theme;
mod ui;
mod wm;
mod xwayland;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::wayland::socket::ListeningSocketSource;
use tracing::{info, warn};

use crate::backend::Backend;
use crate::config::Config;
use crate::config::keys::ModKey;
use crate::state::State;

const USAGE: &str = "\
oppas: a Wayland compositor built around a Stage Manager-style layout

usage:
  oppas [--backend udev|winit|headless] [--config PATH] [--autostart|--no-autostart]
          [--no-export-env]
  oppas msg [--json] <action>|version|windows|workspaces|outputs|focused|pointer|theme|panel|widgets|services
  oppas validate [PATH]
  oppas share-pick    pick a screen or window to share (xdg-desktop-portal-wlr's chooser_cmd)

The backend defaults to winit (nested, Mod = Alt) inside another Wayland or X11 session and to
udev (DRM/KMS) on a TTY. Nested sessions skip `autostart` unless --autostart is given.
--no-export-env keeps the systemd/D-Bus environment untouched (for trying oppas on another
TTY while a different session keeps running).
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("msg") => ipc::client(&args[1..]),
        Some("share-pick") => ipc::share_pick_client(),
        Some("validate") => validate(args.get(1)),
        Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("oppas {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => run(&args),
    };
    if let Err(err) = result {
        eprintln!("oppas: {err:#}");
        std::process::exit(1);
    }
}

fn validate(path: Option<&String>) -> anyhow::Result<()> {
    let path = path.map(PathBuf::from).unwrap_or_else(config::default_path);
    let config = Config::load(&path, None)?;
    // oppas runs with these left out; here they're errors.
    if !config.compiled.problems.is_empty() {
        anyhow::bail!("{}:\n  {}", path.display(), config.compiled.problems.join("\n  "));
    }
    println!(
        "{}: ok ({} binds, {} window rules, {} notification rules, {} gestures)",
        path.display(),
        config.compiled.binds.len(),
        config.compiled.rules.len(),
        config.compiled.notify_rules.len() + config.notifications.app.len(),
        config.compiled.gestures.len()
    );
    Ok(())
}

struct Options {
    backend: Option<String>,
    config: Option<PathBuf>,
    autostart: Option<bool>,
    export_env: bool,
}

fn parse_options(args: &[String]) -> anyhow::Result<Options> {
    let mut options = Options { backend: None, config: None, autostart: None, export_env: true };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--backend" => options.backend = Some(it.next().context("--backend needs a value")?.clone()),
            "--config" => options.config = Some(PathBuf::from(it.next().context("--config needs a value")?)),
            "--autostart" => options.autostart = Some(true),
            "--no-autostart" => options.autostart = Some(false),
            "--no-export-env" => options.export_env = false,
            other => bail!("unknown argument `{other}`\n\n{USAGE}"),
        }
    }
    Ok(options)
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_env("OPPAS_LOG")
        .or_else(|_| EnvFilter::try_from_default_env())
        .unwrap_or_else(|_| EnvFilter::new("info"));
    use std::io::IsTerminal;
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();
}

fn run(args: &[String]) -> anyhow::Result<()> {
    let options = parse_options(args)?;
    init_logging();

    let headless = options.backend.as_deref() == Some("headless");
    let nested = match options.backend.as_deref() {
        Some("winit" | "headless") => true,
        Some("udev") => false,
        Some(other) => bail!("unknown backend `{other}` (udev, winit or headless)"),
        None => std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some(),
    };
    let mod_override = nested.then_some(ModKey::Alt);

    let config_path = options.config.unwrap_or_else(config::default_path);
    config::ensure_exists(&config_path);
    let config = match Config::load(&config_path, mod_override) {
        Ok(config) => {
            if !config.compiled.problems.is_empty() {
                spawn::notify("oppas: left out of the config", &config.compiled.problems.join("\n"));
            }
            config
        }
        Err(err) => {
            warn!("{err:#}; using the built-in default config");
            spawn::notify("oppas: config error", &format!("{err:#}"));
            Config::parse(config::DEFAULT_CONFIG, mod_override).expect("default config is valid")
        }
    };

    // Before any thread starts: they inherit it (and go back to normal themselves).
    if !nested {
        priority::raise(config.general.nice, config.general.realtime);
    }

    let mut event_loop: EventLoop<'static, State> = EventLoop::try_new()?;
    let display: Display<State> = Display::new()?;
    let dh = display.handle();

    let socket = ListeningSocketSource::new_auto()?;
    let socket_name = socket.socket_name().to_os_string();
    event_loop
        .handle()
        .insert_source(socket, |stream, _, state| state.oppas.insert_client(stream))
        .map_err(|err| anyhow::anyhow!("inserting the socket source: {err}"))?;
    event_loop
        .handle()
        .insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state| {
            // SAFETY: the display is never dropped while the source exists.
            unsafe {
                display.get_mut().dispatch_clients(state).unwrap();
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| anyhow::anyhow!("inserting the display source: {err}"))?;
    info!(socket = %socket_name.to_string_lossy(), nested, "starting oppas {}", env!("CARGO_PKG_VERSION"));

    let mut state = if headless {
        let backend = backend::headless::HeadlessBackend::new()?;
        let mut state = State::new(
            Backend::Headless(backend),
            dh,
            event_loop.handle(),
            event_loop.get_signal(),
            socket_name.clone(),
            config,
            config_path.clone(),
            mod_override,
        );
        backend::headless::finish_init(&mut state)?;
        state
    } else if nested {
        let (backend, winit) = backend::winit::WinitBackend::new()?;
        let mut state = State::new(
            Backend::Winit(backend),
            dh,
            event_loop.handle(),
            event_loop.get_signal(),
            socket_name.clone(),
            config,
            config_path.clone(),
            mod_override,
        );
        backend::winit::finish_init(&mut state, winit, &event_loop)?;
        state
    } else {
        backend::udev::init(&event_loop, dh, socket_name.clone(), config, config_path.clone())?
    };

    // libinput reports lid changes only; a lid already closed at startup comes from ACPI.
    if matches!(state.backend, Backend::Udev(_)) && power::lid::acpi_lid_closed() == Some(true) {
        state.on_lid(true);
    }

    let animations = state.oppas.config.animations.clone();
    state.oppas.animations.configure(&animations);

    let ipc_path = match ipc::start(&mut state) {
        Ok(path) => Some(path),
        Err(err) => {
            warn!("ipc disabled: {err:#}");
            None
        }
    };
    if let Err(err) = watch_config(&mut state) {
        warn!("config hot-reload disabled: {err:#}");
    }

    if !nested && options.export_env {
        export_session_env(&state);
    }
    if !headless {
        xwayland::start(&mut state.oppas);
    }
    let autostart = options.autostart.unwrap_or(!nested);
    if autostart {
        for cmd in state.oppas.config.autostart.clone() {
            spawn::spawn_shell(&state.oppas, &cmd);
        }
        // Started into a special workspace (the scratchboard), without showing it.
        let now = std::time::Instant::now();
        for special in state.oppas.config.special.clone() {
            for cmd in &special.autostart {
                if let Some(session) = spawn::spawn_shell(&state.oppas, cmd) {
                    state.oppas.pending_autostart.push((session, special.name.clone(), now));
                }
            }
        }
    }

    event_loop.run(None, &mut state, |state| state.refresh_and_flush())?;
    // Whatever the reason for leaving, the notification and clipboard histories get written.
    state.oppas.save_history();
    state.oppas.save_clipboard();

    if let Some(path) = ipc_path {
        let _ = std::fs::remove_file(path);
    }
    info!("bye");
    Ok(())
}

/// Lets D-Bus activated services and systemd user units (portals!) find this session. Portals
/// still running from an earlier session (the systemd user manager outlives a login) are
/// restarted once that's done: they chose their backends by the desktop they started under and
/// talk to its display, so screen sharing would go nowhere. Ones not running start on demand.
fn export_session_env(state: &State) {
    let mut args = vec!["-c".to_string(), PORTAL_RESTART.to_string(), "sh".to_string(), "--systemd".to_string()];
    for (key, value) in spawn::session_env(&state.oppas) {
        if matches!(
            key.as_str(),
            "WAYLAND_DISPLAY" | "XDG_CURRENT_DESKTOP" | "XDG_SESSION_TYPE" | "XDG_SESSION_DESKTOP" | "DISPLAY" | "OPPAS_SOCKET"
        ) {
            args.push(format!("{key}={value}"));
        }
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    spawn::spawn(&state.oppas, "sh", &args);
}

/// The environment goes to D-Bus and systemd first, then the portals that were running restart
/// with it (`try-restart` leaves the others alone).
const PORTAL_RESTART: &str = "dbus-update-activation-environment \"$@\" && \
    systemctl --user try-restart xdg-desktop-portal.service xdg-desktop-portal-wlr.service xdg-desktop-portal-gtk.service";

/// Reloads the config shortly after it changes on disk (editors save in several steps).
fn watch_config(state: &mut State) -> anyhow::Result<()> {
    use inotify::{Inotify, WatchMask};
    let path = state.oppas.config_path.clone();
    let dir = path.parent().context("config path has no directory")?.to_path_buf();
    let file_name = path.file_name().context("config path has no file name")?.to_os_string();
    let inotify = Inotify::init()?;
    inotify
        .watches()
        .add(&dir, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO | WatchMask::CREATE)
        .with_context(|| format!("watching {}", dir.display()))?;

    let pending = std::rc::Rc::new(std::cell::Cell::new(false));
    state
        .oppas
        .loop_handle
        .clone()
        .insert_source(Generic::new(inotify, Interest::READ, Mode::Level), move |_, inotify, state| {
            let mut buffer = [0u8; 4096];
            // SAFETY: the inotify fd is never dropped while the source exists.
            let inotify = unsafe { inotify.get_mut() };
            let mut relevant = false;
            while let Ok(events) = inotify.read_events(&mut buffer) {
                let mut any = false;
                for event in events {
                    any = true;
                    relevant |= event.name == Some(file_name.as_os_str());
                }
                if !any {
                    break;
                }
            }
            if relevant && !pending.get() {
                pending.set(true);
                let pending = pending.clone();
                let _ = state.oppas.loop_handle.insert_source(
                    Timer::from_duration(Duration::from_millis(150)),
                    move |_, _, state| {
                        pending.set(false);
                        state.reload_config();
                        TimeoutAction::Drop
                    },
                );
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| anyhow::anyhow!("inserting the inotify source: {err}"))?;
    Ok(())
}
