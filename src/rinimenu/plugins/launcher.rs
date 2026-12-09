//! A menubar button that opens rinilaunch.

use crate::config::Action;
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::ui::launcher::LauncherCmd;

const APPS: &str = "\u{f003b}";

pub struct Launcher {
    info: PluginInfo,
}

impl Launcher {
    pub fn new() -> Launcher {
        Launcher {
            info: PluginInfo {
                id: "launcher".into(),
                title: "Launcher".into(),
                glyph: APPS.into(),
                page: false,
                widgets: vec![WidgetSpec::new("launcher", "Launcher button")],
            },
        }
    }
}

impl Plugin for Launcher {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, _id: &str, _cx: &Cx<'_>) -> Option<WidgetView> {
        Some(WidgetView::glyph(APPS))
    }

    fn widget_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::Action(Action::Launcher(LauncherCmd::Open)));
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("launcher", "Apps")]
    }

    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(APPS, false))
    }

    fn tool_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::Action(Action::Launcher(LauncherCmd::Open)));
    }
}
