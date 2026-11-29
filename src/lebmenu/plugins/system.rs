//! System load: CPU, memory and temperature widgets.

use crate::lebmenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};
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

impl Plugin for System {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let info = cx.sysinfo;
        match id {
            "cpu" => {
                let load = (info.cpu? * 100.0).round().clamp(0.0, 100.0) as u8;
                let view = WidgetView::glyph(CPU).with_progress(load).with_percent(load);
                Some(if load >= 90 { WidgetView { bar: Some(Role::Error), ..view } } else { view })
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
