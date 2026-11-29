//! Volume and microphone widgets (temporary by default: they flash when a key changes them).

use super::ramp;
use crate::config::action::MediaAction;
use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::ui::node::{Node, Num, UiEvent};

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
                page: false,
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

    fn tile(&self, cx: &Cx<'_>) -> Option<Node> {
        let muted = cx.levels.mic.map(|(_, muted)| muted);
        Some(Node::Tile {
            id: "mic".into(),
            glyph: if muted == Some(true) { MIC_MUTED } else { MIC }.into(),
            label: "Microphone".into(),
            detail: muted.map(|m| if m { "Muted" } else { "On" }.into()),
            active: muted == Some(false),
        })
    }

    fn control(&self, cx: &Cx<'_>) -> Option<Node> {
        let (percent, muted) = cx.levels.volume?;
        Some(Node::Slider {
            id: "volume".into(),
            value: Num::from(f32::from(percent.min(100)) / 100.0),
            glyph: Some(if muted { MUTED } else { ramp(&VOLUME, percent) }.into()),
            label: Some(if muted { "Muted".into() } else { format!("{percent}%") }),
        })
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        match event {
            UiEvent::Click { id } if id == "mic" => out.push(Effect::Media(MediaAction::MicMute)),
            UiEvent::Slide { id, value, .. } if id == "volume" => {
                out.push(Effect::Media(MediaAction::SetVolume((value * 100.0).round() as u8)));
            }
            _ => {}
        }
    }
}
