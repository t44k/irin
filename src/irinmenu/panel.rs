//! The control center: a panel under the menubar card with a sidebar of tabs (one per plugin
//! page) and the selected page, drawn from the plugin's node tree.
//!
//! Plugins name their nodes with their own ids; the panel prefixes them with the plugin id
//! (`wifi/connect`) so an event finds its way back, and strips the prefix again on delivery.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle};

use super::plugin::Cx;
use super::{Irinmenu, guarded};
use crate::secret::Secret;
use crate::state::Irin;
use crate::ui::node::draw::{InputView, Interaction, Look};
use crate::ui::node::hit::{Regions, Target};
use crate::ui::node::layout::{Bounds, LayoutCx, layout};
use crate::ui::node::text::{Fonts, PangoMeasure, layout_on};
use crate::ui::node::{Node, Num, UiEvent};
use crate::ui::{UiBuffer, UiElement, layout_size, rounded_rect, set_color};
use crate::wm::output_geometry;

const SIDEBAR: f64 = 56.0;
const TAB: f64 = 40.0;
const PAD: f64 = 16.0;
const HEADER: f64 = 48.0;
const FADE: Duration = Duration::from_millis(140);
/// How far a wheel step moves a slider.
const SLIDER_STEP: f32 = 0.05;
const PAGE_SCROLL: &str = "panel/page";
/// The flyout beside the hub: its scroll id, width (less where the screen has less room, none
/// below the least) and the gap between them.
const FLYOUT_SCROLL: &str = "panel/flyout";
const FLYOUT_W: f64 = 560.0;
const FLYOUT_MIN_W: f64 = 320.0;
const FLYOUT_GAP: f64 = 8.0;

/// Keys the panel acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKey {
    Escape,
    Enter,
    Space,
    Backspace,
    DeleteWord,
    Clear,
    Up,
    Down,
    Left,
    Right,
    Tab,
    BackTab,
    Digit(u8),
}

impl PanelKey {
    pub fn repeats(self) -> bool {
        !matches!(self, PanelKey::Escape | PanelKey::Enter | PanelKey::Space | PanelKey::Digit(_))
    }
}

/// `menu …`: the control center.
#[derive(Clone, PartialEq)]
pub enum MenuCmd {
    Toggle(Option<String>),
    Open(Option<String>),
    Close,
    Key(PanelKey),
    /// Clicks the region with this key (`button:home/lock`), for scripts and tests.
    Press(String),
    /// Types into the focused input, for scripts and tests.
    Type(String),
    /// Opens a page at something on it (`menu open notifications rules:firefox`).
    OpenAt(String, String),
}

// Typed text stays out of the (debug) action log.
impl std::fmt::Debug for MenuCmd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MenuCmd::Toggle(page) => f.debug_tuple("Toggle").field(page).finish(),
            MenuCmd::Open(page) => f.debug_tuple("Open").field(page).finish(),
            MenuCmd::Close => f.write_str("Close"),
            MenuCmd::Key(key) => f.debug_tuple("Key").field(key).finish(),
            MenuCmd::Press(key) => f.debug_tuple("Press").field(key).finish(),
            MenuCmd::OpenAt(page, arg) => f.debug_tuple("OpenAt").field(page).field(arg).finish(),
            MenuCmd::Type(_) => f.write_str("Type(<redacted>)"),
        }
    }
}

struct Drag {
    /// The slider's namespaced id and its track (panel-local).
    id: String,
    track: Bounds,
    value: f32,
}

pub struct Panel {
    pub output: Option<Output>,
    /// The plugin whose page is shown.
    pub page: String,
    hover: Option<String>,
    pressed: Option<String>,
    focus: Option<String>,
    drafts: HashMap<String, Secret>,
    scroll: HashMap<String, f64>,
    drag: Option<Drag>,
    error: Option<(String, Instant)>,
    opened: Instant,
    buffer: UiBuffer,
    measure: Option<PangoMeasure>,
    /// From the last render, panel-local: page regions and sidebar tabs.
    regions: Regions,
    tabs: Vec<(Bounds, String)>,
    /// Panel rect (global logical) of the last render.
    rect: Option<Rectangle<f64, Logical>>,
    /// The window settings view (Mod+I): the panel over the canvas for one window's rule.
    pub inspect: Option<super::inspect::Inspect>,
    /// The page's flyout beside the hub: where it was last drawn (global logical), when it
    /// appeared, and its pixels.
    flyout_rect: Option<Rectangle<f64, Logical>>,
    flyout_opened: Instant,
    flyout_buffer: UiBuffer,
}

impl Default for Panel {
    fn default() -> Panel {
        Panel {
            output: None,
            page: "home".into(),
            hover: None,
            pressed: None,
            focus: None,
            drafts: HashMap::new(),
            scroll: HashMap::new(),
            drag: None,
            error: None,
            opened: Instant::now(),
            buffer: UiBuffer::default(),
            measure: None,
            regions: Regions::default(),
            tabs: Vec::new(),
            rect: None,
            inspect: None,
            flyout_rect: None,
            flyout_opened: Instant::now(),
            flyout_buffer: UiBuffer::default(),
        }
    }
}

impl super::Irinmenu {
    /// Where the panel was last drawn (global logical).
    pub fn panel_rect_drawn(&self) -> Option<Rectangle<f64, Logical>> {
        self.panel.rect
    }
}

impl Panel {
    pub fn is_open(&self) -> bool {
        self.output.is_some()
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn has_focus(&self) -> bool {
        self.focus.is_some()
    }

    /// Puts the keyboard in the input `id` (namespaced, `plugin/input`).
    pub fn focus_input(&mut self, id: &str) {
        self.focus = Some(format!("input:{id}"));
    }

    /// Takes what was typed into an input (it's gone from the panel afterwards).
    /// Puts text into a field (namespaced id), as if typed.
    pub(super) fn set_draft(&mut self, input: &str, text: String) {
        self.drafts.insert(input.to_string(), Secret::new(text));
    }

    fn take_draft(&mut self, input: &str) -> Secret {
        if self.focus.as_deref().is_some_and(|f| f.strip_prefix("input:") == Some(input)) {
            self.focus = None;
        }
        self.drafts.remove(input).unwrap_or_default()
    }

    /// Forgets everything typed and any interaction in progress.
    fn reset(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.focus = None;
        self.drafts.clear();
        self.drag = None;
        self.error = None;
        self.flyout_rect = None;
    }

    /// Whether a flyout shows beside the hub.
    pub fn flyout_open(&self) -> bool {
        self.flyout_rect.is_some()
    }
}

/// Splits `wifi/connect` into the plugin and its own id.
fn split_id(id: &str) -> Option<(&str, &str)> {
    id.split_once('/')
}

/// Prefixes every id in `node` with `plugin/`.
fn namespace(node: &mut Node, plugin: &str) {
    let prefix = |id: &mut String| *id = format!("{plugin}/{id}");
    match node {
        Node::Column { children, .. } | Node::Row { children, .. } | Node::Grid { children, .. } => {
            children.iter_mut().for_each(|c| namespace(c, plugin));
        }
        Node::Card { child, .. } => namespace(child, plugin),
        Node::Scroll { id, child, .. } => {
            prefix(id);
            namespace(child, plugin);
        }
        Node::Strip { id, children, .. } => {
            prefix(id);
            children.iter_mut().for_each(|c| namespace(c, plugin));
        }
        Node::Button { id, submit, .. } => {
            prefix(id);
            if let Some(input) = submit {
                prefix(input);
            }
        }
        Node::Tile { id, .. }
        | Node::Toggle { id, .. }
        | Node::Segmented { id, .. }
        | Node::Slider { id, .. }
        | Node::Stepper { id, .. }
        | Node::Input { id, .. } => prefix(id),
        Node::Graph { id: Some(id), .. } => prefix(id),
        Node::List { id, items } => {
            prefix(id);
            for item in items {
                if let Some(expanded) = &mut item.expanded {
                    namespace(expanded, plugin);
                }
            }
        }
        _ => {}
    }
}

/// Shows a slider at `value` while it is being dragged.
fn override_slider(node: &mut Node, slider: &str, value: f32) {
    match node {
        Node::Slider { id, value: v, .. } if id == slider => *v = Num::from(value),
        Node::Column { children, .. } | Node::Row { children, .. } | Node::Grid { children, .. } | Node::Strip { children, .. } => {
            children.iter_mut().for_each(|c| override_slider(c, slider, value));
        }
        Node::Card { child, .. } | Node::Scroll { child, .. } => override_slider(child, slider, value),
        Node::List { items, .. } => {
            for item in items {
                if let Some(expanded) = &mut item.expanded {
                    override_slider(expanded, slider, value);
                }
            }
        }
        _ => {}
    }
}

fn slider_value(track: &Bounds, x: f64) -> f32 {
    // The knob travels 8 px inside the track ends (see the drawing).
    (((x - track.x - 8.0) / (track.w - 16.0).max(1.0)).clamp(0.0, 1.0)) as f32
}

macro_rules! cx {
    ($lb:expr, $output:expr) => {
        Cx {
            now: chrono::Local::now(),
            config: &$lb.config,
            sysinfo: &$lb.sysinfo,
            procs: &$lb.procs,
            levels: &$lb.irinmenu.levels,
            services: &$lb.services_state,
            keep_awake: $lb.keep_awake,
            awake_hold: $lb.awake.hold.clone(),
            output: $output,
            widgets: &$lb.irinmenu.widgets,
            tools: &$lb.irinmenu.tools,
            notification_images: &$lb.notify_popups.images,
            clipboard: &$lb.clipboard,
            monitors: &$lb.monitors_cx,
            night: &$lb.night,
            plugins: &$lb.irinmenu.plugin_entries,
            kb_layout: &$lb.kb_layout,
            input_devices: &$lb.input_devices,
        }
    };
}
pub(super) use cx;

impl Irinmenu {
    /// Tabs: plugins with a page, in registry order.
    fn page_ids(&self) -> Vec<(String, String)> {
        self.plugins
            .iter()
            .filter(|slot| slot.crashed.is_none() && slot.plugin.info().page)
            .map(|slot| (slot.plugin.info().id.clone(), slot.plugin.info().glyph.clone()))
            .collect()
    }

    fn index_of(&self, plugin: &str) -> Option<usize> {
        self.plugins.iter().position(|slot| slot.plugin.info().id == plugin)
    }
}

impl Irin {
    /// Where the panel goes on `output`: under the menubar card, as tall as fits.
    pub fn panel_rect(&self, output: &Output) -> Rectangle<f64, Logical> {
        let geo = output_geometry(output).to_f64();
        let margin = self.config.layout.stage.strip_margin;
        // The window settings view takes the canvas: all of the screen beside the island's
        // column.
        let right_side = self.rail_side(output) == crate::config::RailSide::Right;
        if self.irinmenu.panel.inspect.is_some() {
            let (left, right) = match self.menu_rect_full(output) {
                Some(menu) if !right_side => (menu.loc.x + menu.size.w + margin, geo.loc.x + geo.size.w - margin),
                Some(menu) => (geo.loc.x + margin, menu.loc.x - margin),
                None => (geo.loc.x + margin, geo.loc.x + geo.size.w - margin),
            };
            let (top, bottom) = (geo.loc.y + margin, geo.loc.y + geo.size.h - margin);
            return Rectangle::new((left, top).into(), ((right - left).max(400.0), (bottom - top).max(300.0)).into());
        }
        let panel = &self.config.panel;
        let menu = self.menu_rect_full(output);
        let menu_w = menu.map_or(0.0, |m| m.size.w);
        let w = panel.width.max(menu_w).min(geo.size.w - 2.0 * margin).max(200.0);
        // Under the island, lined up with its outer edge (growing toward the canvas).
        let (x, top) = match menu {
            Some(menu) if right_side => (menu.loc.x + menu.size.w - w, menu.loc.y + menu.size.h + 8.0),
            Some(menu) => (menu.loc.x, menu.loc.y + menu.size.h + 8.0),
            None if right_side => (geo.loc.x + geo.size.w - margin - w, geo.loc.y + margin),
            None => (geo.loc.x + margin, geo.loc.y + margin),
        };
        let h = (geo.loc.y + geo.size.h - margin - top).min(panel.max_height).max(160.0);
        Rectangle::new((x, top).into(), (w, h).into())
    }

    /// Opens the panel on `output` (or the focused one) at `page` (or the last one).
    pub fn open_panel(&mut self, output: Option<Output>, page: Option<String>) {
        if self.is_locked() {
            return;
        }
        // Plugin folders added or taken away since: Settings lists them as they are.
        self.rescan_plugins();
        let Some(output) = output.or_else(|| self.focused_output.clone()).or_else(|| self.outputs.first().map(|o| o.output.clone()))
        else {
            return;
        };
        self.launcher.output = None;
        self.close_pickers();
        self.fold_menus();
        let pages = self.irinmenu.page_ids();
        // Any other page leaves the window settings view.
        if page.as_deref() != Some(super::inspect::PAGE) {
            self.irinmenu.panel.inspect = None;
        }
        let inspecting = self.irinmenu.panel.inspect.is_some();
        let page = page.filter(|p| pages.iter().any(|(id, _)| id == p) || (inspecting && p == super::inspect::PAGE)).unwrap_or_else(|| {
            if self.irinmenu.panel.is_open() { self.irinmenu.panel.page.clone() } else { "home".into() }
        });
        let was_open = self.irinmenu.panel.is_open();
        let old_page = self.irinmenu.panel.page.clone();
        if let Some(old) = self.irinmenu.panel.output.replace(output.clone())
            && old != output
        {
            self.queue_redraw(&old);
        }
        if !was_open {
            self.irinmenu.panel.opened = Instant::now();
            self.irinmenu.panel.reset();
            // Fresh levels for the sliders.
            self.media_action(crate::config::action::MediaAction::Read);
        }
        if !was_open || old_page != page {
            if was_open {
                self.page_visible(&old_page, false);
            }
            self.irinmenu.panel.page = page.clone();
            self.irinmenu.panel.focus = None;
            self.irinmenu.panel.flyout_rect = None;
            self.irinmenu.panel.scroll.remove(PAGE_SCROLL);
            self.page_visible(&page, true);
        }
        self.queue_redraw(&output);
    }

    pub fn close_panel(&mut self) {
        self.irinmenu.panel.inspect = None;
        let Some(output) = self.irinmenu.panel.output.take() else { return };
        let page = self.irinmenu.panel.page.clone();
        self.irinmenu.panel.reset();
        self.page_visible(&page, false);
        // Nothing shows the processes now (whatever the page's plugin does with its effects).
        self.watch_procs(None);
        self.queue_redraw(&output);
    }

    /// Closes the page's flyout (Escape); false when there is none.
    fn close_flyout(&mut self) -> bool {
        if !self.irinmenu.panel.flyout_open() {
            return false;
        }
        let page = self.irinmenu.panel.page.clone();
        let Some(index) = self.irinmenu.index_of(&page) else { return false };
        let mut effects = Vec::new();
        let cx = cx!(self, None);
        guarded(&mut self.irinmenu.plugins[index], |p| p.close_flyout(&cx, &mut effects));
        self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
        self.irinmenu.panel.flyout_rect = None;
        self.refresh_panel();
        true
    }

    pub fn toggle_panel(&mut self, page: Option<String>) {
        let same_page = page.as_ref().is_none_or(|p| *p == self.irinmenu.panel.page);
        if self.irinmenu.panel.is_open() && same_page {
            self.close_panel();
        } else {
            self.open_panel(None, page);
        }
    }

    /// Redraws the panel (its content may have changed).
    pub fn refresh_panel(&mut self) {
        if let Some(output) = self.irinmenu.panel.output.clone() {
            self.queue_redraw(&output);
        }
    }

    pub fn panel_error(&mut self, message: String) {
        tracing::warn!("irinmenu: {message}");
        self.irinmenu.panel.error = Some((message, Instant::now() + Duration::from_secs(5)));
        self.refresh_panel();
    }

    fn page_visible(&mut self, page: &str, visible: bool) {
        // Home shows parts of every plugin.
        let plugins: Vec<usize> = if page == "home" {
            (0..self.irinmenu.plugins.len()).collect()
        } else {
            self.irinmenu.index_of(page).into_iter().collect()
        };
        for index in plugins {
            let mut effects = Vec::new();
            let cx = cx!(self, None);
            guarded(&mut self.irinmenu.plugins[index], |p| p.page_visible(visible, &cx, &mut effects));
            self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
        }
    }

    /// Hands an event to the plugin owning the (namespaced) node id.
    fn panel_event(&mut self, plugin: &str, event: UiEvent) {
        if plugin == super::inspect::PAGE && self.irinmenu.panel.inspect.is_some() {
            self.inspect_event(event);
            self.refresh_panel();
            return;
        }
        let Some(index) = self.irinmenu.index_of(plugin) else { return };
        let mut effects = Vec::new();
        let cx = cx!(self, None);
        guarded(&mut self.irinmenu.plugins[index], |p| p.event(event, &cx, &mut effects));
        self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
        self.refresh_panel();
    }

    /// The page being shown, built from the plugins and namespaced.
    fn page_tree(&mut self) -> Node {
        let page = self.irinmenu.panel.page.clone();
        let cx = cx!(self, None);
        let part = |index: usize, which: fn(&dyn super::plugin::Plugin, &Cx<'_>) -> Option<Node>, slots: &mut Vec<super::Slot>| {
            let slot = &mut slots[index];
            let id = slot.plugin.info().id.clone();
            guarded(slot, |p| which(p, &cx)).flatten().map(|mut node| {
                namespace(&mut node, &id);
                node
            })
        };
        if page == super::inspect::PAGE && self.irinmenu.panel.inspect.is_some() {
            let mut tree = self.inspect_tree();
            namespace(&mut tree, super::inspect::PAGE);
            if let Some(drag) = &self.irinmenu.panel.drag {
                override_slider(&mut tree, &drag.id, drag.value);
            }
            return tree;
        }
        let plugins = &mut self.irinmenu.plugins;
        let mut tree = if page == "home" {
            let n = plugins.len();
            let mut children = Vec::new();
            if let Some(index) = plugins.iter().position(|s| s.plugin.info().id == "home") {
                children.extend(part(index, |p, cx| p.page(cx), plugins));
            }
            let tiles: Vec<Node> = (0..n)
                .filter_map(|i| part(i, |p, cx| Some(Node::column(p.tiles(cx))), plugins))
                .flat_map(|column| match column {
                    Node::Column { children, .. } => children,
                    other => vec![other],
                })
                .collect();
            if !tiles.is_empty() {
                children.push(Node::Grid { columns: 2, gap: None, children: tiles });
            }
            let controls: Vec<Node> = (0..n).filter_map(|i| part(i, |p, cx| p.control(cx), plugins)).collect();
            if !controls.is_empty() {
                children.push(Node::card(Node::Column { gap: Some(Num(4.0)), align: Default::default(), children: controls }));
            }
            children.extend((0..n).filter_map(|i| part(i, |p, cx| p.card(cx), plugins)));
            Node::Column { gap: Some(Num(12.0)), align: Default::default(), children }
        } else {
            match plugins.iter().position(|s| s.plugin.info().id == page) {
                Some(index) => part(index, |p, cx| p.page(cx), plugins).unwrap_or_else(|| Node::label("")),
                None => Node::label(""),
            }
        };
        if let Some(drag) = &self.irinmenu.panel.drag {
            override_slider(&mut tree, &drag.id, drag.value);
        }
        tree
    }

    /// The page's flyout, namespaced: none on home and in the window settings view.
    fn flyout_tree(&mut self) -> Option<Node> {
        let page = self.irinmenu.panel.page.clone();
        if page == "home" || self.irinmenu.panel.inspect.is_some() {
            return None;
        }
        let index = self.irinmenu.index_of(&page)?;
        let cx = cx!(self, None);
        let mut node = guarded(&mut self.irinmenu.plugins[index], |p| p.flyout(&cx)).flatten()?;
        namespace(&mut node, &page);
        Some(node)
    }

    /// Where the flyout may go beside the hub at `hub`: toward the canvas (right of it for a
    /// rail on the left), from the hub's top down to the screen's margin. None without room.
    fn flyout_area(&self, output: &Output, hub: Rectangle<f64, Logical>) -> Option<Rectangle<f64, Logical>> {
        let geo = output_geometry(output).to_f64();
        let margin = self.config.layout.stage.strip_margin;
        let (x, w) = if self.rail_side(output) == crate::config::RailSide::Right {
            let w = FLYOUT_W.min(hub.loc.x - FLYOUT_GAP - (geo.loc.x + margin));
            (hub.loc.x - FLYOUT_GAP - w, w)
        } else {
            let left = hub.loc.x + hub.size.w + FLYOUT_GAP;
            (left, FLYOUT_W.min(geo.loc.x + geo.size.w - margin - left))
        };
        if w < FLYOUT_MIN_W {
            return None;
        }
        let h = (geo.loc.y + geo.size.h - margin - hub.loc.y).max(160.0);
        Some(Rectangle::new((x, hub.loc.y).into(), (w, h).into()))
    }

    /// The flyout beside the hub drawn at `hub` (`hub_px`: its pixels, `hub_alpha`: its fade),
    /// if the page has one. It is laid out in the hub's coordinates, so its regions join the
    /// page's and every click, hover, wheel and key works on it as on the page.
    fn flyout_element(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64, hub: Rectangle<f64, Logical>, hub_px: Rectangle<i32, Physical>, hub_alpha: f32) -> Option<UiElement> {
        let was_open = self.irinmenu.panel.flyout_rect.take().is_some();
        let tree = self.flyout_tree()?;
        let area = self.flyout_area(output, hub)?;
        if !was_open {
            self.irinmenu.panel.flyout_opened = Instant::now();
            self.irinmenu.panel.scroll.remove(FLYOUT_SCROLL);
        }
        let fonts = Fonts::new(&self.config.ui);
        let panel = &mut self.irinmenu.panel;
        let view = Node::Scroll { id: FLYOUT_SCROLL.into(), max_height: Num((area.size.h - 2.0 * PAD).max(40.0) as f32), child: Box::new(tree) };
        let (fx, fy) = (area.loc.x - hub.loc.x, area.loc.y - hub.loc.y);
        let measure = panel.measure.get_or_insert_with(PangoMeasure::new);
        let laid = layout(&view, fx + PAD, fy + PAD, (area.size.w - 2.0 * PAD).max(40.0), &mut LayoutCx { measure, fonts: &fonts, scroll: &panel.scroll });
        let rect = Rectangle::new(area.loc, (area.size.w, (laid.bounds.h + 2.0 * PAD).min(area.size.h)).into());
        let found = crate::ui::node::hit::regions(&laid);
        panel.regions.regions.extend(found.regions);
        panel.regions.all.extend(found.all);
        panel.regions.scrollables.extend(found.scrollables);
        panel.flyout_rect = Some(rect);

        let output_loc = output_geometry(output).loc.to_f64();
        let geometry: Rectangle<i32, Physical> = Rectangle::new(rect.loc - output_loc, rect.size).to_physical_precise_round(scale);
        // Drawn on the hub's pixel grid: hub coordinates shifted by the two buffers' offset.
        let (dx, dy) = (f64::from(hub_px.loc.x - geometry.loc.x) / scale, f64::from(hub_px.loc.y - geometry.loc.y) / scale);
        let offset = panel.scroll.get(FLYOUT_SCROLL).copied().unwrap_or(0.0).to_bits();
        let key = crate::ui::key_of((
            (&view, &panel.hover, &panel.pressed, offset),
            (geometry.size.w, geometry.size.h, dx.to_bits(), dy.to_bits(), scale.to_bits(), self.theme.generation, crate::ui::style_key(&self.config.ui)),
        ));
        let look = Look { palette: &self.theme.palette, colors: &self.theme.colors, fonts: &fonts, radius: self.config.ui.radius };
        let ia = Interaction { hover: panel.hover.as_deref(), pressed: panel.pressed.as_deref(), ..Interaction::default() };
        let (w, h) = (rect.size.w, rect.size.h);
        panel.flyout_buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            let mut bg = look.colors.bg;
            bg.0[3] = bg.0[3].max(0.97);
            rounded_rect(cr, 0.0, 0.0, w, h, [look.radius; 4]);
            set_color(cr, bg);
            let _ = cr.fill_preserve();
            set_color(cr, look.colors.highlight);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            cr.translate(dx, dy);
            crate::ui::node::draw::draw(cr, &laid, &look, &ia);
        });
        // Fades in sliding out from under the hub's side.
        let t = (panel.flyout_opened.elapsed().as_secs_f64() / FADE.as_secs_f64()).min(1.0);
        let toward = if fx < 0.0 { 1.0 } else { -1.0 };
        let slide = ((1.0 - t) * 8.0 * scale * toward).round() as i32;
        if t < 1.0 {
            self.queue_redraw(output);
        }
        let panel = &mut self.irinmenu.panel;
        panel.flyout_buffer.element(Point::from((geometry.loc.x + slide, geometry.loc.y)), (t as f32).min(hub_alpha))
    }

    /// The panel and its page's flyout, drawn for `output` if it's open there.
    pub fn panel_element(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64) -> Option<(UiElement, Option<UiElement>)> {
        if self.irinmenu.panel.output.as_ref() != Some(output) {
            return None;
        }
        let rect = self.panel_rect(output);
        let (w, h) = (rect.size.w, rect.size.h);
        let tree = self.page_tree();
        let inspecting = self.irinmenu.panel.inspect.is_some();
        let pages = if inspecting { Vec::new() } else { self.irinmenu.page_ids() };
        let title = if inspecting {
            "Window settings".to_string()
        } else {
            self.irinmenu
                .index_of(&self.irinmenu.panel.page)
                .map(|i| self.irinmenu.plugins[i].plugin.info().title.clone())
                .unwrap_or_default()
        };
        // The window settings view: its rule on the left, the windows it picks on the right.
        let (content_x, content_w) = if inspecting { (PAD, (w * 0.4).clamp(320.0, 480.0)) } else { (SIDEBAR + PAD, (w - SIDEBAR - 2.0 * PAD).max(40.0)) };
        let preview_area = Rectangle::new((content_x + content_w + 2.0 * PAD, HEADER).into(), ((w - content_x - content_w - 3.0 * PAD).max(0.0), (h - HEADER - PAD).max(0.0)).into());
        let previews = if inspecting { self.inspect_layout(preview_area) } else { Vec::new() };
        let target = self.irinmenu.panel.inspect.as_ref().map(|i| i.window);
        // Each picture's title and caption, drawn under it.
        let labels: Vec<(Rectangle<f64, Logical>, String, String, bool)> = previews
            .iter()
            .filter_map(|(id, r)| {
                let w = self.window(*id)?;
                let size = w.window.geometry().size;
                let title = if w.title.is_empty() { w.app_id.clone() } else { w.title.clone() };
                Some((*r, title, format!("{} · {}×{}", w.app_id, size.w, size.h), Some(*id) == target))
            })
            .collect();
        if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
            inspect.previews = previews;
        }
        let labels_key: Vec<(u64, u64, u64, u64, &String, &String, bool)> =
            labels.iter().map(|(r, t, c, sel)| (r.loc.x.to_bits(), r.loc.y.to_bits(), r.size.w.to_bits(), r.size.h.to_bits(), t, c, *sel)).collect();
        let labels_key = crate::ui::key_of(&labels_key);
        let output_loc = output_geometry(output).loc.to_f64();
        let geometry: Rectangle<i32, Physical> = Rectangle::new(rect.loc - output_loc, rect.size).to_physical_precise_round(scale);

        let error = self.irinmenu.panel.error.as_ref().filter(|(_, until)| *until > Instant::now()).map(|(m, _)| m.clone());
        let fonts = Fonts::new(&self.config.ui);
        let panel = &mut self.irinmenu.panel;
        let viewport_h = (h - HEADER - PAD).max(40.0);
        let page = Node::Scroll { id: PAGE_SCROLL.into(), max_height: Num(viewport_h as f32), child: Box::new(tree) };
        let measure = panel.measure.get_or_insert_with(PangoMeasure::new);
        let laid = layout(&page, content_x, HEADER, content_w, &mut LayoutCx { measure, fonts: &fonts, scroll: &panel.scroll });
        panel.regions = crate::ui::node::hit::regions(&laid);
        // The tabs stack from the top, closer together where they'd reach settings at the bottom.
        let stacked = pages.iter().filter(|(id, _)| id != "settings").count();
        let room = h - 2.0 * PAD - 2.0 * TAB - 8.0;
        let step = if stacked > 1 { (room / (stacked - 1) as f64).clamp(TAB + 2.0, TAB + 8.0) } else { TAB + 8.0 };
        panel.tabs = pages
            .iter()
            .filter(|_| !inspecting)
            .enumerate()
            .map(|(i, (id, _))| {
                let y = if id == "settings" { h - PAD - TAB } else { PAD + i as f64 * step };
                (Bounds::new((SIDEBAR - TAB) / 2.0, y, TAB, TAB), id.clone())
            })
            .collect();
        panel.rect = Some(rect);

        // Secret inputs show (and key on) only their length.
        let secret: std::collections::HashSet<String> = panel
            .regions
            .regions
            .iter()
            .filter_map(|r| match &r.target {
                Target::Input { id, secret: true } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let mut drafts: Vec<(String, usize, String)> = panel
            .drafts
            .iter()
            .map(|(k, v)| {
                let plain = if secret.contains(k) { String::new() } else { v.expose().to_string() };
                (k.clone(), v.expose().chars().count(), plain)
            })
            .collect();
        drafts.sort();
        let mut scroll: Vec<(String, u64)> = panel.scroll.iter().map(|(k, v)| (k.clone(), v.to_bits())).collect();
        scroll.sort();
        let key = crate::ui::key_of((
            (&page, &panel.page, &pages, &error, labels_key),
            (&panel.hover, &panel.pressed, &panel.focus, &drafts, &scroll),
            (geometry.size.w, geometry.size.h, scale.to_bits(), self.theme.generation, crate::ui::style_key(&self.config.ui)),
        ));
        let look = Look {
            palette: &self.theme.palette,
            colors: &self.theme.colors,
            fonts: &fonts,
            radius: self.config.ui.radius,
        };
        let icons = &mut self.icons;
        let art = &mut self.art;
        let icon_theme = self.config.ui.icon_theme.clone();
        // Images are loaded asynchronously: ask for them now, draw what's ready.
        let mut ready: HashMap<String, cairo::ImageSurface> = HashMap::new();
        let sent = &self.notify_popups.images;
        let clips = &self.clipboard.thumbs;
        let accent = self.theme.colors.accent;
        collect_images(&page, &mut |src, size| {
            // The irin logo, in the theme's accent.
            if src == crate::ui::node::LOGO_IMAGE {
                if let Some(image) = crate::ui::logo::square((size * scale).round() as u32, accent) {
                    ready.insert(src.to_string(), image);
                }
                return;
            }
            if let Some(image) = src.strip_prefix("notif:").and_then(|id| id.parse::<u32>().ok()).and_then(|id| sent.get(&id)) {
                ready.insert(src.to_string(), image.clone());
                return;
            }
            if let Some(image) = src.strip_prefix("clip:").and_then(|id| id.parse::<u64>().ok()).and_then(|id| clips.get(&id)) {
                ready.insert(src.to_string(), image.clone());
                return;
            }
            let px = (size * scale).round() as u32;
            let name = src
                .strip_prefix("file:")
                .map(|p| crate::paths::expand_home(p).display().to_string())
                .or_else(|| src.strip_prefix("icon:").map(str::to_string))
                .or_else(|| src.strip_prefix("url:").and_then(|url| art.get(url)).map(|p| p.display().to_string()));
            if let Some(name) = name
                && let Some(surface) = icons.get(&name, px.max(1), &icon_theme)
            {
                ready.insert(src.to_string(), surface.clone());
            }
        });
        let ready_key: Vec<&String> = { let mut k: Vec<_> = ready.keys().collect(); k.sort(); k };
        let key = crate::ui::key_of((key, ready_key));
        let panel = &mut self.irinmenu.panel;
        let input_view = |id: &str| -> Option<InputView<'_>> {
            let (_, len, plain) = drafts.iter().find(|(k, _, _)| k == id)?;
            Some(if secret.contains(id) { InputView::Hidden(*len) } else { InputView::Text(plain) })
        };
        let image = |src: &str, _size: f64| ready.get(src).cloned();
        let ia = Interaction {
            hover: panel.hover.as_deref(),
            pressed: panel.pressed.as_deref(),
            focus: panel.focus.as_deref().and_then(|f| f.strip_prefix("input:")),
            input: Some(&input_view),
            image: Some(&image),
        };
        let tabs = panel.tabs.clone();
        let current = panel.page.clone();
        let tab_hover = panel.hover.clone();
        panel.buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            let colors = look.colors;
            let mut bg = colors.bg;
            // Over the windows the view shows, nothing may show through.
            bg.0[3] = if inspecting { 1.0 } else { bg.0[3].max(0.97) };
            rounded_rect(cr, 0.0, 0.0, w, h, [look.radius; 4]);
            set_color(cr, bg);
            let _ = cr.fill_preserve();
            set_color(cr, colors.highlight);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            // Sidebar (none in the window settings view: a line before the windows instead).
            if inspecting {
                cr.rectangle(content_x + content_w + PAD - 0.5, PAD, 1.0, h - 2.0 * PAD);
            } else {
                cr.rectangle(SIDEBAR - 0.5, PAD, 1.0, h - 2.0 * PAD);
            }
            set_color(cr, colors.highlight);
            let _ = cr.fill();
            // The windows' cards (their live pictures are drawn over them), the one the view is
            // for ringed, and their titles under them.
            for (r, title, caption, selected) in &labels {
                rounded_rect(cr, r.loc.x, r.loc.y, r.size.w, r.size.h, [8.0; 4]);
                set_color(cr, colors.fg.with_alpha(0.06));
                let _ = cr.fill();
                if *selected {
                    rounded_rect(cr, r.loc.x - 4.0, r.loc.y - 4.0, r.size.w + 8.0, r.size.h + 8.0, [11.0; 4]);
                    set_color(cr, colors.accent);
                    cr.set_line_width(2.5);
                    let _ = cr.stroke();
                }
                let width = r.size.w.max(160.0);
                let x = r.loc.x + (r.size.w - width) / 2.0;
                let t = layout_on(cr, &look.fonts.scaled(0.95, true), title, Some(width), false);
                let (tw, th) = layout_size(&t);
                cr.move_to(x + (width - tw) / 2.0, r.loc.y + r.size.h + 8.0);
                set_color(cr, colors.fg);
                pangocairo::functions::show_layout(cr, &t);
                let c = layout_on(cr, &look.fonts.small, caption, Some(width), false);
                let (cw, _) = layout_size(&c);
                cr.move_to(x + (width - cw) / 2.0, r.loc.y + r.size.h + 10.0 + th);
                set_color(cr, colors.dim);
                pangocairo::functions::show_layout(cr, &c);
            }
            if inspecting && labels.is_empty() {
                let none = layout_on(cr, &look.fonts.small, "No open window matches this rule.", None, false);
                let (nw, nh) = layout_size(&none);
                cr.move_to(preview_area.loc.x + (preview_area.size.w - nw) / 2.0, preview_area.loc.y + (preview_area.size.h - nh) / 2.0);
                set_color(cr, colors.dim);
                pangocairo::functions::show_layout(cr, &none);
            }
            for (bounds, id) in &tabs {
                let glyph = pages.iter().find(|(p, _)| p == id).map(|(_, g)| g.as_str()).unwrap_or("?");
                let selected = *id == current;
                let hovered = tab_hover.as_deref() == Some(&format!("tab:{id}"));
                if selected || hovered {
                    rounded_rect(cr, bounds.x, bounds.y, bounds.w, bounds.h, [12.0; 4]);
                    let fill = if selected { look.palette.get(crate::theme::Role::SecondaryContainer) } else { colors.fg.with_alpha(0.08) };
                    set_color(cr, fill);
                    let _ = cr.fill();
                }
                let layout = layout_on(cr, &look.fonts.icon(Some(f64::from(look.fonts.icon_size()) * 1.25)), glyph, None, false);
                let (gw, gh) = layout_size(&layout);
                cr.move_to(bounds.x + (bounds.w - gw) / 2.0, bounds.y + (bounds.h - gh) / 2.0);
                let ink = if selected { look.palette.get(crate::theme::Role::OnSecondaryContainer) } else { colors.dim };
                set_color(cr, ink);
                pangocairo::functions::show_layout(cr, &layout);
            }
            // Header.
            let header = layout_on(cr, &look.fonts.scaled(1.35, true), &title, Some(content_w), false);
            let (_, th) = layout_size(&header);
            cr.move_to(content_x, (HEADER - th) / 2.0);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &header);
            crate::ui::node::draw::draw(cr, &laid, &look, &ia);
            if let Some(message) = &error {
                let layout = layout_on(cr, &look.fonts.small, message, Some(content_w - 24.0), true);
                let (_, mh) = layout_size(&layout);
                let box_h = mh + 16.0;
                let y = h - PAD - box_h;
                rounded_rect(cr, content_x, y, content_w, box_h, [10.0; 4]);
                set_color(cr, look.palette.get(crate::theme::Role::ErrorContainer));
                let _ = cr.fill();
                cr.move_to(content_x + 12.0, y + 8.0);
                set_color(cr, look.palette.get(crate::theme::Role::OnErrorContainer));
                pangocairo::functions::show_layout(cr, &layout);
            }
        });
        // Fade in after opening.
        // The window settings view shows at once, its pictures and its settings together.
        let t = if inspecting { 1.0 } else { (panel.opened.elapsed().as_secs_f64() / FADE.as_secs_f64()).min(1.0) };
        let slide = ((1.0 - t) * 8.0 * scale).round() as i32;
        if t < 1.0 {
            self.queue_redraw(output);
        }
        let panel = &mut self.irinmenu.panel;
        let loc = Point::<i32, Physical>::from((geometry.loc.x, geometry.loc.y - slide));
        let element = panel.buffer.element(loc, t as f32)?;
        let flyout = self.flyout_element(renderer, output, scale, rect, geometry, t as f32);
        Some((element, flyout))
    }

    /// Whether `pos` (global) is over the open panel or its flyout (or the gap between them).
    pub fn panel_hit(&self, pos: Point<f64, Logical>) -> bool {
        let panel = &self.irinmenu.panel;
        if !panel.is_open() {
            return false;
        }
        let flyout = panel.flyout_rect.map(|r| {
            let left_of_hub = panel.rect.is_some_and(|hub| r.loc.x < hub.loc.x);
            let x = if left_of_hub { r.loc.x } else { r.loc.x - FLYOUT_GAP };
            Rectangle::<f64, Logical>::new((x, r.loc.y).into(), (r.size.w + FLYOUT_GAP, r.size.h).into())
        });
        panel.rect.is_some_and(|r| r.contains(pos)) || flyout.is_some_and(|r| r.contains(pos))
    }

    fn panel_local(&self, pos: Point<f64, Logical>) -> Option<(f64, f64)> {
        let rect = self.irinmenu.panel.rect?;
        Some((pos.x - rect.loc.x, pos.y - rect.loc.y))
    }

    /// The tab or region key under `pos`.
    fn panel_key_at(&self, pos: Point<f64, Logical>) -> Option<String> {
        let (x, y) = self.panel_local(pos)?;
        let panel = &self.irinmenu.panel;
        if let Some((_, id)) = panel.tabs.iter().find(|(b, _)| b.contains(x, y)) {
            return Some(format!("tab:{id}"));
        }
        panel.regions.at(x, y).filter(|r| r.enabled).map(|r| r.target.key())
    }

    pub fn panel_motion(&mut self, pos: Point<f64, Logical>) {
        if let Some(drag) = &self.irinmenu.panel.drag {
            let Some((x, _)) = self.panel_local(pos) else { return };
            let value = slider_value(&drag.track, x);
            if (value - drag.value).abs() > f32::EPSILON {
                let id = drag.id.clone();
                self.irinmenu.panel.drag.as_mut().unwrap().value = value;
                if let Some((plugin, local)) = split_id(&id) {
                    let (plugin, local) = (plugin.to_string(), local.to_string());
                    self.panel_event(&plugin, UiEvent::Slide { id: local, value, done: false });
                }
            }
            return;
        }
        let hover = self.panel_key_at(pos);
        if hover != self.irinmenu.panel.hover {
            self.irinmenu.panel.hover = hover;
            self.refresh_panel();
        }
    }

    pub fn panel_press(&mut self, pos: Point<f64, Logical>) {
        if !self.panel_hit(pos) {
            self.close_panel();
            return;
        }
        let Some((x, y)) = self.panel_local(pos) else { return };
        if let Some((_, id)) = self.irinmenu.panel.tabs.iter().find(|(b, _)| b.contains(x, y)).cloned() {
            self.open_panel(None, Some(id));
            return;
        }
        // A window on the right of the window settings view: the view is for it now.
        let picked = self.irinmenu.panel.inspect.as_ref().and_then(|i| i.previews.iter().find(|(_, r)| r.contains((x, y))).map(|(id, _)| *id));
        if let Some(id) = picked {
            if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
                inspect.window = id;
            }
            self.refresh_panel();
            return;
        }
        let Some(region) = self.irinmenu.panel.regions.at(x, y).filter(|r| r.enabled).cloned() else {
            self.irinmenu.panel.focus = None;
            self.refresh_panel();
            return;
        };
        let key = region.target.key();
        match region.target {
            Target::Slider { id, track, .. } => {
                let value = slider_value(&track, x);
                self.irinmenu.panel.drag = Some(Drag { id: id.clone(), track, value });
                self.irinmenu.panel.pressed = Some(key);
                if let Some((plugin, local)) = split_id(&id) {
                    let (plugin, local) = (plugin.to_string(), local.to_string());
                    self.panel_event(&plugin, UiEvent::Slide { id: local, value, done: false });
                }
            }
            Target::Input { .. } => {
                self.irinmenu.panel.focus = Some(key);
                self.refresh_panel();
            }
            _ => {
                self.irinmenu.panel.pressed = Some(key);
                self.refresh_panel();
            }
        }
    }

    pub fn panel_release(&mut self, pos: Point<f64, Logical>) {
        if let Some(drag) = self.irinmenu.panel.drag.take() {
            self.irinmenu.panel.pressed = None;
            if let Some((plugin, local)) = split_id(&drag.id) {
                let (plugin, local) = (plugin.to_string(), local.to_string());
                self.panel_event(&plugin, UiEvent::Slide { id: local, value: drag.value, done: true });
            }
            return;
        }
        let Some(pressed) = self.irinmenu.panel.pressed.take() else { return };
        if self.panel_key_at(pos).as_ref() == Some(&pressed) {
            self.activate(&pressed);
        }
        self.refresh_panel();
    }

    /// Acts on the region with `key` as a click would.
    fn activate(&mut self, key: &str) {
        let Some(region) = self.irinmenu.panel.regions.by_key(key).filter(|r| r.enabled).cloned() else {
            return;
        };
        let (id, event) = match region.target {
            Target::Button { id } | Target::Tile { id } => (id.clone(), UiEvent::Click { id }),
            Target::Submit { input, .. } => {
                let text = self.irinmenu.panel.take_draft(&input);
                (input.clone(), UiEvent::Submit { id: input, text })
            }
            Target::Toggle { id, value } => (id.clone(), UiEvent::Toggle { id, value: !value }),
            Target::Segment { id, index } => (id.clone(), UiEvent::Select { id, index }),
            Target::Step { id, delta } => (id.clone(), UiEvent::Step { id, delta }),
            Target::Item { list, key } => (list.clone(), UiEvent::Item { list, key }),
            Target::Slider { id, value, .. } => (id.clone(), UiEvent::Slide { id, value, done: true }),
            Target::Input { .. } => {
                self.irinmenu.panel.focus = Some(key.to_string());
                return;
            }
        };
        let Some((plugin, _)) = split_id(&id) else { return };
        let plugin = plugin.to_string();
        self.panel_event(&plugin, strip_event(event, &plugin));
    }

    /// The wheel or a swipe over the hub (`wheel`: a mouse wheel's clicks, not a touchpad).
    pub fn panel_axis(&mut self, pos: Point<f64, Logical>, dx: f64, dy: f64, wheel: bool) {
        let Some((x, y)) = self.panel_local(pos) else { return };
        let panel = &self.irinmenu.panel;
        let sideways = dx.abs() > dy.abs();
        // The wheel scrolls the page, also over a slider: sliders change only when dragged or
        // clicked, never by a scroll passing over them.
        // A swipe sideways scrolls the strip under the pointer; so does a mouse wheel over it.
        let strip = panel.regions.scrollable_at(x, y, true).filter(|s| s.range() > 0.0).cloned();
        let (area, delta) = match strip {
            Some(strip) if sideways => (Some(strip), dx),
            Some(strip) if wheel => (Some(strip), dy),
            _ if sideways => (None, 0.0),
            _ => (panel.regions.scrollable_at(x, y, false).cloned(), dy),
        };
        if let Some(area) = area {
            let max = area.range();
            let offset = self.irinmenu.panel.scroll.entry(area.id).or_insert(0.0);
            *offset = (*offset + delta * 3.0).clamp(0.0, max);
            self.refresh_panel();
        }
    }

    /// Whether a finger dragged from `pos` scrolls something there (sideways: a strip).
    pub fn panel_can_drag_scroll(&self, pos: Point<f64, Logical>, sideways: bool) -> bool {
        let Some((x, y)) = self.panel_local(pos) else { return false };
        self.irinmenu.panel.regions.scrollable_at(x, y, sideways).is_some_and(|s| s.range() > 0.0)
    }

    /// A finger that started at `start` moved by `delta` over the hub: the area it started on
    /// goes along with it (a strip sideways, the rest up and down).
    pub fn panel_drag_scroll(&mut self, start: Point<f64, Logical>, delta: f64, sideways: bool) {
        let Some((x, y)) = self.panel_local(start) else { return };
        let Some(area) = self.irinmenu.panel.regions.scrollable_at(x, y, sideways).cloned() else { return };
        let max = area.range();
        let offset = self.irinmenu.panel.scroll.entry(area.id).or_insert(0.0);
        let moved = (*offset - delta).clamp(0.0, max);
        if moved != *offset {
            *offset = moved;
            self.refresh_panel();
        }
    }

    /// Lets go of a press without acting on it (a touch that turned into a scroll).
    pub fn panel_cancel_press(&mut self) {
        if self.irinmenu.panel.pressed.take().is_some() {
            self.refresh_panel();
        }
    }

    /// Text typed while an input has focus; never an action, so it stays out of the logs.
    pub fn panel_type(&mut self, text: &str) {
        let Some(focus) = self.irinmenu.panel.focus.clone() else { return };
        let id = focus.trim_start_matches("input:").to_string();
        let draft = self.irinmenu.panel.drafts.entry(id).or_default();
        let mut value = draft.expose().to_string();
        value.push_str(text);
        *draft = Secret::new(value);
        self.refresh_panel();
    }

    pub fn panel_key(&mut self, key: PanelKey) {
        let panel = &mut self.irinmenu.panel;
        if let Some(focus) = panel.focus.clone() {
            let id = focus.trim_start_matches("input:").to_string();
            let edit = |draft: &mut Secret, f: &dyn Fn(&mut String)| {
                let mut value = draft.expose().to_string();
                f(&mut value);
                *draft = Secret::new(value);
            };
            match key {
                PanelKey::Escape => panel.focus = None,
                PanelKey::Backspace => edit(panel.drafts.entry(id).or_default(), &|v| {
                    v.pop();
                }),
                PanelKey::DeleteWord => edit(panel.drafts.entry(id).or_default(), &|v| {
                    let trimmed = v.trim_end().len();
                    v.truncate(trimmed);
                    let cut = v.rfind(' ').map_or(0, |i| i + 1);
                    v.truncate(cut);
                }),
                PanelKey::Clear => edit(panel.drafts.entry(id).or_default(), &|v| v.clear()),
                PanelKey::Enter => {
                    let text = panel.drafts.remove(&id).unwrap_or_default();
                    panel.focus = None;
                    if let Some((plugin, local)) = split_id(&id) {
                        let (plugin, local) = (plugin.to_string(), local.to_string());
                        self.panel_event(&plugin, UiEvent::Submit { id: local, text });
                    }
                }
                PanelKey::Tab | PanelKey::BackTab => panel.focus = None,
                _ => {}
            }
            self.refresh_panel();
            return;
        }
        match key {
            // The flyout first, then the hub.
            PanelKey::Escape => {
                if !self.close_flyout() {
                    self.close_panel();
                }
            }
            PanelKey::Enter | PanelKey::Space => {
                if let Some(hover) = self.irinmenu.panel.hover.clone() {
                    match hover.strip_prefix("tab:") {
                        Some(tab) => self.open_panel(None, Some(tab.to_string())),
                        None => self.activate(&hover),
                    }
                }
            }
            PanelKey::BackTab => self.move_hover(-1),
            PanelKey::Tab => self.move_hover(1),
            PanelKey::Up => self.move_hover_toward(Toward::Up),
            PanelKey::Down => self.move_hover_toward(Toward::Down),
            PanelKey::Left | PanelKey::Right => {
                let step = if key == PanelKey::Left { -1.0 } else { 1.0 };
                let slider = self.irinmenu.panel.hover.as_ref().and_then(|h| self.irinmenu.panel.regions.by_key(h)).and_then(|r| match &r.target {
                    Target::Slider { id, value, .. } => Some((id.clone(), *value)),
                    _ => None,
                });
                match slider {
                    Some((id, value)) => {
                        if let Some((plugin, local)) = split_id(&id) {
                            let (plugin, local) = (plugin.to_string(), local.to_string());
                            let value = (value + SLIDER_STEP * step as f32).clamp(0.0, 1.0);
                            self.panel_event(&plugin, UiEvent::Slide { id: local, value, done: true });
                        }
                    }
                    None => self.move_hover_toward(if key == PanelKey::Left { Toward::Left } else { Toward::Right }),
                }
            }
            PanelKey::Digit(n) => {
                // The home page's session buttons, in order (as in noctalia).
                if self.irinmenu.panel.page == "home"
                    && let Some(region) = self
                        .irinmenu
                        .panel
                        .regions
                        .all
                        .iter()
                        .filter(|r| r.enabled && r.target.key().starts_with("button:home/session:"))
                        .nth(usize::from(n.saturating_sub(1)))
                {
                    let key = region.target.key();
                    self.activate(&key);
                }
            }
            PanelKey::Backspace | PanelKey::DeleteWord | PanelKey::Clear => {}
        }
    }

    /// Moves the keyboard highlight through the page's regions in order (Tab), scrolling it
    /// into sight.
    fn move_hover(&mut self, step: i32) {
        let panel = &self.irinmenu.panel;
        let enabled: Vec<&crate::ui::node::hit::Region> = panel.regions.all.iter().filter(|r| r.enabled).collect();
        if enabled.is_empty() {
            return;
        }
        let current = panel.hover.as_ref().and_then(|h| enabled.iter().position(|r| r.target.key() == *h));
        let next = match current {
            Some(i) => (i as i32 + step).rem_euclid(enabled.len() as i32) as usize,
            None if step > 0 => 0,
            None => enabled.len() - 1,
        };
        self.hover_region(next);
    }

    /// Moves the keyboard highlight to the nearest region that way (the arrows); at the edge
    /// it goes on in order, as Tab does.
    fn move_hover_toward(&mut self, toward: Toward) {
        let panel = &self.irinmenu.panel;
        let enabled: Vec<&crate::ui::node::hit::Region> = panel.regions.all.iter().filter(|r| r.enabled).collect();
        let current = panel.hover.as_ref().and_then(|h| enabled.iter().position(|r| r.target.key() == *h));
        let back = matches!(toward, Toward::Up | Toward::Left);
        let Some(current) = current else {
            // Nothing highlighted yet: the page's first button (its last going back), not the
            // sidebar's tabs.
            let on_page = |r: &&&crate::ui::node::hit::Region| !r.target.key().starts_with("tab:");
            let first = if back { enabled.iter().rposition(|r| on_page(&r)) } else { enabled.iter().position(|r| on_page(&r)) };
            return match first {
                Some(index) => self.hover_region(index),
                None => self.move_hover(if back { -1 } else { 1 }),
            };
        };
        let boxes: Vec<Bounds> = enabled.iter().map(|r| r.bounds).collect();
        match nearest_toward(&boxes, current, toward) {
            Some(next) => self.hover_region(next),
            None => self.move_hover(if back { -1 } else { 1 }),
        }
    }

    /// Highlights the `index`-th enabled region, scrolling it into sight.
    fn hover_region(&mut self, index: usize) {
        let panel = &mut self.irinmenu.panel;
        let Some(region) = panel.regions.all.iter().filter(|r| r.enabled).nth(index) else { return };
        let (key, bounds) = (region.target.key(), region.bounds);
        // The page's scroll, or the flyout's: the one the region is in.
        let centre = bounds.x + bounds.w / 2.0;
        let area = panel.regions.scrollables.iter().find(|s| (s.id == PAGE_SCROLL || s.id == FLYOUT_SCROLL) && centre >= s.viewport.x && centre < s.viewport.x + s.viewport.w);
        if let Some(page) = area {
            let (top, bottom) = (page.viewport.y, page.viewport.y + page.viewport.h);
            let offset = panel.scroll.entry(page.id.clone()).or_insert(0.0);
            if bounds.y < top {
                *offset -= top - bounds.y + 8.0;
            } else if bounds.y + bounds.h > bottom {
                *offset += bounds.y + bounds.h - bottom + 8.0;
            }
            *offset = offset.clamp(0.0, page.range());
        }
        panel.hover = Some(key);
        self.refresh_panel();
    }

    /// `menu …` commands.
    pub fn menu_cmd(&mut self, cmd: MenuCmd) {
        match cmd {
            MenuCmd::Toggle(page) => self.toggle_panel(page),
            MenuCmd::Open(page) => self.open_panel(None, page),
            MenuCmd::Close => self.close_panel(),
            MenuCmd::Key(key) => self.panel_key(key),
            MenuCmd::Press(key) => {
                match key.strip_prefix("tab:") {
                    Some(tab) => self.open_panel(None, Some(tab.to_string())),
                    None => self.activate(&key),
                }
            }
            MenuCmd::Type(text) => self.panel_type(&text),
            MenuCmd::OpenAt(page, arg) => self.open_page_at(&page, &arg),
        }
    }

    /// Opens `page` and hands its plugin `arg` (what to show on it).
    pub fn open_page_at(&mut self, page: &str, arg: &str) {
        self.open_panel(None, Some(page.to_string()));
        if self.irinmenu.panel.page != page {
            return;
        }
        let Some(index) = self.irinmenu.index_of(page) else { return };
        let mut effects = Vec::new();
        let cx = cx!(self, None);
        guarded(&mut self.irinmenu.plugins[index], |p| p.open_at(arg, &cx, &mut effects));
        self.pending_effects.extend(effects.into_iter().map(|e| (Some(index), e)));
        self.refresh_panel();
    }

    /// What the panel shows, for `irin msg panel`.
    pub fn panel_snapshot(&self) -> serde_json::Value {
        let panel = &self.irinmenu.panel;
        serde_json::json!({
            "open": panel.is_open(),
            "page": panel.page,
            "focus": panel.focus,
            "hover": panel.hover,
            "tabs": panel.tabs.iter().map(|(_, id)| id).collect::<Vec<_>>(),
            "regions": panel.regions.all.iter().filter(|r| r.enabled).map(|r| r.target.key()).collect::<Vec<_>>(),
            "flyout": panel.flyout_rect.map(|r| serde_json::json!({ "x": r.loc.x, "y": r.loc.y, "w": r.size.w, "h": r.size.h })),
        })
    }
}

/// The event with the plugin's own ids.
fn strip_event(event: UiEvent, plugin: &str) -> UiEvent {
    let strip = |id: String| id.strip_prefix(&format!("{plugin}/")).map(str::to_string).unwrap_or(id);
    match event {
        UiEvent::Click { id } => UiEvent::Click { id: strip(id) },
        UiEvent::Toggle { id, value } => UiEvent::Toggle { id: strip(id), value },
        UiEvent::Select { id, index } => UiEvent::Select { id: strip(id), index },
        UiEvent::Slide { id, value, done } => UiEvent::Slide { id: strip(id), value, done },
        UiEvent::Step { id, delta } => UiEvent::Step { id: strip(id), delta },
        UiEvent::Item { list, key } => UiEvent::Item { list: strip(list), key },
        UiEvent::Submit { id, text } => UiEvent::Submit { id: strip(id), text },
    }
}

fn collect_images(node: &Node, f: &mut impl FnMut(&str, f64)) {
    match node {
        Node::Image { src, size, .. } => f(src, size.get()),
        Node::Column { children, .. } | Node::Row { children, .. } | Node::Grid { children, .. } | Node::Strip { children, .. } => {
            children.iter().for_each(|c| collect_images(c, f));
        }
        Node::Card { child, .. } | Node::Scroll { child, .. } => collect_images(child, f),
        Node::List { items, .. } => items.iter().filter_map(|i| i.expanded.as_deref()).for_each(|c| collect_images(c, f)),
        _ => {}
    }
}

/// An arrow key's direction among the hub's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

/// Where an arrow goes from `boxes[from]`: the nearest box that way, the ones in line with it
/// (the same row for Left and Right, the same column for Up and Down) first. None at the edge.
pub fn nearest_toward(boxes: &[Bounds], from: usize, toward: Toward) -> Option<usize> {
    let a = *boxes.get(from)?;
    let centre = |b: &Bounds| (b.x + b.w / 2.0, b.y + b.h / 2.0);
    let overlap = |a0: f64, a1: f64, b0: f64, b1: f64| a0.max(b0) < a1.min(b1);
    let (ax, ay) = centre(&a);
    boxes
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != from)
        .filter_map(|(i, b)| {
            let (bx, by) = centre(b);
            // How far it lies that way (edge to edge), how far off to the side (centre to
            // centre), and whether the two share a row or column.
            let (moves, along, across, in_line) = match toward {
                Toward::Down => (by > ay + 1.0, b.y - (a.y + a.h), (bx - ax).abs(), overlap(a.x, a.x + a.w, b.x, b.x + b.w)),
                Toward::Up => (by < ay - 1.0, a.y - (b.y + b.h), (bx - ax).abs(), overlap(a.x, a.x + a.w, b.x, b.x + b.w)),
                Toward::Right => (bx > ax + 1.0, b.x - (a.x + a.w), (by - ay).abs(), overlap(a.y, a.y + a.h, b.y, b.y + b.h)),
                Toward::Left => (bx < ax - 1.0, a.x - (b.x + b.w), (by - ay).abs(), overlap(a.y, a.y + a.h, b.y, b.y + b.h)),
            };
            // Its centre must be that way, and it mustn't lie mostly behind this one's edge.
            let (size_along, size_b) = match toward {
                Toward::Up | Toward::Down => (a.h, b.h),
                Toward::Left | Toward::Right => (a.w, b.w),
            };
            if !moves || along < -(size_along.min(size_b) / 2.0) {
                return None;
            }
            let score = along.max(0.0) + if in_line { across * 0.3 } else { 30.0 + across * 2.0 };
            Some((score, i))
        })
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(_, i)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_go_to_the_nearest_button_that_way() {
        // A sidebar tab on the left; a row of three buttons; a wide row under them; a button
        // under the wide row's right end.
        let boxes = [
            Bounds::new(0.0, 0.0, 40.0, 30.0),     // 0: tab
            Bounds::new(60.0, 0.0, 60.0, 30.0),    // 1
            Bounds::new(130.0, 0.0, 60.0, 30.0),   // 2
            Bounds::new(200.0, 0.0, 60.0, 30.0),   // 3
            Bounds::new(60.0, 40.0, 200.0, 40.0),  // 4: wide
            Bounds::new(200.0, 90.0, 60.0, 30.0),  // 5
        ];
        assert_eq!(nearest_toward(&boxes, 1, Toward::Right), Some(2), "along the row");
        assert_eq!(nearest_toward(&boxes, 3, Toward::Right), None, "the row's end");
        assert_eq!(nearest_toward(&boxes, 1, Toward::Left), Some(0), "on to the tabs");
        assert_eq!(nearest_toward(&boxes, 2, Toward::Down), Some(4), "the row below, not the next button");
        assert_eq!(nearest_toward(&boxes, 4, Toward::Down), Some(5));
        assert_eq!(nearest_toward(&boxes, 5, Toward::Up), Some(4));
        assert_eq!(nearest_toward(&boxes, 4, Toward::Up), Some(2), "the button above its middle");
        assert_eq!(nearest_toward(&boxes, 5, Toward::Down), None);
    }

    #[test]
    fn ids_get_namespaced_and_stripped() {
        let mut node = Node::column(vec![
            Node::button("connect", "Connect"),
            Node::List { id: "nets".into(), items: vec![crate::ui::node::Item { key: "a".into(), expanded: Some(Box::new(Node::Input { id: "pw".into(), placeholder: String::new(), secret: true })), ..Default::default() }] },
        ]);
        namespace(&mut node, "wifi");
        let Node::Column { children, .. } = &node else { panic!() };
        assert!(matches!(&children[0], Node::Button { id, .. } if id == "wifi/connect"));
        let Node::List { id, items } = &children[1] else { panic!() };
        assert_eq!(id, "wifi/nets");
        assert!(matches!(items[0].expanded.as_deref(), Some(Node::Input { id, .. }) if id == "wifi/pw"));
        // A clickable graph's id too (the System page's).
        let mut graph = Node::Graph { values: vec![], color: None, height: None, span: None, id: Some("graph-cpu".into()), active: false };
        namespace(&mut graph, "system");
        assert!(matches!(&graph, Node::Graph { id: Some(id), .. } if id == "system/graph-cpu"));
        assert_eq!(strip_event(UiEvent::Click { id: "wifi/connect".into() }, "wifi"), UiEvent::Click { id: "connect".into() });
        assert_eq!(split_id("wifi/connect"), Some(("wifi", "connect")));
    }

    #[test]
    fn slider_values_follow_the_track() {
        let track = Bounds::new(100.0, 0.0, 216.0, 28.0);
        assert_eq!(slider_value(&track, 108.0), 0.0);
        assert_eq!(slider_value(&track, 208.0), 0.5);
        assert_eq!(slider_value(&track, 400.0), 1.0);
    }

    #[test]
    fn typed_text_is_not_debug_printed() {
        assert_eq!(format!("{:?}", MenuCmd::Type("hunter2".into())), "Type(<redacted>)");
    }
}
