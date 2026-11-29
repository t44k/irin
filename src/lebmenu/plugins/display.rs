//! The brightness widget (temporary by default).

use super::ramp;
use crate::config::action::MediaAction;
use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::ui::node::{Node, Num, UiEvent};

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
                page: false,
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

    fn control(&self, cx: &Cx<'_>) -> Option<Node> {
        let percent = cx.levels.brightness?;
        Some(Node::Slider {
            id: "brightness".into(),
            value: Num::from(f32::from(percent) / 100.0),
            glyph: Some(ramp(&BRIGHTNESS, percent).into()),
            label: Some(format!("{percent}%")),
        })
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if let UiEvent::Slide { id, value, .. } = event
            && id == "brightness"
        {
            out.push(Effect::Media(MediaAction::SetBrightness((value * 100.0).round() as u8)));
        }
    }
}
