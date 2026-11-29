//! logind: suspend, reboot and power off; the keep-awake inhibitor; the sleep delay that lets
//! the screen lock first; and our session's lock signals and hints.
//!
//! Only a real session (lebedia on a TTY) acts on the machine. A nested or headless lebedia
//! still reports what the machine could do, but refuses to do it.

use std::os::fd::AsFd;

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::zvariant::{OwnedFd, OwnedObjectPath};

use super::state::LogindState;
use super::ServiceEvent;

const SERVICE: &str = "org.freedesktop.login1";

#[derive(Debug, Clone, PartialEq)]
pub enum LogindCmd {
    /// Holds this block inhibitor (`sleep`, `idle:sleep`, …) instead of the current one.
    Inhibit(Option<&'static str>),
    /// Holds (or releases) the delay inhibitor that gives the lock screen time before sleep.
    SleepDelay(bool),
    Suspend,
    Reboot,
    PowerOff,
    LockedHint(bool),
}

async fn inhibit(manager: &zbus::Proxy<'_>, what: &str, why: &str, mode: &str) -> anyhow::Result<OwnedFd> {
    let fd: OwnedFd = manager.call("Inhibit", &(what, "lebedia", why, mode)).await.with_context(|| format!("inhibiting {what}"))?;
    // A child spawned later must not keep the inhibitor alive after we let it go.
    rustix::io::fcntl_setfd(fd.as_fd(), rustix::io::FdFlags::CLOEXEC).context("marking the inhibitor close-on-exec")?;
    Ok(fd)
}

async fn can(manager: &zbus::Proxy<'_>, method: &str) -> bool {
    // "yes", or "challenge" (allowed after authentication), are usable; "no" and "na" aren't.
    manager.call::<_, _, String>(method, &()).await.is_ok_and(|answer| answer == "yes" || answer == "challenge")
}

pub async fn run(
    connection: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<LogindCmd>,
    real: bool,
) -> anyhow::Result<()> {
    let manager = zbus::Proxy::new(&connection, SERVICE, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
    let state = LogindState {
        allowed: real,
        can_suspend: can(&manager, "CanSuspend").await,
        can_reboot: can(&manager, "CanReboot").await,
        can_poweroff: can(&manager, "CanPowerOff").await,
    };
    events.send(ServiceEvent::Logind(state)).context("lebedia is gone")?;

    // Our own session: only when we are one (a nested lebedia lives in another compositor's).
    let session = if real {
        let path: OwnedObjectPath = manager.call("GetSessionByPID", &(std::process::id(),)).await.context("finding our session")?;
        Some(zbus::Proxy::new(&connection, SERVICE, path, "org.freedesktop.login1.Session").await?)
    } else {
        None
    };
    let mut prepare = manager.receive_signal("PrepareForSleep").await?;
    let (mut locks, mut unlocks) = match &session {
        Some(session) => (Some(session.receive_signal("Lock").await?), Some(session.receive_signal("Unlock").await?)),
        None => (None, None),
    };
    let mut block: Option<OwnedFd> = None;
    let mut delay: Option<OwnedFd> = None;

    enum Next {
        Sleep(Option<bool>),
        Lock,
        Unlock,
        Request(Option<LogindCmd>),
    }
    loop {
        let sleep = async {
            let message = prepare.next().await;
            Next::Sleep(message.and_then(|m| m.body().deserialize::<bool>().ok()))
        };
        let lock = async {
            match &mut locks {
                Some(stream) => {
                    stream.next().await;
                    Next::Lock
                }
                None => std::future::pending().await,
            }
        };
        let unlock = async {
            match &mut unlocks {
                Some(stream) => {
                    stream.next().await;
                    Next::Unlock
                }
                None => std::future::pending().await,
            }
        };
        let request = async { Next::Request(requests.recv().await.ok()) };
        match sleep.or(lock).or(unlock).or(request).await {
            Next::Sleep(None) => anyhow::bail!("logind went away"),
            Next::Sleep(Some(going)) => {
                events.send(ServiceEvent::PrepareForSleep(going)).context("lebedia is gone")?;
            }
            Next::Lock => {
                events.send(ServiceEvent::SessionLock).context("lebedia is gone")?;
            }
            // Unlocking skips the password, so `loginctl unlock-session` is only noted.
            Next::Unlock => tracing::info!("logind asked to unlock the session; the lock screen stays"),
            Next::Request(None) => return Ok(()),
            Next::Request(Some(cmd)) => {
                let what = format!("{cmd:?}");
                let result: anyhow::Result<()> = async {
                    if !real {
                        anyhow::bail!("only in a session of its own (lebedia on a TTY)");
                    }
                    match cmd {
                        LogindCmd::Inhibit(None) => block = None,
                        // The new one first, so nothing slips through in between.
                        LogindCmd::Inhibit(Some(what)) => block = Some(inhibit(&manager, what, "Keep awake", "block").await?),
                        LogindCmd::SleepDelay(true) => {
                            if delay.is_none() {
                                delay = Some(inhibit(&manager, "sleep", "Lock the screen first", "delay").await?);
                            }
                        }
                        LogindCmd::SleepDelay(false) => delay = None,
                        LogindCmd::Suspend => manager.call::<_, _, ()>("Suspend", &(false,)).await?,
                        LogindCmd::Reboot => manager.call::<_, _, ()>("Reboot", &(false,)).await?,
                        LogindCmd::PowerOff => manager.call::<_, _, ()>("PowerOff", &(false,)).await?,
                        LogindCmd::LockedHint(locked) => {
                            if let Some(session) = &session {
                                session.call::<_, _, ()>("SetLockedHint", &(locked,)).await?;
                            }
                        }
                    }
                    Ok(())
                }
                .await;
                if let Err(err) = result {
                    let _ = events.send(ServiceEvent::Failed { what, error: format!("{err:#}") });
                }
            }
        }
    }
}
