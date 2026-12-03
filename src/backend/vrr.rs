//! Variable refresh rate, per output: `[[output]] vrr` is off, on, or on demand, which is on
//! while a fullscreen window shows (or the focused window says it's a game or a video) and off
//! on the desktop. A film plays at its own rate then, a game without judder, and the desktop
//! keeps a steady refresh.

use std::time::{Duration, Instant};

use serde::de::{self, Deserializer};
use serde::Deserialize;

/// Whatever was wanted turns VRR off only after this long without it: Alt+Tab, a slide or a
/// moment's overlay doesn't flicker it.
pub const OFF_AFTER: Duration = Duration::from_secs(1);

/// `[[output]] vrr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VrrSetting {
    #[default]
    Off,
    On,
    OnDemand,
}

impl VrrSetting {
    pub fn name(self) -> &'static str {
        match self {
            VrrSetting::Off => "off",
            VrrSetting::On => "on",
            VrrSetting::OnDemand => "on-demand",
        }
    }
}

impl<'de> Deserialize<'de> for VrrSetting {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Text(String),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Bool(true) => VrrSetting::On,
            Raw::Bool(false) => VrrSetting::Off,
            Raw::Text(text) => match text.as_str() {
                "on" => VrrSetting::On,
                "off" => VrrSetting::Off,
                "on-demand" => VrrSetting::OnDemand,
                other => return Err(de::Error::custom(format!("`vrr` is true, false, \"on\", \"off\" or \"on-demand\", not `{other}`"))),
            },
        })
    }
}

/// What a monitor can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrrSupport {
    NotSupported,
    /// Only with a modeset: set once when the monitor comes up, never toggled after.
    RequiresModeset,
    Supported,
}

impl VrrSupport {
    pub fn name(self) -> &'static str {
        match self {
            VrrSupport::NotSupported => "no",
            VrrSupport::RequiresModeset => "with a modeset",
            VrrSupport::Supported => "yes",
        }
    }
}

/// One output's VRR: what's asked for, what it can do, and what it is.
#[derive(Debug, Clone)]
pub struct VrrPolicy {
    pub setting: VrrSetting,
    pub support: VrrSupport,
    pub enabled: bool,
    /// Since when on-demand VRR hasn't been wanted.
    unwanted_since: Option<Instant>,
    /// A toggle failed: no more tries until the setting changes.
    pub failed: bool,
}

impl VrrPolicy {
    pub fn new(setting: VrrSetting, support: VrrSupport, enabled: bool) -> VrrPolicy {
        VrrPolicy { setting, support, enabled, unwanted_since: None, failed: false }
    }

    /// The state to switch to now, if any, given whether a fullscreen window or a game or video
    /// wants it. Only toggled where that needs no modeset.
    pub fn decide(&mut self, wanted: bool, now: Instant) -> Option<bool> {
        if self.support != VrrSupport::Supported || self.failed {
            return None;
        }
        let target = match self.setting {
            VrrSetting::Off => false,
            VrrSetting::On => true,
            VrrSetting::OnDemand if wanted => {
                self.unwanted_since = None;
                true
            }
            VrrSetting::OnDemand => {
                let since = *self.unwanted_since.get_or_insert(now);
                // Stays on a moment longer, in case it's wanted again right away.
                self.enabled && now.duration_since(since) < OFF_AFTER
            }
        };
        (target != self.enabled).then_some(target)
    }

    /// A new setting (the config changed): tries again even after a failure.
    pub fn set(&mut self, setting: VrrSetting) {
        if setting != self.setting {
            self.setting = setting;
            self.failed = false;
            self.unwanted_since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<VrrSetting, String> {
        #[derive(Deserialize)]
        struct T {
            vrr: VrrSetting,
        }
        toml::from_str::<T>(&format!("vrr = {text}")).map(|t| t.vrr).map_err(|e| e.to_string())
    }

    #[test]
    fn settings_parse() {
        assert_eq!(parse("true"), Ok(VrrSetting::On));
        assert_eq!(parse("false"), Ok(VrrSetting::Off));
        assert_eq!(parse("\"on-demand\""), Ok(VrrSetting::OnDemand));
        assert_eq!(parse("\"off\""), Ok(VrrSetting::Off));
        assert!(parse("\"sometimes\"").unwrap_err().contains("on-demand"));
    }

    #[test]
    fn on_demand_follows_what_is_shown() {
        let t0 = Instant::now();
        let mut p = VrrPolicy::new(VrrSetting::OnDemand, VrrSupport::Supported, false);
        assert_eq!(p.decide(false, t0), None, "off on the desktop");
        assert_eq!(p.decide(true, t0), Some(true), "on at once for a fullscreen window");
        p.enabled = true;
        assert_eq!(p.decide(true, t0), None);
        // Wanted no more: off only after a moment, and not if it's wanted again meanwhile.
        assert_eq!(p.decide(false, t0 + Duration::from_millis(100)), None);
        assert_eq!(p.decide(true, t0 + Duration::from_millis(500)), None);
        assert_eq!(p.decide(false, t0 + Duration::from_millis(600)), None);
        assert_eq!(p.decide(false, t0 + Duration::from_millis(1700)), Some(false));
    }

    #[test]
    fn only_toggled_where_it_can_be() {
        let t0 = Instant::now();
        for support in [VrrSupport::NotSupported, VrrSupport::RequiresModeset] {
            let mut p = VrrPolicy::new(VrrSetting::OnDemand, support, false);
            assert_eq!(p.decide(true, t0), None, "{support:?}");
        }
        let mut p = VrrPolicy::new(VrrSetting::OnDemand, VrrSupport::Supported, false);
        p.failed = true;
        assert_eq!(p.decide(true, t0), None, "a failure sticks");
        p.set(VrrSetting::On);
        assert_eq!(p.decide(false, t0), Some(true), "until the setting changes");
    }

    #[test]
    fn plain_on_and_off() {
        let t0 = Instant::now();
        let mut on = VrrPolicy::new(VrrSetting::On, VrrSupport::Supported, false);
        assert_eq!(on.decide(false, t0), Some(true));
        let mut off = VrrPolicy::new(VrrSetting::Off, VrrSupport::Supported, true);
        assert_eq!(off.decide(true, t0), Some(false));
    }
}
