//! Power behaviour: idle stages, keep-awake levels and the lid.

pub mod awake;
pub mod idle;
pub mod lid;
pub mod session;

use serde::{Deserialize, Serialize};

/// What keep-awake holds off. Not a strength scale: Monitors holds more than Machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeepAwake {
    #[default]
    Off,
    /// The screens stay on: no lock, screen-off or sleep.
    Monitors,
    /// The machine stays up: the screen may lock and turn off, but it won't sleep.
    Machine,
    /// Like Machine, and closing the lid doesn't suspend either.
    Lid,
}

impl KeepAwake {
    pub const ALL: [KeepAwake; 4] = [KeepAwake::Off, KeepAwake::Monitors, KeepAwake::Machine, KeepAwake::Lid];

    pub fn label(self) -> &'static str {
        match self {
            KeepAwake::Off => "Off",
            KeepAwake::Monitors => "Monitors",
            KeepAwake::Machine => "Machine",
            KeepAwake::Lid => "Lid closed",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            KeepAwake::Off => "Idle times apply as set below.",
            KeepAwake::Monitors => "Screens stay on; no lock, no screen-off, no sleep.",
            KeepAwake::Machine => "The screen may lock and turn off, but the machine doesn't sleep.",
            KeepAwake::Lid => "Keeps running with the lid closed: no sleep, not even from the lid.",
        }
    }

    pub fn parse(name: &str) -> Option<KeepAwake> {
        Some(match name {
            "off" => KeepAwake::Off,
            "monitors" => KeepAwake::Monitors,
            "machine" => KeepAwake::Machine,
            "lid" => KeepAwake::Lid,
            _ => return None,
        })
    }

    pub fn next(self) -> KeepAwake {
        let i = KeepAwake::ALL.iter().position(|k| *k == self).unwrap_or(0);
        KeepAwake::ALL[(i + 1) % KeepAwake::ALL.len()]
    }

    /// The logind block inhibitor that goes with it (one fd for all of it).
    pub fn inhibit_what(self) -> Option<&'static str> {
        match self {
            KeepAwake::Off => None,
            KeepAwake::Monitors => Some("idle:sleep"),
            KeepAwake::Machine => Some("sleep"),
            KeepAwake::Lid => Some("sleep:handle-lid-switch"),
        }
    }

    /// Whether idle-notify clients (and our own lock and screen-off) should hold off.
    pub fn holds_display(self) -> bool {
        self == KeepAwake::Monitors
    }

    /// Whether sleeping is held off.
    pub fn holds_sleep(self) -> bool {
        self != KeepAwake::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(KeepAwake::Lid.inhibit_what(), Some("sleep:handle-lid-switch"));
        assert_eq!(KeepAwake::Off.inhibit_what(), None);
        assert!(KeepAwake::Monitors.holds_display() && !KeepAwake::Machine.holds_display());
        assert!(KeepAwake::Machine.holds_sleep() && !KeepAwake::Off.holds_sleep());
        assert_eq!(KeepAwake::Lid.next(), KeepAwake::Off);
        for level in KeepAwake::ALL {
            let name = serde_json::to_value(level).unwrap();
            assert_eq!(KeepAwake::parse(name.as_str().unwrap()), Some(level));
        }
    }
}
