//! The plugin interface. Every page and menubar widget comes from a [`Plugin`]: the built-in
//! ones are Rust types in `plugins/`, external ones talk JSON over a pipe.
//!
//! Plugins are views over state: they read what they need from [`Cx`] and answer with widget
//! views and node trees; what they want done comes back as [`Effect`]s.

use serde::{Deserialize, Serialize};

use crate::config::{Action, Config};
use crate::theme::Role;
use crate::ui::sysinfo::SysInfo;

/// How a widget shows in the menubar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetMode {
    /// In its lane, whenever it has something to show.
    Show,
    /// For a moment under the clock when its value changes.
    Temporary,
    Off,
}

#[derive(Debug, Clone)]
pub struct WidgetSpec {
    pub id: String,
    /// For the settings page.
    pub title: String,
    /// Different on each output (the workspace).
    pub per_output: bool,
}

impl WidgetSpec {
    pub fn new(id: &str, title: &str) -> WidgetSpec {
        WidgetSpec { id: id.into(), title: title.into(), per_output: false }
    }
}

#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub id: String,
    pub title: String,
    /// Nerd Font glyph for its tab.
    pub glyph: String,
    pub widgets: Vec<WidgetSpec>,
}

/// A widget as drawn in the menubar: a glyph, an optional bar and a short text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WidgetView {
    pub glyph: Option<String>,
    pub text: Option<String>,
    /// 0..=100 for a small bar.
    pub progress: Option<u8>,
    /// Glyph and text color; `on_surface` by default.
    pub color: Option<Role>,
    /// The bar's color; the accent by default.
    pub bar: Option<Role>,
    /// Drawn in a rounded box (the workspace).
    pub boxed: bool,
}

impl WidgetView {
    pub fn glyph(glyph: &str) -> WidgetView {
        WidgetView { glyph: Some(glyph.into()), ..WidgetView::default() }
    }

    pub fn with_text(mut self, text: impl Into<String>) -> WidgetView {
        self.text = Some(text.into());
        self
    }

    pub fn with_progress(mut self, percent: u8) -> WidgetView {
        self.progress = Some(percent.min(100));
        self
    }

    pub fn with_color(mut self, role: Role) -> WidgetView {
        self.color = Some(role);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WorkspaceLabel {
    Regular(u32),
    Special,
}

/// The output a per-output widget is drawn on.
pub struct OutputCx<'a> {
    pub name: &'a str,
    pub workspace: WorkspaceLabel,
}

/// The last known volume, microphone and brightness levels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Levels {
    /// Percent and whether muted.
    pub volume: Option<(u8, bool)>,
    pub mic: Option<(u8, bool)>,
    pub brightness: Option<u8>,
}

/// What plugins see.
pub struct Cx<'a> {
    pub now: chrono::DateTime<chrono::Local>,
    pub config: &'a Config,
    pub sysinfo: &'a SysInfo,
    pub levels: &'a Levels,
    pub output: Option<OutputCx<'a>>,
}

/// What plugins ask for.
#[derive(Debug, Clone)]
pub enum Effect {
    /// A compositor action, as from a bind.
    Action(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetInput {
    Click { button: u32 },
}

pub trait Plugin {
    fn info(&self) -> &PluginInfo;

    /// The widget's current look, or `None` when it has nothing to show.
    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView>;

    /// A click on one of its menubar widgets.
    fn widget_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::Action(Action::Launcher(crate::ui::launcher::LauncherCmd::Open)));
    }
}
