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
    pub idle_for: Duration,
    pub keep_awake: KeepAwake,
    /// A client asked to stay awake (a video playing).
    pub client_inhibit: bool,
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

/// What's due now and when to check again. Client inhibitors and Monitors hold everything;
/// Machine and Lid hold only sleep.
pub fn idle_step(t: Timeouts, i: IdleInput) -> IdleStep {
    let hold_display = i.client_inhibit || i.keep_awake.holds_display();
    let hold_sleep = hold_display || i.keep_awake.holds_sleep() || !i.can_sleep;
    let mut next = Duration::from_secs(60);
    let mut due = |timeout: Option<Duration>, pending: bool, held: bool| match timeout {
        Some(t) if pending && !held => {
            if i.idle_for >= t {
                true
            } else {
                next = next.min(t - i.idle_for);
                false
            }
        }
        _ => false,
    };
    let lock = due(t.lock, !i.locked, hold_display);
    let screen_off = due(t.screen_off, i.screens_on, hold_display);
    let sleep = due(t.sleep, !i.sleep_requested, hold_sleep);
    IdleStep { lock, screen_off, sleep, next: next.max(Duration::from_millis(250)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(idle: u64) -> IdleInput {
        IdleInput {
            idle_for: Duration::from_secs(idle),
            keep_awake: KeepAwake::Off,
            client_inhibit: false,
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
        let video = idle_step(T, IdleInput { client_inhibit: true, ..input(1000) });
        assert_eq!((video.lock, video.screen_off, video.sleep), (false, false, false));
        let nested = idle_step(T, IdleInput { can_sleep: false, ..input(1000) });
        assert!(nested.lock && !nested.sleep);
        let off = idle_step(Timeouts::default(), input(100_000));
        assert_eq!(off, IdleStep { next: Duration::from_secs(60), ..IdleStep::default() });
    }
}
