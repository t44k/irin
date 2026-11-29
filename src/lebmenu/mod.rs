//! lebmenu: the menubar card at the top of the strip column, with widgets from plugins.
//!
//! Each `[menu]` lane lists widget ids; the plugin that declares a widget draws it. Widgets in
//! `temporary` show under the clock for a moment when their value changes (the volume and
//! brightness keys flash theirs even when the value stays put).

pub mod external;
pub mod menubar;
pub mod panel;
pub mod plugin;
pub mod plugins;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point};

use self::menubar::{BarContent, BarLayout};
use self::panel::{Panel, cx};
use self::plugin::{Cx, Effect, Levels, OutputCx, Plugin, WidgetEntry, WidgetInput, WidgetView, WorkspaceLabel};
use crate::state::{Lebedia, State};
use crate::wm::WorkspaceKind;

struct Slot {
    plugin: Box<dyn Plugin>,
    /// Set when a call panicked; the plugin is skipped from then on.
    crashed: Option<String>,
}

/// A temporary widget being shown, on one output or (`None`) all of them.
#[derive(Debug, Clone)]
pub struct Flash {
    pub widget: String,
    pub output: Option<String>,
    pub until: Instant,
}

pub struct Lebmenu {
    plugins: Vec<Slot>,
    /// Every plugin's widgets, for the settings page.
    widgets: Vec<WidgetEntry>,
    pub panel: Panel,
    pub levels: Levels,
    pub flash: Option<Flash>,
    /// What each output's menubar showed last.
    shown: HashMap<String, BarContent>,
    /// Temporary widgets' last views (per output for per-output widgets), to spot changes.
    last_views: HashMap<(String, Option<String>), Option<WidgetView>>,
    /// Each output's workspace label, to notice switches cheaply.
    labels: Vec<(String, WorkspaceLabel)>,
    /// Widget boxes of each output's card from its last render (global logical).
    layouts: HashMap<String, (Point<f64, Logical>, BarLayout)>,
    /// Plugins' pending `WakeIn` timers.
    ticks: HashMap<usize, smithay::reexports::calloop::RegistrationToken>,
    /// The widest-looking text each lane widget showed per output, digits as zeros ("00%"):
    /// its width stays reserved, so the lanes don't shift as numbers grow and shrink.
    templates: HashMap<(String, String), String>,
}

impl Lebmenu {
    pub fn new() -> Lebmenu {
        let plugins: Vec<Slot> = plugins::builtin().into_iter().map(|plugin| Slot { plugin, crashed: None }).collect();
        let widgets = plugins
            .iter()
            .flat_map(|slot| {
                let info = slot.plugin.info();
                info.widgets.iter().map(|w| WidgetEntry { id: w.id.clone(), title: w.title.clone(), plugin: info.title.clone() })
            })
            .collect();
        Lebmenu {
            plugins,
            widgets,
            panel: Panel::default(),
            levels: Levels::default(),
            flash: None,
            shown: HashMap::new(),
            last_views: HashMap::new(),
            labels: Vec::new(),
            layouts: HashMap::new(),
            ticks: HashMap::new(),
            templates: HashMap::new(),
        }
    }

    /// The plugin declaring `widget`.
    fn provider(&self, widget: &str) -> Option<usize> {
        self.plugins
            .iter()
            .position(|slot| slot.crashed.is_none() && slot.plugin.info().widgets.iter().any(|w| w.id == widget))
    }

    fn per_output(&self, widget: &str) -> bool {
        self.plugins.iter().any(|slot| slot.plugin.info().widgets.iter().any(|w| w.id == widget && w.per_output))
    }

    pub fn external_mut(&mut self, id: &str) -> Option<&mut external::External> {
        self.plugins.iter_mut().find(|s| s.plugin.info().id == id).and_then(|s| s.plugin.as_external())
    }

    pub fn externals_mut(&mut self) -> impl Iterator<Item = &mut external::External> {
        self.plugins.iter_mut().filter_map(|s| s.plugin.as_external())
    }

    /// Adds an external plugin before the settings tab (which stays last).
    pub fn add_external(&mut self, plugin: external::External) {
        let at = self.plugins.iter().position(|s| s.plugin.info().id == "settings").unwrap_or(self.plugins.len());
        self.plugins.insert(at, Slot { plugin: Box::new(plugin), crashed: None });
    }

    pub fn remove_plugin(&mut self, id: &str) {
        self.plugins.retain(|s| s.plugin.info().id != id);
    }

    /// Rebuilds the list of widgets (external plugins announce theirs late).
    pub fn refresh_widget_list(&mut self) {
        self.widgets = self
            .plugins
            .iter()
            .flat_map(|slot| {
                let info = slot.plugin.info();
                info.widgets.iter().map(|w| WidgetEntry { id: w.id.clone(), title: w.title.clone(), plugin: info.title.clone() })
            })
            .collect();
    }

    pub fn set_layout(&mut self, output: &str, origin: Point<f64, Logical>, layout: BarLayout) {
        self.layouts.insert(output.to_string(), (origin, layout));
    }
}

/// `text` with its digits as zeros: "12%" → "00%".
fn digit_template(text: &str) -> String {
    text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect()
}

/// The text to keep room for: the widget's own reserve or the longest number-like text it
/// showed (`template` remembers it), whichever is longer. Text that changes shape (other than
/// its digits) starts over, so titles don't leave gaps behind.
fn reserve(view: &WidgetView, template: &mut String) -> Option<String> {
    if let Some(text) = view.text.as_deref().filter(|t| t.chars().count() <= 8 && t.chars().any(|c| c.is_ascii_digit())) {
        let candidate = digit_template(text);
        let shape = |t: &str| t.chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
        if shape(&candidate) != shape(template) || candidate.chars().count() > template.chars().count() {
            *template = candidate;
        }
    }
    let template = Some(template.as_str()).filter(|t| !t.is_empty());
    match (view.reserve.as_deref(), template) {
        (Some(own), Some(seen)) => Some(if seen.chars().count() > own.chars().count() { seen } else { own }.to_string()),
        (own, seen) => own.or(seen).map(str::to_string),
    }
}

/// Runs a plugin call, turning a panic into a disabled plugin instead of a dead compositor.
fn guarded<T>(slot: &mut Slot, call: impl FnOnce(&mut dyn Plugin) -> T) -> Option<T> {
    if slot.crashed.is_some() {
        return None;
    }
    match catch_unwind(AssertUnwindSafe(|| call(slot.plugin.as_mut()))) {
        Ok(value) => Some(value),
        Err(panic) => {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panicked".into());
            tracing::error!("plugin {} crashed: {message}", slot.plugin.info().id);
            slot.crashed = Some(message);
            None
        }
    }
}

impl Lebedia {
    /// Where lebmenu sits on `output`: at the top of its regular workspace's strip column.
    pub fn menu_rect(&self, output: &Output) -> Option<crate::layout::tiling::Rect> {
        if !self.config.menu.enabled {
            return None;
        }
        let ws = self.output_state(output)?.workspace;
        let area = self.workspace_area(ws, output);
        let stage = &self.config.layout.stage;
        let column = (area.size.w * stage.strip_width).round();
        let m = stage.strip_margin;
        Some(smithay::utils::Rectangle::new(
            (area.loc.x + m, area.loc.y + m).into(),
            ((column - 2.0 * m).max(1.0), self.config.menu.height).into(),
        ))
    }

    /// Whether lebmenu is drawn on `output`: not while locked, and not under a fullscreen or
    /// maximized window (of the regular or a shown special workspace).
    pub fn menu_visible(&self, output: &Output) -> bool {
        let Some(os) = self.output_state(output) else { return false };
        let covered = |ws| self.workspace(ws).is_some_and(|w| w.set().fullscreen.or(w.set().maximized).is_some());
        self.menu_rect(output).is_some()
            && !self.is_locked()
            && !covered(os.workspace)
            && !os.special.is_some_and(covered)
    }

    fn workspace_label(&self, output: &Output) -> Option<WorkspaceLabel> {
        let os = self.output_state(output)?;
        if os.special.is_some() {
            return Some(WorkspaceLabel::Special);
        }
        match &self.workspace(os.workspace)?.kind {
            WorkspaceKind::Regular(n) => Some(WorkspaceLabel::Regular(*n)),
            WorkspaceKind::Special(_) => Some(WorkspaceLabel::Special),
        }
    }

    /// A widget's view on `output` (or for no output in particular).
    fn widget_view(&mut self, widget: &str, output: Option<&Output>) -> Option<WidgetView> {
        let index = self.lebmenu.provider(widget)?;
        let label = output.and_then(|o| self.workspace_label(o));
        let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
        let slot = &mut self.lebmenu.plugins[index];
        guarded(slot, |plugin| plugin.widget(widget, &cx)).flatten()
    }

    /// What `output`'s menubar shows right now.
    pub fn bar_content(&mut self, output: &Output) -> BarContent {
        let menu = self.config.menu.clone();
        let lane = |ids: &[String], this: &mut Lebedia| -> Vec<(String, WidgetView)> {
            ids.iter().filter_map(|id| this.widget_view(id, Some(output)).map(|view| (id.clone(), view))).collect()
        };
        let mut top = lane(&menu.top, self);
        let mut bottom = lane(&menu.bottom, self);
        for (id, view) in top.iter_mut().chain(bottom.iter_mut()) {
            let template = self.lebmenu.templates.entry((output.name(), id.clone())).or_default();
            view.reserve = reserve(view, template);
        }
        let now = Instant::now();
        let flash = match &self.lebmenu.flash {
            Some(flash) if flash.until > now && flash.output.as_ref().is_none_or(|o| *o == output.name()) => {
                let widget = flash.widget.clone();
                self.widget_view(&widget, Some(output))
            }
            _ => None,
        };
        BarContent {
            clock: menu.clock.then(|| self.widget_view("clock", Some(output))).flatten().and_then(|v| v.text),
            date: menu.clock.then(|| self.widget_view("date", Some(output))).flatten().and_then(|v| v.text),
            flash,
            top,
            bottom,
        }
    }

    /// Shows a temporary widget under the clock for `[menu] flash_ms`.
    pub fn flash_widget(&mut self, widget: &str, output: Option<String>) {
        self.set_flash(widget, output);
        self.refresh_menu();
    }

    fn set_flash(&mut self, widget: &str, output: Option<String>) {
        let duration = Duration::from_millis(self.config.menu.flash_ms);
        self.lebmenu.flash = Some(Flash { widget: widget.to_string(), output, until: Instant::now() + duration });
        let _ = self.loop_handle.insert_source(Timer::from_duration(duration + Duration::from_millis(15)), |_, _, state| {
            let lb = &mut state.lebedia;
            if lb.lebmenu.flash.as_ref().is_some_and(|f| Instant::now() >= f.until) {
                lb.lebmenu.flash = None;
            }
            lb.refresh_menu();
            TimeoutAction::Drop
        });
    }

    /// Flashes temporary widgets whose value changed since the last look.
    fn flash_changes(&mut self) {
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for widget in self.config.menu.temporary.clone() {
            let targets: Vec<Option<Output>> = if self.lebmenu.per_output(&widget) {
                outputs.iter().cloned().map(Some).collect()
            } else {
                vec![None]
            };
            for output in targets {
                let view = self.widget_view(&widget, output.as_ref());
                let key = (widget.clone(), output.as_ref().map(|o| o.name()));
                let before = self.lebmenu.last_views.insert(key, view.clone());
                // The first value is no change; neither is a widget going away.
                if let (Some(Some(before)), Some(view)) = (before, view)
                    && before != view
                {
                    self.set_flash(&widget, output.as_ref().map(|o| o.name()));
                }
            }
        }
    }

    /// Queues a redraw where a menubar's content changed.
    pub fn refresh_menu(&mut self) {
        self.flash_changes();
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            let content = self.bar_content(&output);
            if self.lebmenu.shown.get(&output.name()) != Some(&content) {
                self.lebmenu.shown.insert(output.name(), content);
                if self.menu_visible(&output) {
                    self.queue_redraw(&output);
                }
            }
        }
    }

    /// Refreshes the menubars when an output switched workspaces (cheap to call every loop).
    pub fn watch_workspaces(&mut self) {
        let labels: Vec<(String, WorkspaceLabel)> = self
            .outputs
            .iter()
            .filter_map(|o| self.workspace_label(&o.output).map(|label| (o.output.name(), label)))
            .collect();
        if labels != self.lebmenu.labels {
            self.lebmenu.labels = labels;
            self.refresh_menu();
        }
    }

    /// Redraws lebmenu as the minute changes. Returns when to look again.
    pub fn clock_tick(&mut self) -> Duration {
        use chrono::Timelike;
        self.refresh_menu();
        if self.is_internally_locked() {
            // The lock screen shows the time too.
            self.queue_redraw_all();
        }
        let now = chrono::Local::now();
        let into_minute =
            Duration::from_secs(u64::from(now.second())) + Duration::from_nanos(u64::from(now.nanosecond() % 1_000_000_000));
        Duration::from_secs(60).saturating_sub(into_minute) + Duration::from_millis(20)
    }

    /// A click on `output`'s menubar at `pos` (global logical).
    pub fn menu_click(&mut self, output: &Output, pos: Point<f64, Logical>, button: u32) {
        let widget = self.lebmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.widgets.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, id)| id.clone())
        });
        let mut effects = Vec::new();
        match widget.as_deref().and_then(|w| self.lebmenu.provider(w).map(|i| (w, i))) {
            Some((widget, index)) => {
                let label = self.workspace_label(output);
                let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
                let slot = &mut self.lebmenu.plugins[index];
                guarded(slot, |plugin| plugin.widget_input(widget, WidgetInput::Click { button }, &cx, &mut effects));
                self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
            }
            // The card itself opens the home page.
            None => self.pending_effects.push((None, Effect::OpenPage("home".into()))),
        }
    }

    /// Every widget and where it shows, for `lebedia msg widgets`.
    pub fn widget_list(&self) -> serde_json::Value {
        let menu = &self.config.menu;
        let mode = |id: &str| {
            if menu.top.iter().any(|w| w == id) {
                "top"
            } else if menu.bottom.iter().any(|w| w == id) {
                "bottom"
            } else if menu.temporary.iter().any(|w| w == id) {
                "temporary"
            } else {
                "off"
            }
        };
        serde_json::Value::Array(
            self.lebmenu
                .widgets
                .iter()
                .map(|w| serde_json::json!({ "id": w.id, "title": w.title, "plugin": w.plugin, "mode": mode(&w.id) }))
                .collect(),
        )
    }

    /// Calls a plugin's `tick`, as it asked with `WakeIn`.
    fn plugin_tick(&mut self, index: usize) {
        self.lebmenu.ticks.remove(&index);
        let Some(slot) = self.lebmenu.plugins.get(index) else { return };
        if slot.crashed.is_some() {
            return;
        }
        let mut effects = Vec::new();
        let cx = cx!(self, None);
        guarded(&mut self.lebmenu.plugins[index], |plugin| plugin.tick(&cx, &mut effects));
        self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
    }
}

impl State {
    /// Carries out what plugins asked for (which may ask for more).
    pub fn run_effects(&mut self) {
        for _ in 0..16 {
            let effects = std::mem::take(&mut self.lebedia.pending_effects);
            if effects.is_empty() {
                return;
            }
            for (source, effect) in effects {
                let lb = &mut self.lebedia;
                match effect {
                    Effect::Action(action) => self.do_action(action, smithay::backend::input::InputTime::now()),
                    Effect::Media(action) => lb.media_action(action),
                    Effect::Service(cmd) => lb.service_cmd(cmd),
                    Effect::Flash(widget) => lb.flash_widget(&widget, None),
                    Effect::OpenPage(page) => lb.open_panel(None, Some(page)),
                    Effect::ClosePanel => lb.close_panel(),
                    Effect::EditConfig(edits) => lb.edit_config(&edits),
                    Effect::WakeIn(after) => {
                        if let Some(index) = source {
                            if let Some(token) = lb.lebmenu.ticks.remove(&index) {
                                lb.loop_handle.remove(token);
                            }
                            let timer = lb.loop_handle.insert_source(Timer::from_duration(after), move |_, _, state| {
                                state.lebedia.plugin_tick(index);
                                state.lebedia.refresh_panel();
                                state.run_effects();
                                TimeoutAction::Drop
                            });
                            if let Ok(token) = timer {
                                lb.lebmenu.ticks.insert(index, token);
                            }
                        }
                    }
                    Effect::Changed => {
                        lb.refresh_panel();
                        lb.refresh_menu();
                    }
                }
            }
        }
        tracing::warn!("lebmenu: plugins keep asking for more; stopping");
    }
}

/// Starts lebmenu's clock and the status worker.
pub fn start(loop_handle: &LoopHandle<'static, State>) {
    let inserted = loop_handle.insert_source(Timer::immediate(), |_, _, state| {
        TimeoutAction::ToDuration(state.lebedia.clock_tick())
    });
    if let Err(err) = inserted {
        tracing::warn!("no clock timer: {err}");
    }
    crate::ui::sysinfo::start_worker(loop_handle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_widths_are_kept() {
        let mut template = String::new();
        let view = |text: &str| WidgetView { text: Some(text.into()), ..WidgetView::default() };
        assert_eq!(reserve(&view("9%"), &mut template).as_deref(), Some("0%"));
        assert_eq!(reserve(&view("10%"), &mut template).as_deref(), Some("00%"));
        assert_eq!(reserve(&view("7%"), &mut template).as_deref(), Some("00%"), "the wider one stays");
        assert_eq!(reserve(&view("2.1k"), &mut template).as_deref(), Some("0.0k"), "a new shape starts over");
        let own = WidgetView { reserve: Some("100%".into()), ..view("5%") };
        let mut template = String::new();
        assert_eq!(reserve(&own, &mut template).as_deref(), Some("100%"));
        let mut template = String::new();
        assert_eq!(reserve(&view("Song title"), &mut template), None, "titles keep no room");
    }

    #[test]
    fn builtin_widgets_are_declared_once() {
        let menu = Lebmenu::new();
        for widget in plugins::BUILTIN_WIDGETS {
            let providers = menu.plugins.iter().filter(|s| s.plugin.info().widgets.iter().any(|w| w.id == *widget)).count();
            assert_eq!(providers, 1, "{widget}");
        }
        let declared: usize = menu.plugins.iter().map(|s| s.plugin.info().widgets.len()).sum();
        assert_eq!(declared, plugins::BUILTIN_WIDGETS.len());
    }

    #[test]
    fn a_panicking_plugin_is_disabled() {
        struct Bad(plugin::PluginInfo);
        impl Plugin for Bad {
            fn info(&self) -> &plugin::PluginInfo {
                &self.0
            }
            fn widget(&self, _id: &str, _cx: &Cx<'_>) -> Option<WidgetView> {
                panic!("boom")
            }
        }
        let info = plugin::PluginInfo { id: "bad".into(), title: "Bad".into(), glyph: String::new(), widgets: vec![], page: false };
        let mut slot = Slot { plugin: Box::new(Bad(info)), crashed: None };
        let config = crate::config::Config::default();
        let sysinfo = Default::default();
        let levels = Levels::default();
        let services = Default::default();
        let cx = Cx {
            now: chrono::Local::now(),
            config: &config,
            sysinfo: &sysinfo,
            levels: &levels,
            services: &services,
            keep_awake: Default::default(),
            output: None,
            widgets: &[],
        };
        // Silence the default panic message for this deliberate panic.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let result = guarded(&mut slot, |p| p.widget("x", &cx));
        std::panic::set_hook(hook);
        assert!(result.is_none());
        assert_eq!(slot.crashed.as_deref(), Some("boom"));
        assert!(guarded(&mut slot, |p| p.widget("x", &cx)).is_none());
    }
}
