//! Power: the battery (UPower, or sysfs without it) and power profiles, as widgets, a home
//! tile and the power page.

use super::ramp;
use crate::config::action::Toggle;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::config::Action;
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::power::KeepAwake;
use crate::services::ServiceCmd;
use crate::services::state::{ChargeState, duration_label, short_duration_label};
use crate::theme::Role;
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent};

const BATTERY: [&str; 11] = [
    "\u{f008e}", "\u{f007a}", "\u{f007b}", "\u{f007c}", "\u{f007d}", "\u{f007e}", "\u{f007f}", "\u{f0080}", "\u{f0081}",
    "\u{f0082}", "\u{f0079}",
];
const CHARGING: [&str; 11] = [
    "\u{f089f}", "\u{f089c}", "\u{f0086}", "\u{f0087}", "\u{f0088}", "\u{f089d}", "\u{f0089}", "\u{f089e}", "\u{f008a}",
    "\u{f008b}", "\u{f0085}",
];

/// The profiles power-profiles-daemon knows, with their labels and glyphs.
const PROFILES: [(&str, &str, &str); 3] = [
    ("power-saver", "Power saver", "\u{f032a}"),
    ("balanced", "Balanced", "\u{f04c5}"),
    ("performance", "Performance", "\u{f0e4e}"),
];

/// Choices for the idle steppers, in seconds (0 = never).
const IDLE_STEPS: [u64; 13] = [0, 60, 120, 180, 300, 600, 900, 1200, 1800, 2700, 3600, 5400, 7200];

fn idle_label(secs: u64) -> String {
    match secs {
        0 => "Never".into(),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s >= 60 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// The next choice from `current` (which may be a custom value) in direction `delta`.
fn idle_step(current: u64, delta: i8) -> u64 {
    if delta > 0 {
        IDLE_STEPS.iter().copied().find(|s| *s > current).unwrap_or(current)
    } else {
        IDLE_STEPS.iter().rev().copied().find(|s| *s < current).unwrap_or(0)
    }
}

/// A lit monitor (screens stay on), a crossed-out sleep (the machine stays up), a laptop (even
/// with the lid closed).
fn keep_awake_glyph(level: KeepAwake) -> &'static str {
    match level {
        KeepAwake::Off | KeepAwake::Monitors => "\u{f1104}",
        KeepAwake::Machine => "\u{f04b3}",
        KeepAwake::Lid => "\u{f0322}",
    }
}

fn profile_label(id: &str) -> &str {
    PROFILES.iter().find(|(p, _, _)| *p == id).map_or(id, |(_, label, _)| label)
}

fn profile_glyph(id: &str) -> &'static str {
    PROFILES.iter().find(|(p, _, _)| *p == id).map_or("\u{f04c5}", |(_, _, glyph)| glyph)
}

/// The battery as the widgets and page show it: percent and whether it's charging.
struct Battery {
    percent: u8,
    charging: bool,
    /// What it's doing and for how long, when UPower knows.
    detail: Option<String>,
    /// Seconds until empty while discharging, or until full while charging, when UPower knows.
    time: Option<u64>,
    rate: Option<f64>,
    health: Option<f64>,
}

fn battery(cx: &Cx<'_>) -> Option<Battery> {
    if let Some(b) = &cx.services.battery {
        let time = match b.state {
            ChargeState::Discharging if b.time_to_empty > 0 => Some(format!("{} remaining", duration_label(b.time_to_empty))),
            ChargeState::Charging if b.time_to_full > 0 => Some(format!("{} until full", duration_label(b.time_to_full))),
            _ => None,
        };
        let detail = match time {
            Some(time) => format!("{} · {time}", b.state.label()),
            None => b.state.label().to_string(),
        };
        return Some(Battery {
            percent: b.percent.round().clamp(0.0, 100.0) as u8,
            charging: matches!(b.state, ChargeState::Charging | ChargeState::Full | ChargeState::NotCharging),
            detail: Some(detail),
            time: match b.state {
                ChargeState::Discharging if b.time_to_empty > 0 => Some(b.time_to_empty),
                ChargeState::Charging if b.time_to_full > 0 => Some(b.time_to_full),
                _ => None,
            },
            rate: (b.rate > 0.05).then_some(b.rate),
            health: b.health,
        });
    }
    let b = cx.sysinfo.battery?;
    Some(Battery { percent: b.percent, charging: b.charging, detail: None, time: None, rate: None, health: None })
}

pub struct Power {
    info: PluginInfo,
}

impl Power {
    pub fn new() -> Power {
        Power {
            info: PluginInfo {
                id: "power".into(),
                title: "Power".into(),
                glyph: "\u{f0079}".into(),
                page: true,
                widgets: vec![
                    WidgetSpec::new("battery", "Battery"),
                    WidgetSpec::new("power-profile", "Power profile"),
                    WidgetSpec::new("keep-awake", "Keep awake"),
                ],
            },
        }
    }
}

impl Plugin for Power {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        match id {
            "battery" => {
                let b = battery(cx)?;
                let glyphs: &[&str] = if b.charging { &CHARGING } else { &BATTERY };
                let mut view = WidgetView::glyph(ramp(glyphs, b.percent)).with_percent(b.percent);
                // Charging or discharging, the time until full or empty ("6h", "42m") instead of
                // the percent, once UPower has worked it out.
                if let Some(secs) = b.time {
                    view = WidgetView { reserve: Some("00m".into()), ..view.with_text(short_duration_label(secs)) };
                }
                Some(if b.percent <= 15 && !b.charging { view.with_color(Role::Error) } else { view })
            }
            "power-profile" => {
                let profiles = cx.services.profiles.as_ref()?;
                let view = WidgetView::glyph(profile_glyph(&profiles.active));
                Some(if profiles.active == "performance" { view.with_color(Role::Tertiary) } else { view })
            }
            // Only while something is held: it's a reminder. Keep awake by hand, else media or a
            // call keeping the session awake (audio, a call, a video, a video call).
            "keep-awake" if cx.keep_awake != KeepAwake::Off => Some(WidgetView {
                hint: Some(format!("Kept awake by hand: {}", cx.keep_awake.label().to_lowercase())),
                ..WidgetView::glyph(keep_awake_glyph(cx.keep_awake)).with_color(Role::Warning)
            }),
            "keep-awake" => cx.awake_hold.as_ref().map(|hold| WidgetView {
                hint: Some(hold.describe()),
                ..WidgetView::glyph(hold.kind.glyph()).with_color(Role::Warning)
            }),
            _ => None,
        }
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("keep-awake", "Keep awake")]
    }

    fn tool(&self, _id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(keep_awake_glyph(cx.keep_awake), cx.keep_awake != KeepAwake::Off))
    }

    /// Off ↔ screens stay on; the other levels are on the page (right click).
    fn tool_input(&mut self, _id: &str, input: WidgetInput, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let WidgetInput::Click { button } = input;
        if button == 0x111 {
            out.push(Effect::OpenPage("power".into()));
        } else {
            let level = if cx.keep_awake == KeepAwake::Off { KeepAwake::Monitors } else { KeepAwake::Off };
            out.push(Effect::Action(Action::KeepAwake(Some(level))));
        }
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Node> {
        let keep_awake = Node::Tile {
            id: "keep-awake-tile".into(),
            glyph: keep_awake_glyph(cx.keep_awake).into(),
            label: "Keep awake".into(),
            detail: Some(cx.keep_awake.label().into()),
            active: cx.keep_awake != KeepAwake::Off,
        };
        // Keep awake has a tile even without power profiles.
        let Some(profiles) = cx.services.profiles.as_ref() else { return vec![keep_awake] };
        let profile = Node::Tile {
            id: "profile-tile".into(),
            glyph: profile_glyph(&profiles.active).into(),
            label: "Power profile".into(),
            detail: Some(profile_label(&profiles.active).into()),
            active: profiles.active != "balanced",
        };
        vec![profile, keep_awake]
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let mut children = Vec::new();
        if let Some(b) = battery(cx) {
            let glyphs: &[&str] = if b.charging { &CHARGING } else { &BATTERY };
            let mut card = vec![
                Node::row(vec![
                    Node::Glyph { glyph: ramp(glyphs, b.percent).into(), size: Some(Num(30.0)), color: Some("primary".into()) },
                    Node::column(vec![
                        Node::styled(format!("{}%", b.percent), TextStyle::Big),
                        Node::styled(b.detail.clone().unwrap_or_default(), TextStyle::Small),
                    ]),
                ]),
                Node::Progress {
                    value: Num::from(f32::from(b.percent) / 100.0),
                    color: (b.percent <= 15 && !b.charging).then(|| "error".into()),
                },
            ];
            let mut facts = Vec::new();
            if let Some(rate) = b.rate {
                facts.push(Node::styled(format!("{rate:.1} W"), TextStyle::Small));
            }
            if let Some(health) = b.health {
                facts.push(Node::spacer());
                facts.push(Node::styled(format!("Health {health:.0}% of design"), TextStyle::Small));
            }
            if !facts.is_empty() {
                card.push(Node::row(facts));
            }
            children.push(Node::card(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children: card }));
        }
        if let Some(profiles) = &cx.services.profiles {
            let known: Vec<&(&str, &str, &str)> = PROFILES.iter().filter(|(p, _, _)| profiles.available.iter().any(|a| a == p)).collect();
            children.push(Node::styled("Power profile", TextStyle::Title));
            children.push(Node::Segmented {
                id: "profile".into(),
                options: known.iter().map(|(_, label, _)| label.to_string()).collect(),
                selected: known.iter().position(|(p, _, _)| *p == profiles.active),
            });
            if !profiles.degraded.is_empty() {
                children.push(Node::styled(format!("Performance is held back: {}", profiles.degraded), TextStyle::Small));
            }
        }
        children.push(Node::styled("Keep awake", TextStyle::Title));
        children.push(Node::Segmented {
            id: "keep-awake".into(),
            options: KeepAwake::ALL.iter().map(|k| k.label().to_string()).collect(),
            selected: KeepAwake::ALL.iter().position(|k| *k == cx.keep_awake),
        });
        children.push(Node::Label { text: cx.keep_awake.describe().into(), style: TextStyle::Small, color: None, wrap: true });
        // Kept awake on battery, it can still sleep before the battery runs out.
        if cx.keep_awake != KeepAwake::Off {
            let below = cx.config.idle.battery_sleep.min(100);
            children.push(Node::Label {
                text: "Sleep anyway on battery below".into(),
                style: TextStyle::Body,
                color: None,
                wrap: false,
            });
            children.push(Node::Slider {
                id: "battery-sleep".into(),
                value: Num::from(f32::from(below) / 100.0),
                glyph: Some(BATTERY[1].into()),
                label: Some(if below == 0 { "Never".into() } else { format!("{below}%") }),
            });
        }
        children.push(Node::Button {
            id: "screen-off".into(),
            label: Some("Turn off screen".into()),
            glyph: Some("\u{f0379}".into()),
            variant: Default::default(),
            vertical: false,
            enabled: true,
            countdown: None,
            submit: None,
            color: None,
            text_color: None,
        });

        let t = cx.config.idle_timeouts();
        let secs = |d: Option<std::time::Duration>| d.map_or(0, |d| d.as_secs());
        let can_sleep = cx.services.logind.is_some_and(|l| l.allowed && l.can_suspend);
        children.push(Node::styled("When idle", TextStyle::Title));
        children.push(Node::Stepper { id: "lock".into(), label: "Lock after".into(), value: idle_label(secs(t.lock)) });
        children.push(Node::Stepper { id: "screen-off-after".into(), label: "Screen off after".into(), value: idle_label(secs(t.screen_off)) });
        children.push(Node::Stepper {
            id: "sleep".into(),
            label: if can_sleep { "Sleep after".into() } else { "Sleep after (needs logind)".into() },
            value: idle_label(secs(t.sleep)),
        });
        children.push(Node::Toggle {
            id: "lock-before-sleep".into(),
            label: Some("Lock before sleeping".into()),
            value: cx.config.idle.lock_before_sleep,
            enabled: true,
        });
        children.push(Node::Toggle {
            id: "lock-on-lid".into(),
            label: Some("Lock when the lid closes".into()),
            value: cx.config.idle.lock_on_lid_close,
            enabled: true,
        });
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let t = cx.config.idle_timeouts();
        let secs = |d: Option<std::time::Duration>| d.map_or(0, |d| d.as_secs());
        // `[idle]` replaces the old `[lock]` keys when written.
        let idle_edit = |key: &str, legacy: Option<&str>, value: u64| {
            let mut edits = vec![ConfigEdit::set(&["idle", key], EditValue::Int(value as i64))];
            if let Some(legacy) = legacy {
                edits.push(ConfigEdit::remove(&["lock", legacy]));
            }
            Effect::EditConfig(edits)
        };
        match &event {
            UiEvent::Select { id, index } if id == "keep-awake" => {
                if let Some(level) = KeepAwake::ALL.get(*index) {
                    out.push(Effect::Action(Action::KeepAwake(Some(*level))));
                }
                return;
            }
            UiEvent::Click { id } if id == "keep-awake-tile" => {
                out.push(Effect::Action(Action::KeepAwake(None)));
                return;
            }
            UiEvent::Click { id } if id == "screen-off" => {
                out.push(Effect::ClosePanel);
                out.push(Effect::Action(Action::Dpms(Toggle::Off)));
                return;
            }
            UiEvent::Step { id, delta } => {
                match id.as_str() {
                    "lock" => out.push(idle_edit("lock", Some("idle_timeout"), idle_step(secs(t.lock), *delta))),
                    "screen-off-after" => {
                        out.push(idle_edit("screen_off", Some("dpms_timeout"), idle_step(secs(t.screen_off), *delta)));
                    }
                    "sleep" => out.push(idle_edit("sleep", None, idle_step(secs(t.sleep), *delta))),
                    _ => {}
                }
                return;
            }
            UiEvent::Slide { id, value, done } if id == "battery-sleep" => {
                // In steps of 5; written once the drag ends.
                if *done {
                    let percent = ((value * 20.0).round() * 5.0).clamp(0.0, 100.0) as i64;
                    out.push(Effect::EditConfig(vec![ConfigEdit::set(&["idle", "battery_sleep"], EditValue::Int(percent))]));
                }
                return;
            }
            UiEvent::Toggle { id, value } => {
                let key = match id.as_str() {
                    "lock-before-sleep" => "lock_before_sleep",
                    "lock-on-lid" => "lock_on_lid_close",
                    _ => return,
                };
                out.push(Effect::EditConfig(vec![ConfigEdit::set(&["idle", key], EditValue::Bool(*value))]));
                return;
            }
            _ => {}
        }
        let Some(profiles) = &cx.services.profiles else { return };
        let known: Vec<&str> =
            PROFILES.iter().map(|(p, _, _)| *p).filter(|p| profiles.available.iter().any(|a| a == p)).collect();
        match event {
            UiEvent::Select { id, index } if id == "profile" => {
                if let Some(profile) = known.get(index) {
                    out.push(Effect::Service(ServiceCmd::SetProfile(profile.to_string())));
                }
            }
            // The tile steps through the profiles.
            UiEvent::Click { id } if id == "profile-tile" => {
                let current = known.iter().position(|p| *p == profiles.active).unwrap_or(0);
                if let Some(next) = known.get((current + 1) % known.len().max(1)) {
                    out.push(Effect::Service(ServiceCmd::SetProfile(next.to_string())));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_steps() {
        assert_eq!(idle_step(0, 1), 60);
        assert_eq!(idle_step(600, 1), 900);
        assert_eq!(idle_step(600, -1), 300);
        assert_eq!(idle_step(0, -1), 0);
        // A custom value steps to its neighbours.
        assert_eq!(idle_step(660, 1), 900);
        assert_eq!(idle_step(660, -1), 600);
        assert_eq!(idle_label(660), "11 min");
        assert_eq!(idle_label(7200), "2 h");
        assert_eq!(idle_label(0), "Never");
    }
}
