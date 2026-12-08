//! irinmenu: the menubar card at the top of the strip column, with widgets from plugins.
//!
//! Each `[menu]` lane lists widget ids; the plugin that declares a widget draws it. Widgets in
//! `temporary` show under the clock for a moment when their value changes, across that row (the
//! volume and brightness keys flash theirs even when the value stays put).

pub mod external;
pub mod history;
pub mod inspect;
pub mod installed;
pub mod menubar;
pub mod panel;
pub mod plugin;
pub mod plugin_notify;
pub mod plugins;
pub mod popups;
pub mod traymenu;
pub mod wsmenu;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point};

use self::menubar::{BarContent, BarLayout, ClipTarget, MediaRowView, MediaTarget, PopupTarget};
use self::panel::{Panel, cx};
use self::plugin::{Cx, Effect, Levels, OutputCx, Plugin, ToolEntry, ToolView, WidgetEntry, WidgetInput, WidgetView, WorkspaceLabel};
use crate::state::{Irin, State};
use crate::wm::WorkspaceKind;

struct Slot {
    plugin: Box<dyn Plugin>,
    /// Set when a call panicked; the plugin is skipped from then on.
    crashed: Option<String>,
}

/// How tall the toolbar row is.
pub const TOOLBAR_H: f64 = 46.0;
/// How long the toolbar takes to fold out or in.
const FOLD: Duration = Duration::from_millis(170);
/// How long the toolbar stays after the pointer left the card.
const FOLD_IN_AFTER: Duration = Duration::from_millis(350);

/// Where the pointer is on a menubar card.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuHover {
    pub output: String,
    /// The toolbar button under it.
    pub tool: Option<String>,
    /// The pop-up part under it.
    pub popup: Option<PopupTarget>,
    /// The copy under it.
    pub clip: Option<ClipTarget>,
    /// The tray icon under it.
    pub tray: Option<String>,
    /// The widget under it.
    pub widget: Option<String>,
    /// The part of the media row under it.
    pub media: Option<MediaTarget>,
}

/// The toolbar folding out (to 1) or in (to 0).
#[derive(Debug, Clone, Copy)]
struct Fold {
    from: f64,
    to: f64,
    since: Instant,
}

impl Fold {
    /// Whether it's out (or on its way in or out).
    fn showing(&self, now: Instant) -> bool {
        self.at(now) > 0.0 || self.to > 0.0
    }

    fn at(&self, now: Instant) -> f64 {
        let t = (now.saturating_duration_since(self.since).as_secs_f64() / FOLD.as_secs_f64()).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    fn running(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.since) < FOLD
    }
}

/// A temporary widget being shown, on one output or (`None`) all of them.
#[derive(Debug, Clone)]
pub struct Flash {
    pub widget: String,
    pub output: Option<String>,
    pub until: Instant,
}

pub struct Irinmenu {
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
    /// The icons-only island's height per output, as last arranged for.
    island_heights: HashMap<String, f64>,
    /// Widget boxes of each output's card from its last render (global logical).
    layouts: HashMap<String, (Point<f64, Logical>, BarLayout)>,
    /// Plugins' pending `WakeIn` timers.
    ticks: HashMap<usize, smithay::reexports::calloop::RegistrationToken>,
    /// The widest-looking text each lane widget showed per output, digits as zeros ("00%"):
    /// its width stays reserved, so the lanes don't shift as numbers grow and shrink.
    templates: HashMap<(String, String), String>,
    /// Every plugin's toolbar buttons, for the settings page.
    tools: Vec<ToolEntry>,
    /// Which plugin offers each toolbar button.
    tool_owner: HashMap<String, usize>,
    /// Where the pointer is on a card.
    pub hover: Option<MenuHover>,
    /// The toolbar's fold on each output.
    folds: HashMap<String, Fold>,
    /// Each output's media row: the track it shows and since when (its text rolls from then).
    media_roll: HashMap<String, (String, Instant)>,
    /// A tray icon's menu: asked for (its item, the output and where), then shown.
    pub tray_pending: Option<(String, String, f64)>,
    pub tray_menu: Option<traymenu::TrayMenuView>,
    /// The workspace list under the workspace number, and where the pointer rests on a number
    /// (the output, since when) before it opens.
    pub ws_menu: Option<wsmenu::WsMenu>,
    pub ws_hover: Option<(String, Instant, crate::layout::tiling::Rect)>,
    /// The plugin folders found (`installed::scan`), and every external plugin as the settings
    /// page lists it.
    pub installed: Vec<installed::Installed>,
    pub plugin_entries: Vec<plugin::PluginEntry>,
}

impl Irinmenu {
    pub fn new() -> Irinmenu {
        let plugins: Vec<Slot> = plugins::builtin().into_iter().map(|plugin| Slot { plugin, crashed: None }).collect();
        let widgets = plugins
            .iter()
            .flat_map(|slot| {
                let info = slot.plugin.info();
                info.widgets.iter().map(|w| WidgetEntry { id: w.id.clone(), title: w.title.clone(), plugin: info.title.clone() })
            })
            .collect();
        let mut irinmenu = Irinmenu {
            plugins,
            widgets,
            panel: Panel::default(),
            levels: Levels::default(),
            flash: None,
            shown: HashMap::new(),
            last_views: HashMap::new(),
            labels: Vec::new(),
            island_heights: HashMap::new(),
            layouts: HashMap::new(),
            ticks: HashMap::new(),
            templates: HashMap::new(),
            tools: Vec::new(),
            tool_owner: HashMap::new(),
            hover: None,
            folds: HashMap::new(),
            media_roll: HashMap::new(),
            tray_pending: None,
            tray_menu: None,
            ws_menu: None,
            ws_hover: None,
            installed: Vec::new(),
            plugin_entries: Vec::new(),
        };
        irinmenu.refresh_tool_list();
        irinmenu
    }

    /// Rebuilds the toolbar buttons' list and owners (plugins come and go).
    fn refresh_tool_list(&mut self) {
        self.tools.clear();
        self.tool_owner.clear();
        for (index, slot) in self.plugins.iter().enumerate() {
            for tool in slot.plugin.tools() {
                self.tool_owner.entry(tool.id.clone()).or_insert(index);
                self.tools.push(ToolEntry { id: tool.id, title: tool.title, plugin: slot.plugin.info().title.clone() });
            }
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

    /// Whether plugin `id` has a page in the hub.
    pub fn has_page(&self, id: &str) -> bool {
        self.plugins.iter().any(|s| s.crashed.is_none() && s.plugin.info().id == id && s.plugin.info().page)
    }

    /// Plugin `id`'s glyph (its hub tab's).
    pub fn plugin_glyph(&self, id: &str) -> Option<String> {
        self.plugins.iter().find(|s| s.plugin.info().id == id).map(|s| s.plugin.info().glyph.clone())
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
        self.refresh_tool_list();
    }

    pub fn remove_plugin(&mut self, id: &str) {
        self.plugins.retain(|s| s.plugin.info().id != id);
        self.refresh_tool_list();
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
        self.refresh_tool_list();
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

impl Irin {
    /// How far the toolbar and tray reach as they fold out under the card.
    pub fn fold_extension(&self, output: &Output) -> f64 {
        let rows = if self.config.menu.toolbar.is_empty() { 0.0 } else { TOOLBAR_H }
            + if self.media_row().is_some() { menubar::MEDIA_H } else { 0.0 }
            + if self.services_state.tray.is_empty() { 0.0 } else { menubar::TRAY_H };
        self.irinmenu.folds.get(&output.name()).map_or(0.0, |f| f.at(Instant::now())) * rows
    }

    /// How far the card reaches below its menubar part, as last drawn: the notification list,
    /// pop-ups, copies, the fold-out, and the pinned boards last.
    pub fn menu_extension(&self, output: &Output) -> f64 {
        let motion = self.island_motion(output);
        motion.expansion() + motion.fold + self.island_band_now(output)
    }

    /// The whole card on `output`, with what folded out under the menubar.
    pub fn menu_card_rect(&self, output: &Output) -> Option<crate::layout::tiling::Rect> {
        let mut rect = self.menu_rect(output)?;
        rect.size.h += self.menu_extension(output);
        Some(rect)
    }

    /// The card is changing size on `output` (keep drawing frames).
    pub fn menu_animating(&self, output: &Output) -> bool {
        self.irinmenu.folds.get(&output.name()).is_some_and(|f| f.running(Instant::now()))
            || self.popups_animating(output)
            || self.clips_animating(output)
            || self.notify_pick_animating(output)
            || self.room_animating(output)
            || self.media_rolling(output)
    }

    /// The player the media row shows: the active one, while it plays or is paused.
    pub fn media_row(&self) -> Option<&crate::services::state::PlayerState> {
        use crate::services::state::PlaybackStatus;
        let bus = self.services_state.active_player.as_ref()?;
        self.services_state.players.iter().find(|p| p.bus == *bus).filter(|p| p.status != PlaybackStatus::Stopped)
    }

    /// The media row on `output` is out and its text rolls (it was too long when last drawn).
    fn media_rolling(&self, output: &Output) -> bool {
        let now = Instant::now();
        self.irinmenu.folds.get(&output.name()).is_some_and(|f| f.showing(now))
            && self.irinmenu.layouts.get(&output.name()).is_some_and(|(_, layout)| layout.media_rolls)
    }

    /// Folds `output`'s toolbar out or in (at once, without `animate`).
    fn fold(&mut self, output: &str, out: bool, animate: bool) {
        let now = Instant::now();
        let to = if out { 1.0 } else { 0.0 };
        let from = match self.irinmenu.folds.get(output) {
            Some(fold) if fold.to == to && (animate || !fold.running(now)) => return,
            Some(fold) => fold.at(now),
            None if !out => return,
            None => 0.0,
        };
        let from = if animate && self.config.animations.enabled { from } else { to };
        // Folding out from nothing: the media row's text starts rolling from its start.
        if out && from <= 0.0 {
            self.irinmenu.media_roll.remove(output);
        }
        self.irinmenu.folds.insert(output.to_string(), Fold { from, to, since: now });
        if let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == output) {
            self.queue_redraw(&output);
        }
    }

    /// Folds every toolbar away at once (a panel or the launcher opens below the card).
    /// Whether a toolbar fold-out shows (or is folding away), so a whole-screen shot waits.
    pub fn fold_showing(&self) -> bool {
        let now = Instant::now();
        self.irinmenu.folds.values().any(|f| f.showing(now))
    }

    pub fn fold_menus(&mut self) {
        self.irinmenu.hover = None;
        self.irinmenu.ws_hover = None;
        self.irinmenu.ws_menu = None;
        let outputs: Vec<String> = self.irinmenu.folds.keys().cloned().collect();
        for output in outputs {
            self.fold(&output, false, false);
        }
    }

    /// The pointer moved to `pos`: the toolbar folds out under it, and in again a moment after
    /// it left.
    pub fn menu_motion(&mut self, pos: Point<f64, Logical>) {
        self.ws_menu_motion(pos);
        // The workspace list counts as the card it hangs from, and covers what's under it.
        let on_list = self.irinmenu.ws_menu.as_ref().map(|m| m.output.clone()).filter(|_| self.ws_menu_contains(pos));
        let over = self
            .outputs
            .iter()
            .map(|o| o.output.clone())
            .find(|o| on_list.as_deref() == Some(o.name().as_str()) || (self.menu_visible(o) && self.menu_card_rect(o).is_some_and(|r| r.contains(pos))));
        let hover = over.map(|output| {
            if on_list.is_some() {
                return MenuHover { output: output.name(), tool: None, popup: None, clip: None, tray: None, widget: None, media: None };
            }
            let layout = self.irinmenu.layouts.get(&output.name());
            let local = layout.map(|(origin, _)| pos - *origin);
            let tool = layout.zip(local).and_then(|((_, layout), local)| {
                layout.tools.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, id)| id.clone())
            });
            let popup = layout.zip(local).and_then(|((_, layout), local)| layout.popup_at(local.x, local.y).cloned());
            let clip = layout.zip(local).and_then(|((_, layout), local)| layout.clip_at(local.x, local.y).cloned());
            let tray = layout.zip(local).and_then(|((_, layout), local)| {
                layout.tray.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, key)| key.clone())
            });
            let widget = layout.zip(local).and_then(|((_, layout), local)| {
                layout.widgets.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, id)| id.clone())
            });
            let media = layout.zip(local).and_then(|((_, layout), local)| {
                layout.media.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, target)| *target)
            });
            MenuHover { output: output.name(), tool, popup, clip, tray, widget, media }
        });
        if hover == self.irinmenu.hover {
            return;
        }
        let before = std::mem::replace(&mut self.irinmenu.hover, hover.clone());
        // Leaving the card puts an opened-out stack and the gear's choice away.
        if hover.is_none() {
            self.notify_popups.expanded = None;
            self.notify_popups.chooser = None;
        }
        if !self.config.menu.toolbar.is_empty() || !self.services_state.tray.is_empty() || self.media_row().is_some() {
            if let Some(hover) = &hover {
                self.fold(&hover.output, true, true);
            }
            if let Some(before) = before.filter(|b| hover.as_ref().is_none_or(|h| h.output != b.output)) {
                let output = before.output;
                let _ = self.loop_handle.insert_source(Timer::from_duration(FOLD_IN_AFTER), move |_, _, state| {
                    let lb = &mut state.irin;
                    // A tray icon's menu open under it, or the workspace list, keeps it out.
                    let menu = lb.irinmenu.tray_menu.as_ref().is_some_and(|m| m.output == output)
                        || lb.irinmenu.ws_menu.as_ref().is_some_and(|m| m.output == output);
                    if lb.irinmenu.hover.as_ref().is_none_or(|h| h.output != output) && !menu {
                        lb.fold(&output, false, true);
                    }
                    TimeoutAction::Drop
                });
            }
        }
        self.refresh_menu();
    }

    /// The toolbar buttons of `output`'s card.
    fn tool_views(&mut self, output: &Output) -> Vec<(String, ToolView)> {
        let label = self.workspace_label(output);
        let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
        let mut views = Vec::new();
        for id in &self.config.menu.toolbar {
            let Some(&index) = self.irinmenu.tool_owner.get(id) else { continue };
            let slot = &mut self.irinmenu.plugins[index];
            if let Some(view) = guarded(slot, |plugin| plugin.tool(id, &cx)).flatten() {
                views.push((id.clone(), view));
            }
        }
        views
    }

    /// Whether irinmenu is drawn on `output`: not while locked, and not under a fullscreen or
    /// maximized window (of the regular or a shown special workspace).
    pub fn menu_visible(&self, output: &Output) -> bool {
        let Some(os) = self.output_state(output) else { return false };
        let covered = |ws| self.workspace(ws).is_some_and(|w| w.set().fullscreen.or(w.set().maximized).is_some());
        // A critical notification shows over fullscreen windows too.
        self.menu_rect(output).is_some()
            && !self.is_locked()
            && ((!covered(os.workspace) && !os.special.is_some_and(covered)) || self.critical_popup())
    }

    fn workspace_label(&self, output: &Output) -> Option<WorkspaceLabel> {
        let os = self.output_state(output)?;
        let shown = os.special.unwrap_or(os.workspace);
        match &self.workspace(shown)?.kind {
            WorkspaceKind::Regular(n) => Some(WorkspaceLabel::Regular(*n)),
            WorkspaceKind::Special(name) => Some(WorkspaceLabel::Special(self.config.special_label(name))),
        }
    }

    /// A widget's view on `output` (or for no output in particular).
    fn widget_view(&mut self, widget: &str, output: Option<&Output>) -> Option<WidgetView> {
        let index = self.irinmenu.provider(widget)?;
        let label = output.and_then(|o| self.workspace_label(o));
        let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
        let slot = &mut self.irinmenu.plugins[index];
        guarded(slot, |plugin| plugin.widget(widget, &cx)).flatten()
    }

    /// What `output`'s menubar shows right now.
    pub fn bar_content(&mut self, output: &Output) -> BarContent {
        let menu = self.config.menu.clone();
        let lane = |ids: &[String], this: &mut Irin| -> Vec<(String, WidgetView)> {
            ids.iter().filter_map(|id| this.widget_view(id, Some(output)).map(|view| (id.clone(), view))).collect()
        };
        let mut top = lane(&menu.top, self);
        let mut bottom = lane(&menu.bottom, self);
        for (id, view) in top.iter_mut().chain(bottom.iter_mut()) {
            let template = self.irinmenu.templates.entry((output.name(), id.clone())).or_default();
            view.reserve = reserve(view, template);
        }
        let now = Instant::now();
        let flash = match &self.irinmenu.flash {
            Some(flash) if flash.until > now && flash.output.as_ref().is_none_or(|o| *o == output.name()) => {
                let widget = flash.widget.clone();
                self.widget_view(&widget, Some(output))
            }
            _ => None,
        };
        let tools = self.tool_views(output);
        let (popups, more) = self.card_popups(output);
        let clips = self.card_clips(output);
        let (notifs, notif_picking) = self.card_notifs(output);
        let hovered = self.irinmenu.hover.as_ref().filter(|h| h.output == output.name());
        let hover_popup = hovered.and_then(|h| h.popup.clone());
        let hover_tool = hovered.and_then(|h| h.tool.clone());
        let hover_clip = hovered.and_then(|h| h.clip.clone());
        let hover_tray = hovered.and_then(|h| h.tray.clone());
        let hover_widget = hovered.and_then(|h| h.widget.clone());
        let hover_media = hovered.and_then(|h| h.media);
        let media = self.media_view(output);
        let tray: Vec<menubar::TrayView> = self.services_state.tray.iter().map(|item| self.tray_view(item)).collect();
        // The hovered button's name (or what a click on a copy does, or a tray icon's tooltip)
        // shows where the date is.
        let popup_hint = match &hover_popup {
            Some(PopupTarget::Gear(id)) => {
                let app = self.services_state.notifications.list.iter().find(|n| n.id == *id).map(|n| n.app_title().to_string());
                Some(format!("How {} notifications show", app.unwrap_or_default()))
            }
            Some(PopupTarget::SetMode(_, mode)) => Some(mode.hint().to_string()),
            Some(PopupTarget::Rules(_)) => Some("All the rules".to_string()),
            _ => None,
        };
        let media_hint = hover_media.and_then(|target| {
            let player = self.media_row()?;
            Some(match target {
                MediaTarget::Open => format!("{}: open the Media page", player.identity),
                MediaTarget::Previous => "Previous".into(),
                MediaTarget::PlayPause if player.status == crate::services::state::PlaybackStatus::Playing => "Pause".into(),
                MediaTarget::PlayPause => "Play".into(),
                MediaTarget::Next => "Next".into(),
            })
        });
        let popup_hint = popup_hint.or(media_hint);
        let hint = match &hover_clip {
            Some(ClipTarget::Item(_)) => Some("Click: paste · right: copy".to_string()),
            Some(ClipTarget::More) => Some("The whole clipboard".to_string()),
            None if popup_hint.is_some() => popup_hint,
            None => hover_tray
                .as_ref()
                .and_then(|k| self.services_state.tray.iter().find(|i| i.key == *k))
                .map(|i| i.tooltip.clone())
                .or_else(|| hover_tool.as_ref().and_then(|t| self.irinmenu.tools.iter().find(|e| e.id == *t)).map(|e| e.title.clone())),
        };
        // Else the hovered widget's own: it says whose, so the widgets beside it make room
        // without it going.
        let widget_hint = hint.is_none().then(|| hover_widget.as_ref().and_then(|w| self.widget_view(w, Some(output))).and_then(|v| v.hint)).flatten();
        let hint_widget = widget_hint.is_some().then(|| hover_widget.clone()).flatten();
        let hint = hint.or(widget_hint);
        // The icons-only island (compact, or a hidden rail's strip) shows the bell and what stays
        // on screen under the clock.
        let compact = self.island_icons_only(output);
        let bell = if compact { self.widget_view("notifications", Some(output)) } else { None };
        let stationary = if compact { self.stationary_icons() } else { Vec::new() };
        BarContent {
            bell,
            stationary,
            clock: menu.clock.then(|| self.widget_view("clock", Some(output))).flatten().and_then(|v| v.text),
            workspace: self.widget_view("workspace", Some(output)),
            date: menu.clock.then(|| self.widget_view("date", Some(output))).flatten().and_then(|v| v.text),
            flash,
            top,
            bottom,
            tools,
            hover_tool,
            hint,
            hint_widget,
            popups,
            more,
            hover_popup,
            clips,
            hover_clip,
            notifs,
            notif_picking,
            picking: self.clipboard.picker.as_ref().map(|p| (p.selected + 1, self.clipboard.history.len())),
            peek: self.pick_peek(),
            tray,
            hover_tray,
            media,
            hover_media,
        }
    }

    /// The media row of `output`'s fold-out, while a player is active. Its text rolls from when
    /// the fold came out or the track changed, once it was found too long for the row.
    fn media_view(&mut self, output: &Output) -> Option<MediaRowView> {
        let player = self.media_row()?;
        let title = if player.title.is_empty() { player.identity.clone() } else { player.title.clone() };
        let artist = player.artist.clone();
        let mut view = MediaRowView {
            art: plugins::media_art(player),
            playing: player.status == crate::services::state::PlaybackStatus::Playing,
            can_previous: player.can_previous && player.can_control,
            can_next: player.can_next && player.can_control,
            can_control: player.can_control,
            title,
            artist,
            phase_ms: 0,
        };
        let track = format!("{}\u{1f}{}", view.title, view.artist);
        let now = Instant::now();
        let since = match self.irinmenu.media_roll.get(&output.name()) {
            Some((shown, since)) if *shown == track => *since,
            _ => {
                self.irinmenu.media_roll.insert(output.name(), (track, now));
                now
            }
        };
        if self.irinmenu.layouts.get(&output.name()).is_some_and(|(_, layout)| layout.media_rolls) {
            // In frame-sized steps, so equal moments draw the same pixels.
            view.phase_ms = now.duration_since(since).as_millis() as u64 / 16 * 16;
        }
        Some(view)
    }

    /// The icons-only island got taller or shorter (the bell, what stays on screen): the rails
    /// under it move.
    fn plan_island(&mut self) {
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            if self.rail_mode(&output) != crate::config::RailMode::Compact {
                continue;
            }
            let height = self.compact_island_height(&output);
            let before = self.irinmenu.island_heights.insert(output.name(), height);
            if before.is_some_and(|h| (h - height).abs() > 0.5) {
                self.arrange_output(&output);
            }
        }
    }

    /// Shows a temporary widget under the clock for `[menu] flash_ms`.
    pub fn flash_widget(&mut self, widget: &str, output: Option<String>) {
        self.set_flash(widget, output);
        self.refresh_menu();
    }

    fn set_flash(&mut self, widget: &str, output: Option<String>) {
        let duration = Duration::from_millis(self.config.menu.flash_ms);
        self.irinmenu.flash = Some(Flash { widget: widget.to_string(), output, until: Instant::now() + duration });
        let _ = self.loop_handle.insert_source(Timer::from_duration(duration + Duration::from_millis(15)), |_, _, state| {
            let lb = &mut state.irin;
            if lb.irinmenu.flash.as_ref().is_some_and(|f| Instant::now() >= f.until) {
                lb.irinmenu.flash = None;
            }
            lb.refresh_menu();
            TimeoutAction::Drop
        });
    }

    /// Flashes temporary widgets whose value changed since the last look.
    fn flash_changes(&mut self) {
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for widget in self.config.menu.temporary.clone() {
            let targets: Vec<Option<Output>> = if self.irinmenu.per_output(&widget) {
                outputs.iter().cloned().map(Some).collect()
            } else {
                vec![None]
            };
            for output in targets {
                let view = self.widget_view(&widget, output.as_ref());
                let key = (widget.clone(), output.as_ref().map(|o| o.name()));
                let before = self.irinmenu.last_views.insert(key, view.clone());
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
        self.plan_island();
        self.plan_notify_pick();
        self.plan_popups();
        self.plan_clips();
        self.plan_room();
        self.flash_changes();
        let outputs: Vec<Output> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            let content = self.bar_content(&output);
            if self.irinmenu.shown.get(&output.name()) != Some(&content) {
                self.irinmenu.shown.insert(output.name(), content);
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
        if labels != self.irinmenu.labels {
            self.irinmenu.labels = labels;
            self.refresh_menu();
        }
    }

    /// Redraws irinmenu as the minute changes. Returns when to look again.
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
        let tray = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.tray.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, key)| key.clone())
        });
        if let Some(key) = tray {
            self.tray_click(output, &key, pos, button);
            return;
        }
        let notif = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.notif_at(local.x, local.y).cloned()
        });
        if let Some(target) = notif {
            return self.notify_pick_click(target);
        }
        let popup = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.popup_at(local.x, local.y).cloned()
        });
        if let Some(target) = popup {
            use crate::config::action::NotifyAction;
            match target {
                PopupTarget::Open(id) if button == 0x111 => self.notify_action(NotifyAction::Dismiss(Some(id))),
                PopupTarget::Open(id) => self.notify_action(NotifyAction::Invoke(id, "default".into())),
                PopupTarget::Close(id) => self.notify_action(NotifyAction::Dismiss(Some(id))),
                PopupTarget::Action(id, key) => self.notify_action(NotifyAction::Invoke(id, key)),
                PopupTarget::More => self.pending_effects.push((None, Effect::OpenPage("notifications".into()))),
                PopupTarget::Expand(key) => {
                    let open = self.notify_popups.expanded.as_deref() == Some(key.as_str());
                    self.notify_popups.expanded = (!open).then_some(key);
                    self.refresh_menu();
                }
                PopupTarget::Gear(id) => {
                    self.notify_popups.chooser = (self.notify_popups.chooser != Some(id)).then_some(id);
                    self.refresh_menu();
                }
                PopupTarget::SetMode(id, mode) => {
                    self.notify_popups.chooser = None;
                    let n = self.services_state.notifications.list.iter().find(|n| n.id == id).cloned();
                    if let Some(n) = n {
                        let edits = crate::config::notify::app_mode_edits(&self.config.notifications.app, &n, mode);
                        self.edit_config(&edits);
                    }
                    self.refresh_menu();
                }
                PopupTarget::Rules(id) => {
                    self.notify_popups.chooser = None;
                    let key = self.services_state.notifications.list.iter().find(|n| n.id == id).map(|n| n.app_key()).unwrap_or_default();
                    self.pending_effects.push((None, Effect::OpenPageAt("notifications".into(), format!("rules:{key}"))));
                }
            }
            return;
        }
        let clip = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.clip_at(local.x, local.y).cloned()
        });
        if let Some(target) = clip {
            use crate::config::action::{ClipAction, ClipRef};
            let effect = match target {
                ClipTarget::Item(id) if button == 0x111 => Effect::Action(crate::config::Action::Clipboard(ClipAction::Copy(ClipRef::Id(id)))),
                ClipTarget::Item(id) => Effect::Action(crate::config::Action::Clipboard(ClipAction::Paste(ClipRef::Id(id)))),
                ClipTarget::More => Effect::OpenPage("clipboard".into()),
            };
            self.close_picker();
            self.pending_effects.push((None, effect));
            return;
        }
        let media = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.media.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, target)| *target)
        });
        if let Some(target) = media {
            use crate::services::PlayerCmd;
            // The buttons keep the fold out to show what they did; the title opens the page.
            match target {
                MediaTarget::Previous => self.player_cmd(PlayerCmd::Previous),
                MediaTarget::PlayPause => self.player_cmd(PlayerCmd::PlayPause),
                MediaTarget::Next => self.player_cmd(PlayerCmd::Next),
                MediaTarget::Open => {
                    self.fold_menus();
                    self.pending_effects.push((None, Effect::OpenPage("media".into())));
                }
            }
            self.refresh_menu();
            return;
        }
        let tool = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.tools.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, id)| id.clone())
        });
        if let Some(tool) = tool {
            let Some(&index) = self.irinmenu.tool_owner.get(&tool) else { return };
            let label = self.workspace_label(output);
            let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
            let mut effects = Vec::new();
            let slot = &mut self.irinmenu.plugins[index];
            guarded(slot, |plugin| plugin.tool_input(&tool, WidgetInput::Click { button }, &cx, &mut effects));
            // Toggles stay to show their new state; anything that opens or grabs something
            // folds the toolbar out of the way (and out of a screenshot).
            let stays = effects.iter().all(|e| {
                matches!(
                    e,
                    Effect::Action(crate::config::Action::KeepAwake(_) | crate::config::Action::Night(_))
                        | Effect::Service(_)
                        | Effect::Changed
                        | Effect::EditConfig(_)
                )
            });
            if !stays {
                self.fold_menus();
            }
            self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
            self.refresh_menu();
            return;
        }
        let widget = self.irinmenu.layouts.get(&output.name()).and_then(|(origin, layout)| {
            let local = pos - *origin;
            layout.widgets.iter().find(|(b, _)| b.contains(local.x, local.y)).map(|(_, id)| id.clone())
        });
        // The workspace number opens the workspace list (hovering does too, but a finger can't).
        if widget.as_deref() == Some("workspace") {
            self.open_ws_menu(&output.name(), None);
            return;
        }
        let mut effects = Vec::new();
        match widget.as_deref().and_then(|w| self.irinmenu.provider(w).map(|i| (w, i))) {
            Some((widget, index)) => {
                let label = self.workspace_label(output);
                let cx = cx!(self, label.map(|workspace| OutputCx { workspace }));
                let slot = &mut self.irinmenu.plugins[index];
                guarded(slot, |plugin| plugin.widget_input(widget, WidgetInput::Click { button }, &cx, &mut effects));
                self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
            }
            // The card itself opens the home page.
            None => self.pending_effects.push((None, Effect::OpenPage("home".into()))),
        }
    }

    /// Every widget and where it shows, for `irin msg widgets`.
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
            self.irinmenu
                .widgets
                .iter()
                .map(|w| serde_json::json!({ "id": w.id, "title": w.title, "plugin": w.plugin, "mode": mode(&w.id) }))
                .collect(),
        )
    }

    /// Calls a plugin's `tick`, as it asked with `WakeIn`.
    fn plugin_tick(&mut self, index: usize) {
        self.irinmenu.ticks.remove(&index);
        let Some(slot) = self.irinmenu.plugins.get(index) else { return };
        if slot.crashed.is_some() {
            return;
        }
        let mut effects = Vec::new();
        let cx = cx!(self, None);
        guarded(&mut self.irinmenu.plugins[index], |plugin| plugin.tick(&cx, &mut effects));
        self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
    }
}

impl State {
    /// Carries out what plugins asked for (which may ask for more).
    pub fn run_effects(&mut self) {
        for _ in 0..16 {
            let effects = std::mem::take(&mut self.irin.pending_effects);
            if effects.is_empty() {
                return;
            }
            for (source, effect) in effects {
                let lb = &mut self.irin;
                match effect {
                    Effect::Action(action) => self.do_action(action, smithay::backend::input::InputTime::now()),
                    Effect::Media(action) => lb.media_action(action),
                    Effect::Service(cmd) => lb.service_cmd(cmd),
                    Effect::Flash(widget) => lb.flash_widget(&widget, None),
                    Effect::OpenPage(page) => lb.open_panel(None, Some(page)),
                    Effect::OpenPageAt(page, arg) => lb.open_page_at(&page, &arg),
                    Effect::ClosePanel => lb.close_panel(),
                    Effect::EditConfig(edits) => lb.edit_config(&edits),
                    Effect::WakeIn(after) => {
                        if let Some(index) = source {
                            if let Some(token) = lb.irinmenu.ticks.remove(&index) {
                                lb.loop_handle.remove(token);
                            }
                            let timer = lb.loop_handle.insert_source(Timer::from_duration(after), move |_, _, state| {
                                state.irin.plugin_tick(index);
                                state.irin.refresh_panel();
                                state.run_effects();
                                TimeoutAction::Drop
                            });
                            if let Ok(token) = timer {
                                lb.irinmenu.ticks.insert(index, token);
                            }
                        }
                    }
                    Effect::Changed => {
                        lb.refresh_panel();
                        lb.refresh_menu();
                    }
                    Effect::WatchProcs(view) => lb.watch_procs(view),
                }
            }
        }
        tracing::warn!("irinmenu: plugins keep asking for more; stopping");
    }
}

/// Starts irinmenu's clock and the status worker.
pub fn start(loop_handle: &LoopHandle<'static, State>) {
    let inserted = loop_handle.insert_source(Timer::immediate(), |_, _, state| {
        TimeoutAction::ToDuration(state.irin.clock_tick())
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
        let menu = Irinmenu::new();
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
            procs: &Default::default(),
            levels: &levels,
            services: &services,
            keep_awake: Default::default(),
            awake_hold: None,
            output: None,
            widgets: &[],
            tools: &[],
            notification_images: &HashMap::new(),
            clipboard: &Default::default(),
            monitors: &Default::default(),
            night: &Default::default(),
            plugins: &[],
            kb_layout: &(0, Vec::new()),
            input_devices: &[],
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
