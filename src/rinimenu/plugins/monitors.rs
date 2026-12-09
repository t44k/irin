//! Monitors: night light (on now, its schedule, warmth and fade) and each monitor with its night
//! light and touch switches, as a page; night light also as a toolbar button and a home tile.

use chrono::{DateTime, Local};

use crate::config::action::NightCmd;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::config::{Action, NIGHT_MAX_K, NIGHT_MIN_K, NightSchedule, format_clock};
use crate::rinimenu::plugin::{Cx, Effect, MonitorCx, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};
use crate::night::{OutputNight, Plan, Source, SunDay};
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};

const MONITOR: &str = "\u{f0379}";
const LAPTOP: &str = "\u{f0322}";
const MOON: &str = "\u{f0594}";
const TOUCH: &str = "\u{f0741}";

/// The fade choices, in minutes.
const FADES: [u32; 6] = [0, 10, 20, 30, 45, 60];
/// The start and end times step by this many minutes.
const TIME_STEP: u32 = 15;
/// The warmth slider's steps, in kelvin.
const WARMTH_STEP: u32 = 100;

const SCHEDULES: [(NightSchedule, &str); 4] = [
    (NightSchedule::Off, "Off"),
    (NightSchedule::Sun, "Sunset"),
    (NightSchedule::Times, "Custom"),
    (NightSchedule::Always, "Always"),
];

pub struct Monitors {
    info: PluginInfo,
}

impl Monitors {
    pub fn new() -> Monitors {
        Monitors {
            info: PluginInfo {
                id: "monitors".into(),
                title: "Monitors".into(),
                glyph: MONITOR.into(),
                page: true,
                widgets: Vec::new(),
            },
        }
    }
}

fn hm(at: DateTime<Local>) -> String {
    at.format("%H:%M").to_string()
}

/// The next time in `TIME_STEP`s from `current` (minutes after midnight), around the clock.
fn time_step(current: u32, delta: i8) -> u32 {
    let day = 24 * 60;
    let snapped = if delta > 0 { current / TIME_STEP * TIME_STEP + TIME_STEP } else { current.div_ceil(TIME_STEP) * TIME_STEP };
    let snapped = if delta > 0 { snapped } else { snapped + day - TIME_STEP };
    snapped % day
}

fn fade_step(current: u32, delta: i8) -> u32 {
    if delta > 0 {
        FADES.iter().copied().find(|f| *f > current).unwrap_or(current)
    } else {
        FADES.iter().rev().copied().find(|f| *f < current).unwrap_or(0)
    }
}

fn fade_label(minutes: u32) -> String {
    if minutes == 0 { "Off".into() } else { format!("{minutes} min") }
}

fn warmth_value(kelvin: u32) -> f32 {
    (NIGHT_MAX_K - kelvin.clamp(NIGHT_MIN_K, NIGHT_MAX_K)) as f32 / (NIGHT_MAX_K - NIGHT_MIN_K) as f32
}

fn warmth_kelvin(value: f32) -> u32 {
    let k = NIGHT_MAX_K as f32 - value.clamp(0.0, 1.0) * (NIGHT_MAX_K - NIGHT_MIN_K) as f32;
    ((k / WARMTH_STEP as f32).round() as u32 * WARMTH_STEP).clamp(NIGHT_MIN_K, NIGHT_MAX_K)
}

/// What night light does now and until when, in a line.
fn describe(plan: &Plan) -> String {
    let (edge_on, edge_off) = match plan.source {
        Source::Sun => ("at sunset", "at sunrise"),
        _ => ("at", "at"),
    };
    if let Some(manual) = plan.manual {
        let state = if manual.on { format!("On by hand, {} K", plan.temperature) } else { "Off by hand".into() };
        return match manual.until {
            Some(until) => format!("{state}, back on schedule at {}", hm(until)),
            None => format!("{state}, until it's turned off"),
        };
    }
    match (plan.active, plan.source, plan.next_change) {
        (true, _, _) if plan.fading => {
            let way = if plan.window.is_some_and(|(start, end)| (end - Local::now()) < (Local::now() - start)) {
                "Cooling down"
            } else {
                "Warming up"
            };
            format!("{way}, {} K", plan.temperature)
        }
        (true, Source::Always, _) => format!("On, {} K", plan.temperature),
        (true, _, Some(end)) => format!("On, {} K, until {edge_off} {}", plan.temperature, hm(end)),
        (true, _, None) => format!("On, {} K", plan.temperature),
        (false, Source::Off, _) => "Off".into(),
        (false, _, Some(start)) => format!("Comes on {edge_on} {}", hm(start)),
        (false, _, None) => "Off".into(),
    }
}

fn label(text: impl Into<String>, style: TextStyle) -> Node {
    Node::Label { text: text.into(), style, color: None, wrap: true }
}

/// How `[[output]]` names this monitor: the entry that matches it now, or for a new one the
/// connector of a built-in panel and the make, model and serial of anything else.
fn output_matcher(cx: &Cx<'_>, m: &MonitorCx) -> String {
    if let Some(entry) = cx.config.output_config(&m.name, &m.description) {
        return entry.match_.clone();
    }
    let description = m.description.trim();
    if m.builtin || description.is_empty() { m.name.clone() } else { format!("desc:{description}") }
}

fn monitor_card(cx: &Cx<'_>, m: &MonitorCx) -> Node {
    let mut rows = vec![Node::row(vec![
        Node::Glyph { glyph: if m.builtin { LAPTOP } else { MONITOR }.into(), size: Some(Num(26.0)), color: Some("primary".into()) },
        Node::column(vec![Node::styled(m.name.clone(), TextStyle::Body), label(m.description.trim(), TextStyle::Small)]),
        Node::spacer(),
    ])];
    if let Some((w, h, refresh)) = m.mode {
        let hz = f64::from(refresh) / 1000.0;
        let hz = if (hz - hz.round()).abs() < 0.05 { format!("{hz:.0}") } else { format!("{hz:.2}") };
        let scale = format!("{:.2}", m.scale).trim_end_matches('0').trim_end_matches('.').to_string();
        rows.push(label(format!("{w}×{h} at {hz} Hz, scale {scale}"), TextStyle::Small));
    }

    let night_on = cx.config.output_night(&m.name, &m.description);
    let can_night = !matches!(m.night, Some(OutputNight::NoGamma | OutputNight::Client));
    rows.push(Node::Toggle { id: format!("night:{}", m.name), label: Some("Night light".into()), value: night_on, enabled: can_night });
    match m.night {
        Some(OutputNight::NoGamma) => rows.push(label("Its colours can't be changed here (no gamma table).", TextStyle::Small)),
        Some(OutputNight::Client) => rows.push(label("Another app sets its colours.", TextStyle::Small)),
        _ => {}
    }

    if !cx.monitors.touchscreens.is_empty() {
        let has_touch = !m.touchscreens.is_empty();
        rows.push(Node::Toggle {
            id: format!("touch:{}", m.name),
            label: Some("Touch".into()),
            value: m.touch && has_touch,
            enabled: has_touch,
        });
        let on_it = if has_touch { m.touchscreens.join(", ") } else { "No touchscreen on this monitor".into() };
        rows.push(label(on_it, TextStyle::Small));
        // A touchscreen on another monitor can be moved here.
        if cx.monitors.monitors.len() > 1 {
            for (device, _) in cx.monitors.touchscreens.iter().filter(|(_, on)| on.as_deref() != Some(m.name.as_str())) {
                rows.push(Node::row(vec![
                    Node::Button {
                        id: format!("use-touch:{}:{device}", m.name),
                        label: Some(format!("Use {device} here")),
                        glyph: Some(TOUCH.into()),
                        variant: Variant::Ghost,
                        vertical: false,
                        enabled: true,
                        countdown: None,
                        submit: None,
                        color: None,
                        text_color: None,
                    },
                    Node::spacer(),
                ]));
            }
        }
    }
    Node::card(Node::Column { gap: Some(Num(8.0)), align: Align::Default, children: rows })
}

impl Plugin for Monitors {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("night", "Night light")]
    }

    fn tool(&self, _id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(MOON, cx.night.plan(cx.config, cx.now).active))
    }

    /// On ↔ off; the schedule and the rest are on the page (right click).
    fn tool_input(&mut self, _id: &str, input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let WidgetInput::Click { button } = input;
        if button == 0x111 {
            out.push(Effect::OpenPage("monitors".into()));
        } else {
            out.push(Effect::Action(Action::Night(NightCmd::Set(None))));
        }
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Node> {
        let plan = cx.night.plan(cx.config, cx.now);
        vec![Node::Tile {
            id: "night-tile".into(),
            glyph: MOON.into(),
            label: "Night light".into(),
            detail: Some(if plan.active { format!("{} K", plan.temperature) } else { "Off".into() }),
            active: plan.active,
        }]
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let night = &cx.config.night;
        let plan = cx.night.plan(cx.config, cx.now);
        let mut children = vec![
            Node::styled("Night light", TextStyle::Title),
            Node::Toggle { id: "night-now".into(), label: Some("On now".into()), value: plan.active, enabled: true },
            label(describe(&plan), TextStyle::Small),
            Node::Segmented {
                id: "schedule".into(),
                options: SCHEDULES.iter().map(|(_, l)| l.to_string()).collect(),
                selected: SCHEDULES.iter().position(|(s, _)| *s == night.schedule),
            },
        ];
        let (start, end) = night.times();
        let steppers = [
            Node::Stepper { id: "start".into(), label: "Starts at".into(), value: format_clock(start) },
            Node::Stepper { id: "end".into(), label: "Back to normal at".into(), value: format_clock(end) },
        ];
        match plan.source {
            Source::Off => children.push(label("No schedule: it comes on when switched on here, from the toolbar or with `night on`.", TextStyle::Small)),
            Source::Always => {}
            Source::Times => children.extend(steppers),
            Source::Sun => {
                if let Some((lat, lon)) = cx.config.night_location() {
                    let line = match crate::night::sun_day(cx.now.date_naive(), lat, lon) {
                        SunDay::Normal { rise, set } => {
                            format!("Today the sun rises at {} and sets at {}.", hm(rise.with_timezone(&Local)), hm(set.with_timezone(&Local)))
                        }
                        SunDay::PolarDay => "The sun doesn't set today.".into(),
                        SunDay::PolarNight => "The sun doesn't rise today.".into(),
                    };
                    children.push(label(line, TextStyle::Small));
                }
            }
            Source::SunWithoutPlace => {
                children.push(label(
                    "Set a place on the Weather page (or [night] latitude and longitude) to follow the sun. Until then it goes by these times:",
                    TextStyle::Small,
                ));
                children.extend(steppers);
            }
        }
        let warmth = cx.night.preview.unwrap_or_else(|| night.temperature());
        children.push(label("Warmth", TextStyle::Body));
        children.push(Node::Slider {
            id: "warmth".into(),
            value: Num::from(warmth_value(warmth)),
            glyph: Some(MOON.into()),
            label: Some(format!("{warmth} K")),
        });
        children.push(Node::Stepper { id: "fade".into(), label: "Fade".into(), value: fade_label(night.fade_minutes()) });

        children.push(Node::styled("Monitors", TextStyle::Title));
        for m in &cx.monitors.monitors {
            children.push(monitor_card(cx, m));
        }
        if cx.monitors.touchscreens.is_empty() {
            children.push(label("No touchscreen connected.", TextStyle::Small));
        }
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let night = &cx.config.night;
        let set = |key: &str, value: EditValue| Effect::EditConfig(vec![ConfigEdit::set(&["night", key], value)]);
        let monitor = |name: &str| cx.monitors.monitors.iter().find(|m| m.name == name);
        match event {
            UiEvent::Toggle { id, value } if id == "night-now" => {
                out.push(Effect::Action(Action::Night(NightCmd::Set(Some(value)))));
            }
            UiEvent::Click { id } if id == "night-tile" => out.push(Effect::Action(Action::Night(NightCmd::Set(None)))),
            UiEvent::Select { id, index } if id == "schedule" => {
                if let Some((schedule, _)) = SCHEDULES.get(index) {
                    out.push(set("schedule", EditValue::Str(schedule.as_str().into())));
                    // A switch made by hand was for the old schedule.
                    out.push(Effect::Action(Action::Night(NightCmd::Auto)));
                }
            }
            UiEvent::Step { id, delta } => {
                let (start, end) = night.times();
                match id.as_str() {
                    "start" => out.push(set("start", EditValue::Str(format_clock(time_step(start, delta))))),
                    "end" => out.push(set("end", EditValue::Str(format_clock(time_step(end, delta))))),
                    "fade" => out.push(set("fade", EditValue::Int(i64::from(fade_step(night.fade_minutes(), delta))))),
                    _ => {}
                }
            }
            // Shown on every monitor while dragged; written when let go.
            UiEvent::Slide { id, value, done } if id == "warmth" => {
                let kelvin = warmth_kelvin(value);
                if done {
                    out.push(set("temperature", EditValue::Int(i64::from(kelvin))));
                    out.push(Effect::Action(Action::Night(NightCmd::Preview(None))));
                } else {
                    out.push(Effect::Action(Action::Night(NightCmd::Preview(Some(kelvin)))));
                }
            }
            UiEvent::Toggle { id, value } => {
                let (key, name) = match id.split_once(':') {
                    Some(("night", name)) => ("night", name),
                    Some(("touch", name)) => ("touch", name),
                    _ => return,
                };
                let Some(m) = monitor(name) else { return };
                let matcher = output_matcher(cx, m);
                out.push(Effect::EditConfig(vec![ConfigEdit::set_in(&["output"], ("match", &matcher), key, EditValue::Bool(value))]));
            }
            UiEvent::Click { id } => {
                let Some((name, device)) = id.strip_prefix("use-touch:").and_then(|rest| rest.split_once(':')) else { return };
                let Some(m) = monitor(name) else { return };
                let entry = cx
                    .config
                    .device_config(device)
                    .map_or_else(|| crate::config::normalize_device_name(device), |d| d.name.clone());
                let matcher = output_matcher(cx, m);
                out.push(Effect::EditConfig(vec![ConfigEdit::set_in(
                    &["input", "device"],
                    ("name", &entry),
                    "output",
                    EditValue::Str(matcher),
                )]));
            }
            _ => {}
        }
    }
}

impl crate::state::Rini {
    /// Takes the monitors and touchscreens in again for the Monitors page; true when something
    /// changed.
    pub fn refresh_monitors_cx(&mut self) -> bool {
        let lid_output = self.config.idle.lid_output.clone();
        let mut touchscreens: Vec<(String, Option<String>)> =
            self.touch.devices.values().map(|name| (name.clone(), self.touch_output(name).map(|o| o.name()))).collect();
        touchscreens.sort();
        touchscreens.dedup();
        let monitors = self
            .outputs
            .iter()
            .map(|os| {
                let output = &os.output;
                let name = output.name();
                let description = crate::backend::udev::output_description(output);
                MonitorCx {
                    mode: output.current_mode().map(|m| (m.size.w, m.size.h, m.refresh)),
                    scale: output.current_scale().fractional_scale(),
                    night: self.night.outputs.get(&name).copied(),
                    touch: self.config.output_touch(&name, &description),
                    touchscreens: touchscreens.iter().filter(|(_, on)| on.as_deref() == Some(name.as_str())).map(|(d, _)| d.clone()).collect(),
                    builtin: crate::power::lid::is_panel(&name, lid_output.as_deref()),
                    name,
                    description,
                }
            })
            .collect();
        let fresh = crate::rinimenu::plugin::MonitorsCx { monitors, touchscreens };
        if fresh == self.monitors_cx {
            return false;
        }
        self.monitors_cx = fresh;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps() {
        assert_eq!(time_step(20 * 60, 1), 20 * 60 + 15);
        assert_eq!(time_step(20 * 60, -1), 19 * 60 + 45);
        assert_eq!(time_step(23 * 60 + 45, 1), 0);
        assert_eq!(time_step(0, -1), 23 * 60 + 45);
        // An odd time snaps to the step that way.
        assert_eq!(time_step(20 * 60 + 7, 1), 20 * 60 + 15);
        assert_eq!(time_step(20 * 60 + 7, -1), 20 * 60);
        assert_eq!(fade_step(30, 1), 45);
        assert_eq!(fade_step(0, -1), 0);
        assert_eq!(fade_step(60, 1), 60);
        assert_eq!(warmth_kelvin(warmth_value(3500)), 3500);
        assert_eq!(warmth_kelvin(0.0), NIGHT_MAX_K);
        assert_eq!(warmth_kelvin(1.0), NIGHT_MIN_K);
    }
}
