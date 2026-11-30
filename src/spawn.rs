//! Starting child processes. Children are reaped through a pidfd in the event loop: no threads,
//! no zombies.

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use tracing::{debug, warn};

use crate::state::Lebedia;

/// Runs `cmd` with `sh -c`. Returns the child's pid, which is also its session id: what it starts
/// shares that session unless it leaves it.
pub fn spawn_shell(lb: &Lebedia, cmd: &str) -> Option<u32> {
    spawn(lb, "/bin/sh", &["-c", cmd])
}

pub fn spawn(lb: &Lebedia, program: &str, args: &[&str]) -> Option<u32> {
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
            let pid = child.id();
            debug!(pid, "spawned {program} {args:?}");
            reap_later(lb, child);
            Some(pid)
        }
        Err(err) => {
            warn!("couldn't spawn {program} {args:?}: {err}");
            None
        }
    }
}

/// The session id in a `/proc/<pid>/stat` line: the fourth field after the `(comm)` (which may
/// hold spaces and parentheses itself).
pub fn parse_session_id(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(3)?.parse().ok()
}

/// The session a process belongs to.
pub fn session_of(pid: u32) -> Option<u32> {
    parse_session_id(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_ids_from_proc_stat() {
        let stat = "4242 (Web Content (x)) S 4100 4242 4100 0 -1 4194560 100 0 0 0";
        assert_eq!(super::parse_session_id(stat), Some(4100));
        assert_eq!(super::parse_session_id("1 (init) S 0 1 1 0"), Some(1));
        assert_eq!(super::parse_session_id("garbage"), None);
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
