//! The brightness widget (temporary by default).

use super::ramp;
use crate::lebmenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};

pub const BRIGHTNESS: [&str; 3] = ["\u{f00de}", "\u{f00df}", "\u{f00e0}"];

pub struct Display {
    info: PluginInfo,
}

impl Display {
    pub fn new() -> Display {
        Display {
            info: PluginInfo {
                id: "display".into(),
                title: "Display".into(),
                glyph: BRIGHTNESS[2].into(),
                widgets: vec![WidgetSpec::new("brightness", "Brightness")],
            },
        }
    }
}

impl Plugin for Display {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "brightness" {
            return None;
        }
        let percent = cx.levels.brightness?;
        Some(WidgetView::glyph(ramp(&BRIGHTNESS, percent)).with_progress(percent).with_text(format!("{percent}%")))
    }
}
