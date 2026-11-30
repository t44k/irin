//! Starting child processes. Children are reaped through a pidfd in the event loop: no threads,
//! no zombies.

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use tracing::{debug, warn};

use crate::state::Lebedia;

pub fn spawn_shell(lb: &Lebedia, cmd: &str) {
    spawn(lb, "/bin/sh", &["-c", cmd]);
}

pub fn spawn(lb: &Lebedia, program: &str, args: &[&str]) {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    for (key, value) in session_env(lb) {
        command.env(key, value);
    }
    if lb.xwayland_display.is_none() {
        command.env_remove("DISPLAY");
    }
    // Own session, so the child survives us and doesn't get our terminal's signals; and the
    // priority of an app, not the compositor's (or greetd's).
    unsafe {
        command.pre_exec(|| {
            let _ = rustix::process::setsid();
            crate::priority::for_child();
            Ok(())
        });
    }
    match command.spawn() {
        Ok(child) => {
            debug!(pid = child.id(), "spawned {program} {args:?}");
            reap_later(lb, child);
        }
        Err(err) => warn!("couldn't spawn {program} {args:?}: {err}"),
    }
}

/// Environment every child gets.
pub fn session_env(lb: &Lebedia) -> Vec<(String, String)> {
    let mut env = vec![
        ("WAYLAND_DISPLAY".to_string(), lb.socket_name.to_string_lossy().into_owned()),
        ("XDG_CURRENT_DESKTOP".to_string(), "lebedia".to_string()),
        ("XDG_SESSION_DESKTOP".to_string(), "lebedia".to_string()),
        ("XDG_SESSION_TYPE".to_string(), "wayland".to_string()),
    ];
    if let Some(socket) = crate::ipc::socket_path_for(&lb.socket_name) {
        env.push(("LEBEDIA_SOCKET".to_string(), socket.to_string_lossy().into_owned()));
    }
    if let Some(display) = &lb.xwayland_display {
        env.push(("DISPLAY".to_string(), display.clone()));
    }
    env.extend(lb.config.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    env
}

fn reap_later(lb: &Lebedia, mut child: Child) {
    let pid = rustix::process::Pid::from_child(&child);
    let pidfd: OwnedFd = match rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(err) => {
            // Old kernel: fall back to a thread.
            debug!("pidfd_open failed ({err}), reaping on a thread");
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }
    };
    let source = Generic::new(pidfd, Interest::READ, Mode::Level);
    let res = lb.loop_handle.insert_source(source, move |_, _, _| {
        match child.try_wait() {
            Ok(Some(status)) => {
                debug!(pid = child.id(), %status, "child exited");
                Ok(PostAction::Remove)
            }
            Ok(None) => Ok(PostAction::Continue),
            Err(_) => Ok(PostAction::Remove),
        }
    });
    if let Err(err) = res {
        warn!("couldn't watch child: {err}");
    }
}

/// Best-effort desktop notification (used for config errors).
pub fn notify(summary: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "lebedia", summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            })
        });
}
