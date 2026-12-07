//! System load: CPU (with memory and swap in a second bar), memory and temperature widgets, and
//! a page with the last few minutes of CPU, GPU and memory load as graphs.

use std::collections::VecDeque;
use std::time::Duration;

use crate::irinmenu::plugin::{Cx, Effect, Ink, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::theme::Role;
use crate::ui::node::{Align, Node, Num, TextStyle};
use crate::ui::sysinfo::HISTORY;

/// How often the page redraws while it shows (the samples come every two seconds).
const REFRESH: Duration = Duration::from_secs(2);

const CPU: &str = "\u{f4bc}";
const MEMORY: &str = "\u{f035b}";
const TEMPERATURE: &str = "\u{f050f}";
const FAN: &str = "\u{f0210}";

pub struct System {
    info: PluginInfo,
    visible: bool,
}

impl System {
    pub fn new() -> System {
        System {
            info: PluginInfo {
                id: "system".into(),
                title: "System".into(),
                glyph: CPU.into(),
                page: true,
                widgets: vec![
                    WidgetSpec::new("cpu", "CPU load"),
                    WidgetSpec::new("memory", "Memory"),
                    WidgetSpec::new("temperature", "CPU temperature"),
                    WidgetSpec::new("fans", "Fan speed"),
                ],
            },
            visible: false,
        }
    }
}

/// The memory bar under the CPU's: used and free RAM, then the swap in use, each as long as its
/// share of all of them (in MiB), so the RAM is twice as long as the swap when half as much swap
/// as RAM is in use. Used RAM turns red past 90%.
fn memory_segments((used, total): (u64, u64), (swap_used, _): (u64, u64)) -> Vec<(u32, Ink)> {
    let mib = |bytes: u64| u32::try_from(bytes >> 20).unwrap_or(u32::MAX);
    let used_ink = if used * 10 >= total * 9 { Ink::Role(Role::Error) } else { Ink::Bar };
    vec![
        (mib(used), used_ink),
        (mib(total.saturating_sub(used)), Ink::Track),
        // Swap in use is worth a look: a red from the theme's error colour, stronger than it, so
        // it stands out from the RAM even where the accent is reddish too.
        (mib(swap_used), Ink::Strong(Role::Error)),
    ]
}

/// The fans' card: the fastest one's rpm over its graph (scaled to the fastest seen, 3000 rpm
/// at least, so an idle fan's few turns don't look like a storm), then each fan.
fn fans_card(fans: &[crate::ui::sysinfo::Fan], history: &std::collections::VecDeque<f32>) -> Node {
    let fastest = fans.iter().map(|f| f.rpm).max().unwrap_or(0);
    let top = history.iter().copied().fold(3000.0f32, f32::max);
    let scaled: std::collections::VecDeque<f32> = history.iter().map(|rpm| rpm / top).collect();
    let figures = if fastest == 0 { "Stopped".to_string() } else { format!("{fastest} rpm") };
    let Node::Card { child, .. } = load_card("Fans", figures, &scaled, "secondary", None) else { unreachable!() };
    let Node::Column { gap, align, mut children } = *child else { unreachable!() };
    // Each fan on its own line: its name, and how fast it turns at the end.
    for fan in fans {
        let speed = if fan.rpm == 0 { "Stopped".to_string() } else { format!("{} rpm", fan.rpm) };
        children.push(Node::row(vec![Node::styled(fan.label.clone(), TextStyle::Small), Node::spacer(), Node::styled(speed, TextStyle::Small)]));
    }
    Node::card(Node::Column { gap, align, children })
}

/// Each fan in a line, for the widget's hint.
fn fans_hint(fans: &[crate::ui::sysinfo::Fan]) -> String {
    if fans.iter().all(|f| f.rpm == 0) {
        return "The fans are stopped".into();
    }
    fans.iter().map(|f| if f.rpm == 0 { format!("{}: off", f.label) } else { format!("{}: {} rpm", f.label, f.rpm) }).collect::<Vec<_>>().join(" · ")
}

/// A fan speed as the menu island shows it: "2.1k", or "850" below a thousand.
fn rpm_label(rpm: u32) -> String {
    if rpm >= 1000 { format!("{:.1}k", f64::from(rpm) / 1000.0) } else { rpm.to_string() }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

/// A load's card: its name and figures over its graph.
fn load_card(title: &str, figures: String, values: &VecDeque<f32>, color: &str, note: Option<String>) -> Node {
    let mut children = vec![
        Node::row(vec![Node::styled(title, TextStyle::Title), Node::spacer(), Node::styled(figures, TextStyle::Body)]),
        Node::Graph {
            values: values.iter().map(|v| Num::from(*v)).collect(),
            color: Some(color.into()),
            height: Some(Num(72.0)),
            span: Some(HISTORY as u32),
        },
    ];
    children.extend(note.map(|n| Node::styled(n, TextStyle::Small)));
    Node::card(Node::Column { gap: Some(Num(8.0)), align: Align::Default, children })
}

fn percent(load: Option<f64>) -> String {
    load.map_or_else(|| "–".into(), |l| format!("{:.0}%", l * 100.0))
}

impl Plugin for System {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// CPU, GPU and memory over the last three minutes.
    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let info = cx.sysinfo;
        let h = &info.history;
        let mut cpu = percent(info.cpu);
        if let Some(t) = info.temperature {
            cpu.push_str(&format!(" · {t:.0} °C"));
        }
        let mut children = vec![load_card("CPU", cpu, &h.cpu, "primary", None)];
        if info.gpu.is_some() || !h.gpu.is_empty() {
            children.push(load_card("GPU", percent(info.gpu), &h.gpu, "tertiary", None));
        }
        if let Some((used, total)) = info.memory {
            let swap = info.swap.filter(|(_, total)| *total > 0).map(|(used, total)| format!("Swap {:.1} of {:.1} GB", gib(used), gib(total)));
            children.push(load_card("Memory", format!("{:.1} of {:.1} GB", gib(used), gib(total)), &h.memory, "secondary", swap));
        }
        if !info.fans.is_empty() {
            children.push(fans_card(&info.fans, &h.fans));
        }
        children.push(Node::styled("The last three minutes, every two seconds.", TextStyle::Small));
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        self.visible = visible;
        if visible {
            out.push(Effect::WakeIn(REFRESH));
        }
    }

    fn tick(&mut self, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if self.visible {
            out.push(Effect::Changed);
            out.push(Effect::WakeIn(REFRESH));
        }
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let info = cx.sysinfo;
        match id {
            "cpu" => {
                let load = (info.cpu? * 100.0).round().clamp(0.0, 100.0) as u8;
                let mut view = WidgetView::glyph(CPU).with_progress(load).with_percent(load);
                if load >= 90 {
                    view.bar = Some(Role::Error.into());
                }
                if let Some(memory) = info.memory {
                    view.segments = memory_segments(memory, info.swap.unwrap_or_default());
                }
                Some(view)
            }
            "memory" => {
                let (used, total) = info.memory?;
                let percent = (used as f64 / total.max(1) as f64 * 100.0).round() as u8;
                let gib = used as f64 / (1u64 << 30) as f64;
                let view = WidgetView { reserve: Some("00.0G".into()), ..WidgetView::glyph(MEMORY).with_progress(percent).with_text(format!("{gib:.1}G")) };
                Some(if percent >= 90 { WidgetView { bar: Some(Role::Error.into()), ..view } } else { view })
            }
            "temperature" => {
                let celsius = info.temperature?;
                let view = WidgetView { reserve: Some("100°".into()), ..WidgetView::glyph(TEMPERATURE).with_text(format!("{celsius:.0}°")) };
                Some(if celsius >= 90.0 { view.with_color(Role::Error) } else { view })
            }
            // The fastest fan (the glyph alone while they're all stopped); nothing without fans.
            "fans" => {
                let fastest = info.fans.iter().map(|f| f.rpm).max()?;
                let view = WidgetView { hint: Some(fans_hint(&info.fans)), ..WidgetView::glyph(FAN) };
                Some(if fastest == 0 { view } else { view.with_text(rpm_label(fastest)) })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_segments_follow_the_gigabytes() {
        const GIB: u64 = 1 << 30;
        // 6 of 16 GiB used, 8 GiB of swap in use: the RAM is twice as long as the swap.
        let segments = memory_segments((6 * GIB, 16 * GIB), (8 * GIB, 16 * GIB));
        assert_eq!(segments, vec![(6144, Ink::Bar), (10240, Ink::Track), (8192, Ink::Strong(Role::Error))]);
        // No swap in use: the RAM fills the bar; nearly full RAM shows in the error colour.
        let segments = memory_segments((15 * GIB, 16 * GIB), (0, 0));
        assert_eq!(segments[0].1, Ink::Role(Role::Error));
        assert_eq!(segments[2].0, 0);
    }
}
