//! The session side of power: idle stages, keep-awake, sleeping and waking, session actions.

use std::time::{Duration, Instant};

use super::KeepAwake;
use super::idle::{IdleInput, idle_step};
use crate::services::{LogindCmd, ServiceCmd};
use crate::state::{Lebedia, State};

/// Input right after the screen was turned off by hand (the key's release, the mouse settling)
/// doesn't turn it back on.
const WAKE_GRACE: Duration = Duration::from_millis(1200);
/// The longest sleep waits for the lock screen to be shown (logind's own limit is 5 s).
const SLEEP_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Lock,
    Logout,
    Suspend,
    Reboot,
    PowerOff,
}

impl SessionAction {
    pub fn parse(name: &str) -> Option<SessionAction> {
        Some(match name {
            "lock" => SessionAction::Lock,
            "logout" => SessionAction::Logout,
            "suspend" => SessionAction::Suspend,
            "reboot" => SessionAction::Reboot,
            "poweroff" => SessionAction::PowerOff,
            _ => return None,
        })
    }
}

impl Lebedia {
    /// Whether logind will act for us (a real session, with logind there).
    pub fn can_act(&self) -> bool {
        self.services_state.logind.is_some_and(|l| l.allowed)
    }

    pub fn set_keep_awake(&mut self, level: KeepAwake) {
        if self.keep_awake == level {
            return;
        }
        tracing::info!("keep awake: {level:?}");
        self.keep_awake = level;
        self.apply_keep_awake();
        self.rearm_idle_timer();
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Holds the logind inhibitor that goes with the current level.
    pub fn apply_keep_awake(&mut self) {
        if self.can_act() {
            self.services.send(ServiceCmd::Logind(LogindCmd::Inhibit(self.keep_awake.inhibit_what())));
            self.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(self.config.idle.lock_before_sleep)));
        }
    }

    /// logind says the machine is about to sleep, or just woke up.
    pub fn prepare_for_sleep(&mut self, going: bool) {
        if going {
            tracing::info!("going to sleep");
            if !self.config.idle.lock_before_sleep {
                self.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(false)));
                return;
            }
            let was_locked = self.is_locked();
            self.lock_now();
            // Sleep waits (holding the delay inhibitor) until every lit screen has shown the
            // lock screen, so nothing of the session flashes up on waking; at most this long.
            for os in &mut self.outputs {
                os.lock_presented = was_locked && os.lock_rendered;
            }
            self.sleep_wait = Some(Instant::now() + SLEEP_WAIT);
            let _ = self.loop_handle.insert_source(
                smithay::reexports::calloop::timer::Timer::from_duration(SLEEP_WAIT),
                |_, _, state| {
                    if state.lebedia.sleep_wait.take().is_some() {
                        tracing::warn!("the lock screen didn't show in time; sleeping anyway");
                        state.lebedia.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(false)));
                    }
                    smithay::reexports::calloop::timer::TimeoutAction::Drop
                },
            );
            self.queue_redraw_all();
            self.check_sleep_wait();
        } else {
            tracing::info!("woke up");
            self.last_activity = Instant::now();
            self.sleep_requested = false;
            self.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(self.config.idle.lock_before_sleep)));
            self.loop_handle.insert_idle(|state| state.wake_monitors());
            self.rearm_idle_timer();
            // Whatever changed while asleep.
            self.refresh_weather();
        }
    }

    /// Lets the machine sleep once the lock screen is on every lit screen.
    pub fn check_sleep_wait(&mut self) {
        if self.sleep_wait.is_none() {
            return;
        }
        let shown = self.outputs.iter().all(|o| o.lock_presented || o.lid_off || !self.monitors_active);
        if shown && self.is_locked() {
            tracing::info!("lock screen shown; sleeping");
            self.sleep_wait = None;
            self.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(false)));
        }
    }

    pub fn session_action(&mut self, action: SessionAction) {
        let logind = |cmd| ServiceCmd::Logind(cmd);
        match action {
            SessionAction::Lock => self.lock_now(),
            SessionAction::Logout => self.loop_signal.stop(),
            SessionAction::Suspend | SessionAction::Reboot | SessionAction::PowerOff if !self.can_act() => {
                self.panel_error("Only a session of its own (lebedia on a TTY) can do that.".into());
            }
            SessionAction::Suspend => self.services.send(logind(LogindCmd::Suspend)),
            SessionAction::Reboot => self.services.send(logind(LogindCmd::Reboot)),
            SessionAction::PowerOff => self.services.send(logind(LogindCmd::PowerOff)),
        }
    }

    /// Tells logind whether we're locked (`loginctl` and other tools show it).
    pub fn sync_locked_hint(&mut self) {
        let locked = self.is_locked();
        if self.locked_hint != Some(locked) && self.can_act() {
            self.locked_hint = Some(locked);
            self.services.send(ServiceCmd::Logind(LogindCmd::LockedHint(locked)));
        }
    }

    /// Ignores input wake-ups for a moment after the screens were turned off on purpose.
    pub fn start_wake_grace(&mut self) {
        self.wake_grace_until = Some(Instant::now() + WAKE_GRACE);
    }

    /// Restarts the idle timer, so changed timeouts or holds apply at once.
    pub fn rearm_idle_timer(&mut self) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        if let Some(token) = self.idle_timer.take() {
            self.loop_handle.remove(token);
        }
        let inserted = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, state| TimeoutAction::ToDuration(state.idle_check()));
        match inserted {
            Ok(token) => self.idle_timer = Some(token),
            Err(err) => tracing::warn!("no idle timer: {err}"),
        }
    }
}

impl State {
    /// Runs the idle stages that are due; returns when to look again.
    pub fn idle_check(&mut self) -> Duration {
        let lb = &mut self.lebedia;
        let can_sleep = lb.can_act() && lb.services_state.logind.is_some_and(|l| l.can_suspend);
        let step = idle_step(
            lb.config.idle_timeouts(),
            IdleInput {
                idle_for: lb.last_activity.elapsed(),
                keep_awake: lb.keep_awake,
                client_inhibit: !lb.idle_inhibitors.is_empty(),
                locked: lb.is_locked(),
                screens_on: lb.monitors_active,
                sleep_requested: lb.sleep_requested,
                can_sleep,
            },
        );
        if step.lock {
            tracing::info!("idle: locking");
            lb.lock_now();
        }
        if step.screen_off {
            tracing::info!("idle: turning monitors off");
            lb.monitors_active = false;
            self.backend.set_monitors_active(false);
        }
        if step.sleep {
            tracing::info!("idle: suspending");
            let lb = &mut self.lebedia;
            lb.sleep_requested = true;
            lb.services.send(ServiceCmd::Logind(LogindCmd::Suspend));
        }
        step.next
    }

    /// Input happened: turn the screens back on unless they were just turned off on purpose.
    pub fn wake_monitors(&mut self) {
        let lb = &mut self.lebedia;
        lb.sleep_requested = false;
        if lb.wake_grace_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        lb.wake_grace_until = None;
        if !lb.monitors_active {
            lb.monitors_active = true;
            self.backend.set_monitors_active(true);
            self.lebedia.queue_redraw_all();
        }
    }
}
