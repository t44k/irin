//! Volume and microphone widgets (temporary by default: they flash when a key changes them).

use super::ramp;
use crate::lebmenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};

pub const VOLUME: [&str; 3] = ["\u{f057f}", "\u{f0580}", "\u{f057e}"];
pub const MUTED: &str = "\u{f0581}";
pub const MIC: &str = "\u{f036c}";
pub const MIC_MUTED: &str = "\u{f036d}";

pub struct Audio {
    info: PluginInfo,
}

impl Audio {
    pub fn new() -> Audio {
        Audio {
            info: PluginInfo {
                id: "audio".into(),
                title: "Audio".into(),
                glyph: VOLUME[2].into(),
                widgets: vec![WidgetSpec::new("volume", "Volume"), WidgetSpec::new("mic", "Microphone")],
            },
        }
    }
}

impl Plugin for Audio {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let (percent, muted, glyph) = match id {
            "volume" => {
                let (percent, muted) = cx.levels.volume?;
                (percent, muted, if muted { MUTED } else { ramp(&VOLUME, percent) })
            }
            "mic" => {
                let (percent, muted) = cx.levels.mic?;
                (percent, muted, if muted { MIC_MUTED } else { MIC })
            }
            _ => return None,
        };
        Some(WidgetView::glyph(glyph).with_progress(if muted { 0 } else { percent }).with_text(format!("{percent}%")))
    }
}
