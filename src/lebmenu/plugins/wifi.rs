//! Wi-Fi: the signal widget (from the kernel for now; NetworkManager and the page come later).

use crate::lebmenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::theme::Role;

const SIGNAL: [&str; 5] = ["\u{f092e}", "\u{f091f}", "\u{f0922}", "\u{f0925}", "\u{f0928}"];

pub struct Wifi {
    info: PluginInfo,
}

impl Wifi {
    pub fn new() -> Wifi {
        Wifi {
            info: PluginInfo {
                id: "wifi".into(),
                title: "Wi-Fi".into(),
                glyph: "\u{f0928}".into(),
                page: false,
                widgets: vec![WidgetSpec::new("wifi", "Wi-Fi signal")],
            },
        }
    }
}

impl Plugin for Wifi {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "wifi" {
            return None;
        }
        if cx.sysinfo.wifi == crate::ui::sysinfo::Wifi::Absent {
            return None;
        }
        let bars = cx.sysinfo.wifi.bars();
        let view = WidgetView::glyph(SIGNAL[usize::from(bars.min(4))]);
        Some(if bars == 0 { view.with_color(Role::OnSurfaceVariant) } else { view })
    }
}
