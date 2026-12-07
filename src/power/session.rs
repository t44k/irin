//! The session side of power: idle stages, keep-awake, sleeping and waking, session actions.

use std::time::{Duration, Instant};

use super::KeepAwake;
use super::awake::{ACTIVITY_WAIT, HOLD_CHECK};
use super::idle::{IdleInput, idle_step};
use crate::services::state::ChargeState;
use crate::services::{LogindCmd, ServiceCmd};
use crate::state::{Oppas, State};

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

/// On battery (not on the charger) at or below `threshold` percent; 0 never is.
fn battery_low(threshold: u8, percent: f64, state: ChargeState) -> bool {
    threshold > 0 && matches!(state, ChargeState::Discharging | ChargeState::Empty) && percent <= f64::from(threshold)
}

impl Oppas {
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
        self.check_battery_sleep();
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
                    if state.oppas.sleep_wait.take().is_some() {
                        tracing::warn!("the lock screen didn't show in time; sleeping anyway");
                        state.oppas.services.send(ServiceCmd::Logind(LogindCmd::SleepDelay(false)));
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
            // Keep awake let go of its inhibitor if the battery sent us to sleep.
            self.apply_keep_awake();
            self.loop_handle.insert_idle(|state| state.wake_monitors());
            self.rearm_idle_timer();
            // Whatever changed while asleep.
            self.refresh_weather();
            self.rearm_night_timer();
        }
    }

    /// Keep-awake holds sleep off, but on battery at or below `[idle] battery_sleep` percent the
    /// machine sleeps anyway: once, until it charges or climbs back above.
    pub fn check_battery_sleep(&mut self) {
        let threshold = self.config.idle.battery_sleep.min(100);
        let Some(battery) = self.services_state.battery.as_ref() else { return };
        if !battery_low(threshold, battery.percent, battery.state) {
            self.battery_slept = false;
            return;
        }
        if self.battery_slept || !self.keep_awake.holds_sleep() || !self.can_act() {
            return;
        }
        self.battery_slept = true;
        tracing::info!("battery at {:.0}% (sleeps at {threshold}%) and kept awake: sleeping anyway", battery.percent);
        // Our own inhibitor would hold it back; it's taken again on waking.
        self.services.send(ServiceCmd::Logind(LogindCmd::Inhibit(None)));
        self.services.send(ServiceCmd::Logind(LogindCmd::Suspend));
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
                self.panel_error("Only a session of its own (oppas on a TTY) can do that.".into());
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

    /// The user is there (input, an app saying so): the idle stages start over.
    pub fn note_activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
        self.last_activity = Instant::now();
    }

    /// The session was unlocked (a password, a fingerprint, an outside locker): that's the user
    /// there, though no key may have been pressed, so screen-off and sleep start over too.
    pub fn unlocked_by_user(&mut self) {
        self.note_activity();
        self.sleep_requested = false;
        self.rearm_idle_timer();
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
        let lb = &mut self.oppas;
        let can_sleep = lb.can_act() && lb.services_state.logind.is_some_and(|l| l.can_suspend);
        lb.refresh_awake();
        let idle = lb.last_activity.elapsed();
        // A hold that ended counts like activity: the stages count from its end.
        let since = |held: Option<Instant>| held.map_or(idle, |at| idle.min(at.elapsed()));
        let hold = lb.awake.hold.clone();
        let step = idle_step(
            lb.config.idle_timeouts(),
            IdleInput {
                idle_for: since(lb.awake.display_held),
                sleep_idle_for: since(lb.awake.sleep_held),
                keep_awake: lb.keep_awake,
                hold_display: !lb.idle_inhibitors.is_empty() || hold.as_ref().is_some_and(|h| h.kind.holds_display()),
                hold_sleep: hold.is_some(),
                locked: lb.is_locked(),
                screens_on: lb.monitors_active,
                sleep_requested: lb.sleep_requested,
                can_sleep,
            },
        );
        // Before a stage, a look at PipeWire for what apps do without asking (a camera, a
        // call, sound playing): the stage waits a moment for the answer.
        if (step.lock || step.screen_off || step.sleep) && lb.awake.fresh_activity().is_none() {
            let waiting = lb.awake.asked.is_some_and(|at| at.elapsed() < ACTIVITY_WAIT);
            if lb.awake.asked.is_none() || waiting {
                lb.ask_activity();
                return Duration::from_millis(500);
            }
            // No answer in time: on without it.
            lb.awake.asked = None;
        }
        // While something holds, it's looked at again regularly: its end restarts the clocks,
        // and a call can turn into a video call.
        let mut next = step.next;
        // The keyboard's backlight goes off after a while without input.
        if let Some(wait) = lb.kbd_backlight_idle() {
            next = next.min(wait.max(Duration::from_millis(250)));
        }
        if hold.is_some() {
            next = next.min(HOLD_CHECK);
            if lb.awake.wants_activity() && lb.awake.activity.as_ref().is_none_or(|(at, _)| at.elapsed() >= HOLD_CHECK) {
                lb.ask_activity();
            }
        }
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
            let lb = &mut self.oppas;
            lb.sleep_requested = true;
            lb.services.send(ServiceCmd::Logind(LogindCmd::Suspend));
        }
        next
    }

    /// Input happened: turn the screens back on unless they were just turned off on purpose.
    pub fn wake_monitors(&mut self) {
        let lb = &mut self.oppas;
        lb.sleep_requested = false;
        if lb.wake_grace_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        lb.wake_grace_until = None;
        if !lb.monitors_active {
            lb.monitors_active = true;
            self.backend.set_monitors_active(true);
            self.oppas.queue_redraw_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_battery_counts_only_off_the_charger() {
        assert!(battery_low(15, 15.0, ChargeState::Discharging));
        assert!(battery_low(15, 3.0, ChargeState::Empty));
        assert!(!battery_low(15, 15.4, ChargeState::Discharging));
        assert!(!battery_low(15, 10.0, ChargeState::Charging));
        assert!(!battery_low(15, 10.0, ChargeState::NotCharging));
        assert!(!battery_low(0, 1.0, ChargeState::Discharging), "0 turns it off");
    }
}
