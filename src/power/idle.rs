//! When the idle stages (lock, screen off, sleep) are due.

use std::time::Duration;

use super::KeepAwake;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timeouts {
    pub lock: Option<Duration>,
    pub screen_off: Option<Duration>,
    pub sleep: Option<Duration>,
}

#[derive(Debug, Clone, Copy)]
pub struct IdleInput {
    /// Since the last activity, or since something last kept the screen on, if later.
    pub idle_for: Duration,
    /// The same for sleep: since the last activity, or since anything last kept it awake.
    pub sleep_idle_for: Duration,
    pub keep_awake: KeepAwake,
    /// Something keeps the screen on: a video playing, a video call, an app's idle inhibitor.
    pub hold_display: bool,
    /// Something keeps the machine up, not the screen: audio playing, a call.
    pub hold_sleep: bool,
    pub locked: bool,
    pub screens_on: bool,
    /// Sleep was already asked for since the last activity.
    pub sleep_requested: bool,
    /// Whether sleeping is possible at all here (logind is there, not a nested session).
    pub can_sleep: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdleStep {
    pub lock: bool,
    pub screen_off: bool,
    pub sleep: bool,
    /// When to look again.
    pub next: Duration,
}

/// What's due now and when to check again. Screen holds (video) and Monitors hold everything;
/// sleep holds (audio, calls), Machine and Lid hold only sleep.
pub fn idle_step(t: Timeouts, i: IdleInput) -> IdleStep {
    let hold_display = i.hold_display || i.keep_awake.holds_display();
    let hold_sleep = hold_display || i.hold_sleep || i.keep_awake.holds_sleep() || !i.can_sleep;
    let mut next = Duration::from_secs(60);
    let mut due = |timeout: Option<Duration>, idle_for: Duration, pending: bool, held: bool| match timeout {
        Some(t) if pending && !held => {
            if idle_for >= t {
                true
            } else {
                next = next.min(t - idle_for);
                false
            }
        }
        _ => false,
    };
    let lock = due(t.lock, i.idle_for, !i.locked, hold_display);
    let screen_off = due(t.screen_off, i.idle_for, i.screens_on, hold_display);
    let sleep = due(t.sleep, i.sleep_idle_for, !i.sleep_requested, hold_sleep);
    IdleStep { lock, screen_off, sleep, next: next.max(Duration::from_millis(250)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(idle: u64) -> IdleInput {
        IdleInput {
            idle_for: Duration::from_secs(idle),
            sleep_idle_for: Duration::from_secs(idle),
            keep_awake: KeepAwake::Off,
            hold_display: false,
            hold_sleep: false,
            locked: false,
            screens_on: true,
            sleep_requested: false,
            can_sleep: true,
        }
    }

    const T: Timeouts = Timeouts {
        lock: Some(Duration::from_secs(600)),
        screen_off: Some(Duration::from_secs(660)),
        sleep: Some(Duration::from_secs(900)),
    };

    #[test]
    fn stages_come_in_turn() {
        let step = idle_step(T, input(100));
        assert_eq!((step.lock, step.screen_off, step.sleep), (false, false, false));
        assert_eq!(step.next, Duration::from_secs(60), "never sleeps longer than a minute");
        let step = idle_step(T, input(590));
        assert_eq!(step.next, Duration::from_secs(10));
        let step = idle_step(T, input(600));
        assert!(step.lock && !step.screen_off);
        assert_eq!(step.next, Duration::from_secs(60));
        let step = idle_step(T, IdleInput { locked: true, ..input(661) });
        assert!(!step.lock && step.screen_off && !step.sleep);
        let step = idle_step(T, IdleInput { locked: true, screens_on: false, ..input(900) });
        assert!(step.sleep);
        let step = idle_step(T, IdleInput { locked: true, screens_on: false, sleep_requested: true, ..input(2000) });
        assert!(!step.sleep, "asked once until there's activity again");
    }

    #[test]
    fn keep_awake_and_inhibitors_hold_stages() {
        let monitors = idle_step(T, IdleInput { keep_awake: KeepAwake::Monitors, ..input(1000) });
        assert_eq!((monitors.lock, monitors.screen_off, monitors.sleep), (false, false, false));
        let machine = idle_step(T, IdleInput { keep_awake: KeepAwake::Machine, ..input(1000) });
        assert_eq!((machine.lock, machine.screen_off, machine.sleep), (true, true, false));
        let lid = idle_step(T, IdleInput { keep_awake: KeepAwake::Lid, ..input(1000) });
        assert!(!lid.sleep && lid.lock);
        let video = idle_step(T, IdleInput { hold_display: true, ..input(1000) });
        assert_eq!((video.lock, video.screen_off, video.sleep), (false, false, false));
        // Audio or a call: the screen locks and goes off, the machine stays up.
        let audio = idle_step(T, IdleInput { hold_sleep: true, ..input(1000) });
        assert_eq!((audio.lock, audio.screen_off, audio.sleep), (true, true, false));
        let nested = idle_step(T, IdleInput { can_sleep: false, ..input(1000) });
        assert!(nested.lock && !nested.sleep);
        // Once the music stops, sleep counts from then.
        let after = idle_step(T, IdleInput { locked: true, screens_on: false, sleep_idle_for: Duration::from_secs(300), ..input(5000) });
        assert!(!after.sleep);
        assert_eq!(after.next, Duration::from_secs(60));
        let off = idle_step(Timeouts::default(), input(100_000));
        assert_eq!(off, IdleStep { next: Duration::from_secs(60), ..IdleStep::default() });
    }
}
