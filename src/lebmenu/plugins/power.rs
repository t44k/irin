//! Power: the battery widget (from sysfs for now; UPower and the power page come later).

use super::ramp;
use crate::lebmenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::theme::Role;

const BATTERY: [&str; 11] = [
    "\u{f008e}", "\u{f007a}", "\u{f007b}", "\u{f007c}", "\u{f007d}", "\u{f007e}", "\u{f007f}", "\u{f0080}", "\u{f0081}",
    "\u{f0082}", "\u{f0079}",
];
const CHARGING: [&str; 11] = [
    "\u{f089f}", "\u{f089c}", "\u{f0086}", "\u{f0087}", "\u{f0088}", "\u{f089d}", "\u{f0089}", "\u{f089e}", "\u{f008a}",
    "\u{f008b}", "\u{f0085}",
];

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
                page: false,
                widgets: vec![WidgetSpec::new("battery", "Battery")],
            },
        }
    }
}

impl Plugin for Power {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "battery" {
            return None;
        }
        let battery = cx.sysinfo.battery?;
        let glyphs: &[&str] = if battery.charging { &CHARGING } else { &BATTERY };
        let view = WidgetView::glyph(ramp(glyphs, battery.percent)).with_text(format!("{}%", battery.percent));
        let low = battery.percent <= 15 && !battery.charging;
        Some(if low { view.with_color(Role::Error) } else { view })
    }
}
