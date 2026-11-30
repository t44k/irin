//! The workspace this output shows, in a box: its number, or "S" in the special color while a
//! special workspace is up.

use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetInput, WidgetSpec, WidgetView, WorkspaceLabel};
use crate::theme::Role;

pub struct Workspace {
    info: PluginInfo,
}

impl Workspace {
    pub fn new() -> Workspace {
        Workspace {
            info: PluginInfo {
                id: "workspace".into(),
                title: "Workspace".into(),
                glyph: "\u{f0570}".into(),
                page: false,
                widgets: vec![WidgetSpec { per_output: true, ..WidgetSpec::new("workspace", "Workspace") }],
            },
        }
    }
}

impl Plugin for Workspace {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, _id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let output = cx.output.as_ref()?;
        let view = match &output.workspace {
            WorkspaceLabel::Regular(n) => WidgetView { text: Some(n.to_string()), ..WidgetView::default() },
            WorkspaceLabel::Special => WidgetView { text: Some("S".into()), color: Some(Role::Tertiary), ..WidgetView::default() },
        };
        Some(WidgetView { boxed: true, ..view })
    }

    /// Just an indicator.
    fn widget_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::lebmenu::plugin::{Levels, OutputCx};

    #[test]
    fn numbers_and_special() {
        let config = Config::default();
        let sysinfo = Default::default();
        let levels = Levels::default();
        let services = Default::default();
        let view = |label| {
            let cx = Cx {
                now: chrono::Local::now(),
                config: &config,
                sysinfo: &sysinfo,
                levels: &levels,
                services: &services,
                keep_awake: Default::default(),
                output: Some(OutputCx { workspace: label }),
                widgets: &[],
                tools: &[],
                notification_images: &Default::default(),
                clipboard: &Default::default(),
            monitors: &Default::default(),
            night: &Default::default(),
            };
            Workspace::new().widget("workspace", &cx).unwrap()
        };
        let three = view(WorkspaceLabel::Regular(3));
        assert_eq!((three.text.as_deref(), three.boxed, three.color), (Some("3"), true, None));
        let special = view(WorkspaceLabel::Special);
        assert_eq!((special.text.as_deref(), special.color), (Some("S"), Some(Role::Tertiary)));
    }
}
