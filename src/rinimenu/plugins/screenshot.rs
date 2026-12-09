//! A toolbar button for screenshots (the `screenshot` action), as Print and Mod+Print: an area,
//! saved and copied (left click), or an area for `[screenshot] editor` (right click).

use crate::config::Action;
use crate::config::action::ShotTarget;
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};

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
        // An area, saved and copied; a right click picks one for the editor.
        out.push(Effect::Action(Action::Screenshot { target: ShotTarget::Region, edit: button == BTN_RIGHT }));
    }
}
