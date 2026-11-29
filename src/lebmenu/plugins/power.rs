//! Power: the battery (UPower, or sysfs without it) and power profiles, as widgets, a home
//! tile and the power page.

use super::ramp;
use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::services::ServiceCmd;
use crate::services::state::{ChargeState, duration_label};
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
            rate: (b.rate > 0.05).then_some(b.rate),
            health: b.health,
        });
    }
    let b = cx.sysinfo.battery?;
    Some(Battery { percent: b.percent, charging: b.charging, detail: None, rate: None, health: None })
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
                widgets: vec![WidgetSpec::new("battery", "Battery"), WidgetSpec::new("power-profile", "Power profile")],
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
                let view = WidgetView::glyph(ramp(glyphs, b.percent)).with_text(format!("{}%", b.percent));
                Some(if b.percent <= 15 && !b.charging { view.with_color(Role::Error) } else { view })
            }
            "power-profile" => {
                let profiles = cx.services.profiles.as_ref()?;
                let view = WidgetView::glyph(profile_glyph(&profiles.active));
                Some(if profiles.active == "performance" { view.with_color(Role::Tertiary) } else { view })
            }
            _ => None,
        }
    }

    fn tile(&self, cx: &Cx<'_>) -> Option<Node> {
        let profiles = cx.services.profiles.as_ref()?;
        Some(Node::Tile {
            id: "profile-tile".into(),
            glyph: profile_glyph(&profiles.active).into(),
            label: "Power profile".into(),
            detail: Some(profile_label(&profiles.active).into()),
            active: profiles.active != "balanced",
        })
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
        if children.is_empty() {
            children.push(Node::styled("No battery or power profiles found.", TextStyle::Dim));
        }
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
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
