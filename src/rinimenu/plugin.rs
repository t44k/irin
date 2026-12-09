//! The plugin interface. Every page and menubar widget comes from a [`Plugin`]: the built-in
//! ones are Rust types in `plugins/`, external ones talk JSON over a pipe.
//!
//! Plugins are views over state: they read what they need from [`Cx`] and answer with widget
//! views and node trees; what they want done comes back as [`Effect`]s.

use std::time::Duration;

use crate::config::action::MediaAction;
use crate::config::edit::ConfigEdit;
use crate::config::{Action, Config};
use crate::services::ServiceCmd;
use crate::services::state::ServicesState;
use crate::theme::{ColorRef, Role};
use crate::ui::node::{Node, UiEvent};
use crate::ui::sysinfo::SysInfo;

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

/// A toolbar button a plugin offers.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub id: String,
    /// Shown while the pointer is on it, and on the settings page.
    pub title: String,
}

impl ToolSpec {
    pub fn new(id: &str, title: &str) -> ToolSpec {
        ToolSpec { id: id.into(), title: title.into() }
    }
}

/// A toolbar button as drawn: a glyph, lit while its thing is on, with an optional count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ToolView {
    pub glyph: String,
    pub active: bool,
    pub badge: Option<String>,
}

impl ToolView {
    pub fn new(glyph: &str, active: bool) -> ToolView {
        ToolView { glyph: glyph.into(), active, badge: None }
    }
}

/// A tool any plugin offers, for the settings page.
#[derive(Debug, Clone)]
pub struct ToolEntry {
    pub id: String,
    pub title: String,
    pub plugin: String,
}

#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub id: String,
    pub title: String,
    /// Nerd Font glyph for its tab.
    pub glyph: String,
    pub widgets: Vec<WidgetSpec>,
    /// Has a page in the control center (a tab, in registry order).
    pub page: bool,
}

/// A widget as drawn in the menubar: a glyph, an optional bar and a short text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WidgetView {
    pub glyph: Option<String>,
    pub text: Option<String>,
    /// 0..=100 for a small bar.
    pub progress: Option<u8>,
    /// Glyph and text color (a role, `role/alpha` or hex); `on_surface` by default.
    pub color: Option<ColorRef>,
    /// The bar's color; the accent by default.
    pub bar: Option<ColorRef>,
    /// Drawn in a rounded box (the workspace).
    pub boxed: bool,
    /// The text's widest likely value ("100%"): its width is kept, so changing values don't
    /// push the widgets beside it around.
    pub reserve: Option<String>,
    /// A second bar, under `progress`, in segments: each one's length as a weight (any unit, all
    /// of them make up the bar) and its colour.
    pub segments: Vec<(u32, Ink)>,
    /// What shows under the clock while the pointer is on it.
    pub hint: Option<String>,
}

/// A bar segment's colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ink {
    /// The bar's own (`bar`, the accent by default).
    Bar,
    /// The empty track's.
    Track,
    Role(Role),
    /// A role's colour stronger: its hue, saturated, at a mid tone (stands out from the soft
    /// roles; swap in use).
    Strong(Role),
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

    /// "42%", with room kept for "100%".
    pub fn with_percent(mut self, percent: u8) -> WidgetView {
        self.text = Some(format!("{percent}%"));
        self.reserve = Some("100%".into());
        self
    }

    pub fn with_color(mut self, color: impl Into<ColorRef>) -> WidgetView {
        self.color = Some(color.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WorkspaceLabel {
    Regular(u32),
    /// A special workspace, by its `label` ("S" without one).
    Special(String),
}

/// The output a per-output widget is drawn on.
pub struct OutputCx {
    pub workspace: WorkspaceLabel,
}

/// The last known volume, microphone and brightness levels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Levels {
    /// Percent and whether muted.
    pub volume: Option<(u8, bool)>,
    pub mic: Option<(u8, bool)>,
    pub brightness: Option<u8>,
    /// Sound outputs and inputs, read while the media page shows.
    pub devices: Vec<crate::ui::media::AudioDevice>,
}

/// A widget any plugin offers, for the settings page.
#[derive(Debug, Clone)]
pub struct WidgetEntry {
    pub id: String,
    pub title: String,
    pub plugin: String,
}

/// A monitor, as the Monitors page shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorCx {
    /// The connector (`eDP-1`).
    pub name: String,
    /// "<make> <model> <serial>".
    pub description: String,
    /// Width and height in pixels, refresh in mHz.
    pub mode: Option<(i32, i32, i32)>,
    pub scale: f64,
    /// What night light does on it.
    pub night: Option<crate::night::OutputNight>,
    /// Whether touch on it is used (`[[output]] touch`).
    pub touch: bool,
    /// The touchscreens on it.
    pub touchscreens: Vec<String>,
    /// The built-in panel.
    pub builtin: bool,
}

/// The monitors and the touchscreens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorsCx {
    pub monitors: Vec<MonitorCx>,
    /// Every touchscreen, and the monitor it's on.
    pub touchscreens: Vec<(String, Option<String>)>,
}

/// What plugins see.
pub struct Cx<'a> {
    pub now: chrono::DateTime<chrono::Local>,
    pub config: &'a Config,
    pub sysinfo: &'a SysInfo,
    /// The apps behind a System page graph, while its flyout shows them.
    pub procs: &'a crate::ui::procs::Procs,
    pub levels: &'a Levels,
    pub services: &'a ServicesState,
    pub keep_awake: crate::power::KeepAwake,
    /// Media or a call keeping the session awake.
    pub awake_hold: Option<crate::power::awake::Hold>,
    pub output: Option<OutputCx>,
    /// Every widget of every plugin.
    pub widgets: &'a [WidgetEntry],
    /// Every toolbar button of every plugin.
    pub tools: &'a [ToolEntry],
    /// Pictures that came with notifications (drawn as `notif:<id>`).
    pub notification_images: &'a std::collections::HashMap<u32, cairo::ImageSurface>,
    /// The clipboard history (pictures drawn as `clip:<id>`).
    pub clipboard: &'a crate::clipboard::Clipboard,
    pub monitors: &'a MonitorsCx,
    /// Night light's override and preview.
    pub night: &'a crate::night::NightState,
    /// External plugins, installed or configured, for the settings page.
    pub plugins: &'a [PluginEntry],
    /// The keyboard's layouts and the one in use.
    pub kb_layout: &'a (usize, Vec<String>),
    /// Keyboards, mice and touchpads plugged in.
    pub input_devices: &'a [crate::input::InputDevice],
}

/// An external plugin as the settings page lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginEntry {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// In the plugins folder (else only in the config, with its own `exec`).
    pub installed: bool,
    /// Switched on: `[plugins.<id>]` is there, without `enabled = false`.
    pub enabled: bool,
    /// Its widgets' titles, once it said what they are.
    pub widgets: Vec<String>,
    /// Its glyph (as it said hello, else its manifest's).
    pub glyph: Option<String>,
    pub state: PluginState,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PluginState {
    Off,
    Starting,
    Running,
    /// It exited (or couldn't start): why, and the last line it wrote to stderr.
    NotRunning { reason: String, error: Option<String> },
    /// The config names it, but there's neither an `exec` nor a folder for it.
    NotInstalled,
    /// Its folder can't be used (a bad manifest or name).
    Broken(String),
}

/// What plugins ask for.
#[derive(Debug, Clone)]
pub enum Effect {
    /// A compositor action, as from a bind.
    Action(Action),
    Media(MediaAction),
    /// A request to a system service.
    Service(ServiceCmd),
    /// Shows a widget under the clock for a moment.
    Flash(String),
    /// Opens the control center on a plugin's page.
    OpenPage(String),
    /// Opens a plugin's page at something on it (its `open_at` gets the second part).
    OpenPageAt(String, String),
    ClosePanel,
    /// Changes the config file (and applies it).
    EditConfig(Vec<ConfigEdit>),
    /// Calls the plugin's `tick` after this long.
    WakeIn(Duration),
    /// The plugin's own state changed: redraw its page.
    Changed,
    /// Reads the processes for a view of them (`None`: stops reading them).
    WatchProcs(Option<crate::ui::procs::ProcView>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetInput {
    Click { button: u32 },
}

/// Node ids are the plugin's own: the panel namespaces them and hands events back with them.
pub trait Plugin {
    fn info(&self) -> &PluginInfo;

    /// The widget's current look, or `None` when it has nothing to show.
    fn widget(&self, _id: &str, _cx: &Cx<'_>) -> Option<WidgetView> {
        None
    }

    /// A click on one of its menubar widgets; opens its page (or the home page) by default.
    fn widget_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::OpenPage(self.info().id.clone()));
    }

    /// The toolbar buttons it offers (shown under the menubar while the pointer is on it).
    fn tools(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    /// A toolbar button's current look, or `None` when it has nothing to offer now.
    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        None
    }

    /// A click on one of its toolbar buttons; opens its page by default.
    fn tool_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::OpenPage(self.info().id.clone()));
    }

    /// Its control-center page.
    fn page(&self, _cx: &Cx<'_>) -> Option<Node> {
        None
    }

    /// Shortcut tiles on the home page.
    fn tiles(&self, _cx: &Cx<'_>) -> Vec<Node> {
        Vec::new()
    }

    /// A control row (a slider) in the home page's controls card.
    fn control(&self, _cx: &Cx<'_>) -> Option<Node> {
        None
    }

    /// A card on the home page.
    fn card(&self, _cx: &Cx<'_>) -> Option<Node> {
        None
    }

    /// A panel beside the hub, next to its page (the System page's process list), while the
    /// page shows; the hub places it and hands its events to `event` like the page's.
    fn flyout(&self, _cx: &Cx<'_>) -> Option<Node> {
        None
    }

    /// Escape on the hub while the flyout shows: it should go.
    fn close_flyout(&mut self, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}

    fn event(&mut self, _event: UiEvent, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}

    /// Its page was shown or hidden (to start or stop scanning, polling, countdowns).
    fn page_visible(&mut self, _visible: bool, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}

    /// The page was opened at `arg` (`menu open <page> <arg>`, another page's link): after
    /// `page_visible`.
    fn open_at(&mut self, _arg: &str, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}

    /// Called after a `WakeIn`.
    fn tick(&mut self, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {}

    /// The external plugin behind this, if it is one.
    fn as_external(&mut self) -> Option<&mut super::external::External> {
        None
    }
}
