//! System load: CPU (with memory and swap in a second bar), memory and temperature widgets.

use crate::lebmenu::plugin::{Cx, Ink, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::theme::Role;

const CPU: &str = "\u{f4bc}";
const MEMORY: &str = "\u{f035b}";
const TEMPERATURE: &str = "\u{f050f}";

pub struct System {
    info: PluginInfo,
}

impl System {
    pub fn new() -> System {
        System {
            info: PluginInfo {
                id: "system".into(),
                title: "System".into(),
                glyph: CPU.into(),
                page: false,
                widgets: vec![
                    WidgetSpec::new("cpu", "CPU load"),
                    WidgetSpec::new("memory", "Memory"),
                    WidgetSpec::new("temperature", "CPU temperature"),
                ],
            },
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
        (mib(swap_used), Ink::Role(Role::Tertiary)),
    ]
}

impl Plugin for System {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let info = cx.sysinfo;
        match id {
            "cpu" => {
                let load = (info.cpu? * 100.0).round().clamp(0.0, 100.0) as u8;
                let mut view = WidgetView::glyph(CPU).with_progress(load).with_percent(load);
                if load >= 90 {
                    view.bar = Some(Role::Error);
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
                Some(if percent >= 90 { WidgetView { bar: Some(Role::Error), ..view } } else { view })
            }
            "temperature" => {
                let celsius = info.temperature?;
                let view = WidgetView { reserve: Some("100°".into()), ..WidgetView::glyph(TEMPERATURE).with_text(format!("{celsius:.0}°")) };
                Some(if celsius >= 90.0 { view.with_color(Role::Error) } else { view })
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
        assert_eq!(segments, vec![(6144, Ink::Bar), (10240, Ink::Track), (8192, Ink::Role(Role::Tertiary))]);
        // No swap in use: the RAM fills the bar; nearly full RAM shows in the error colour.
        let segments = memory_segments((15 * GIB, 16 * GIB), (0, 0));
        assert_eq!(segments[0].1, Ink::Role(Role::Error));
        assert_eq!(segments[2].0, 0);
    }
}
