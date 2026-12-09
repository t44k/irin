//! The workspace this output shows, in a box: its number, or a special workspace's label ("S"
//! unless its `label` says otherwise) in the special color while one is up.

use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetInput, WidgetSpec, WidgetView, WorkspaceLabel};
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
            WorkspaceLabel::Special(label) => WidgetView { text: Some(label.clone()), color: Some(Role::Tertiary.into()), ..WidgetView::default() },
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
    use crate::rinimenu::plugin::{Levels, OutputCx};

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
                procs: &Default::default(),
                levels: &levels,
                services: &services,
                keep_awake: Default::default(),
                awake_hold: None,
                output: Some(OutputCx { workspace: label }),
                widgets: &[],
                tools: &[],
                notification_images: &Default::default(),
                clipboard: &Default::default(),
            monitors: &Default::default(),
            night: &Default::default(),
            plugins: &[],
            kb_layout: &(0, Vec::new()),
            input_devices: &[],
            };
            Workspace::new().widget("workspace", &cx).unwrap()
        };
        let three = view(WorkspaceLabel::Regular(3));
        assert_eq!((three.text.as_deref(), three.boxed, three.color), (Some("3"), true, None));
        let special = view(WorkspaceLabel::Special("S".into()));
        assert_eq!((special.text.as_deref(), special.color), (Some("S"), Some(Role::Tertiary.into())));
        assert_eq!(view(WorkspaceLabel::Special("~".into())).text.as_deref(), Some("~"));
    }
}
