//! A toolbar button for screenshots (the `screenshot` action): the screen it's on, saved and
//! copied (left click), or a region for `[screenshot] editor` (right click).

use crate::config::Action;
use crate::config::action::ShotTarget;
use crate::irinmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};

const SCREENSHOT: &str = "\u{f0e51}";
const BTN_RIGHT: u32 = 0x111;

pub struct Screenshot {
    info: PluginInfo,
}

impl Screenshot {
    pub fn new() -> Screenshot {
        Screenshot {
            info: PluginInfo { id: "screenshot".into(), title: "Screenshot".into(), glyph: SCREENSHOT.into(), page: false, widgets: Vec::new() },
        }
    }
}

impl Plugin for Screenshot {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("screenshot", "Screenshot")]
    }

    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(SCREENSHOT, false))
    }

    fn tool_input(&mut self, _id: &str, input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let WidgetInput::Click { button } = input;
        // The screen it's on, saved and copied; a right click picks a region for the editor.
        let region = button == BTN_RIGHT;
        let target = if region { ShotTarget::Region } else { ShotTarget::Screen };
        out.push(Effect::Action(Action::Screenshot { target, edit: region }));
    }
}
