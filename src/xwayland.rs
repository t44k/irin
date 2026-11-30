//! X11 apps through xwayland-satellite, which runs as an ordinary Wayland client. It is started
//! once at startup and restarted if it dies (with backoff, giving up if it keeps crashing).

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use tracing::{info, warn};

use crate::state::{Lebedia, State};

pub struct Satellite {
    program: PathBuf,
    display: u32,
    started: Instant,
    crashes: u32,
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|p| p.is_file())
}

/// The first X display number with neither a socket nor a lock file.
fn free_display() -> Option<u32> {
    (1..64).find(|n| {
        !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
    })
}

pub fn start(lb: &mut Lebedia) {
    if !lb.config.xwayland.enabled {
        return;
    }
    let Some(program) = find_in_path(&lb.config.xwayland.path) else {
        info!("{} not found; X11 apps won't run (install xwayland-satellite)", lb.config.xwayland.path);
        return;
    };
    let Some(display) = free_display() else {
        warn!("no free X display number");
        return;
    };
    lb.xwayland_display = Some(format!(":{display}"));
    let satellite = Satellite { program, display, started: Instant::now(), crashes: 0 };
    run(lb, satellite);
}

fn run(lb: &mut Lebedia, mut satellite: Satellite) {
    satellite.started = Instant::now();
    let mut command = Command::new(&satellite.program);
    command
        .arg(format!(":{}", satellite.display))
        .env("WAYLAND_DISPLAY", &lb.socket_name)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            crate::priority::for_child();
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            warn!("couldn't start xwayland-satellite: {err}");
            lb.xwayland_display = None;
            return;
        }
    };
    info!(display = satellite.display, pid = child.id(), "xwayland-satellite started");
    let pidfd: OwnedFd = match rustix::process::pidfd_open(
        rustix::process::Pid::from_child(&child),
        rustix::process::PidfdFlags::empty(),
    ) {
        Ok(fd) => fd,
        Err(err) => {
            warn!("pidfd_open failed ({err}); xwayland-satellite won't be restarted");
            std::thread::spawn(move || child.wait());
            return;
        }
    };
    let mut satellite = Some(satellite);
    let res = lb.loop_handle.insert_source(Generic::new(pidfd, Interest::READ, Mode::Level), move |_, _, state| {
        let Ok(Some(status)) = child.try_wait() else { return Ok(PostAction::Continue) };
        let Some(mut sat) = satellite.take() else { return Ok(PostAction::Remove) };
        if sat.started.elapsed() < Duration::from_secs(10) {
            sat.crashes += 1;
        } else {
            sat.crashes = 0;
        }
        if sat.crashes >= 3 {
            warn!("xwayland-satellite keeps exiting ({status}); giving up");
            state.lebedia.xwayland_display = None;
            return Ok(PostAction::Remove);
        }
        warn!("xwayland-satellite exited ({status}); restarting");
        let delay = Duration::from_secs(u64::from(sat.crashes));
        let mut sat = Some(sat);
        let _ = state.lebedia.loop_handle.insert_source(Timer::from_duration(delay), move |_, _, state: &mut State| {
            if let Some(sat) = sat.take() {
                run(&mut state.lebedia, sat);
            }
            TimeoutAction::Drop
        });
        Ok(PostAction::Remove)
    });
    if let Err(err) = res {
        warn!("couldn't watch xwayland-satellite: {err}");
    }
}
