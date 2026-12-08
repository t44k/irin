//! Settings: where each menubar widget shows, and where the colors come from. Changes are
//! written into config.toml, comments and all, and apply at once.

use crate::config::Config;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::irinmenu::plugin::{Cx, Effect, Plugin, PluginEntry, PluginInfo, PluginState, ToolEntry, ToolSpec, ToolView, WidgetEntry};
use crate::theme::{SchemeKind, ThemeMode, ThemeSource};
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};

const MODES: [&str; 4] = ["Top", "Bottom", "Flash", "Off"];
/// Widgets that aren't placed in lanes (the clock block has its own switch).
const FIXED: [&str; 2] = ["clock", "date"];

const SOURCES: [(ThemeSource, &str, &str); 3] = [
    (ThemeSource::Wallpaper, "wallpaper", "Wallpaper"),
    (ThemeSource::System, "system", "System"),
    (ThemeSource::Config, "config", "Built-in"),
];
const THEME_MODES: [(ThemeMode, &str, &str); 3] =
    [(ThemeMode::Dark, "dark", "Dark"), (ThemeMode::Light, "light", "Light"), (ThemeMode::Auto, "auto", "Auto")];
const SCHEMES: [(SchemeKind, &str, &str); 9] = [
    (SchemeKind::TonalSpot, "tonal-spot", "Tonal spot"),
    (SchemeKind::Vibrant, "vibrant", "Vibrant"),
    (SchemeKind::Expressive, "expressive", "Expressive"),
    (SchemeKind::Content, "content", "Content"),
    (SchemeKind::Fidelity, "fidelity", "Fidelity"),
    (SchemeKind::Neutral, "neutral", "Neutral"),
    (SchemeKind::Monochrome, "monochrome", "Monochrome"),
    (SchemeKind::Rainbow, "rainbow", "Rainbow"),
    (SchemeKind::FruitSalad, "fruit-salad", "Fruit salad"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Placement {
    Top(usize),
    Bottom(usize),
    Flash,
    Off,
}

impl Placement {
    fn of(config: &Config, id: &str) -> Placement {
        let menu = &config.menu;
        let find = |lane: &[String]| lane.iter().position(|w| w == id);
        match (find(&menu.top), find(&menu.bottom)) {
            (Some(i), _) => Placement::Top(i),
            (None, Some(i)) => Placement::Bottom(i),
            _ if menu.temporary.iter().any(|w| w == id) => Placement::Flash,
            _ => Placement::Off,
        }
    }

    fn index(self) -> usize {
        match self {
            Placement::Top(_) => 0,
            Placement::Bottom(_) => 1,
            Placement::Flash => 2,
            Placement::Off => 3,
        }
    }
}

/// The lanes after moving `id` to mode `index` (0 top, 1 bottom, 2 flash, 3 off).
fn moved(config: &Config, id: &str, index: usize) -> [Vec<String>; 3] {
    let menu = &config.menu;
    let without = |lane: &[String]| lane.iter().filter(|w| *w != id).cloned().collect::<Vec<_>>();
    let mut lanes = [without(&menu.top), without(&menu.bottom), without(&menu.temporary)];
    if let Some(lane) = lanes.get_mut(index) {
        lane.push(id.to_string());
    }
    lanes
}

/// The lanes after moving `id` one place earlier (`-1`) or later (`1`) in its lane.
fn reordered(config: &Config, id: &str, step: isize) -> Option<[Vec<String>; 3]> {
    let menu = &config.menu;
    let mut lanes = [menu.top.clone(), menu.bottom.clone(), menu.temporary.clone()];
    for lane in lanes.iter_mut().take(2) {
        if let Some(i) = lane.iter().position(|w| w == id) {
            let j = i.checked_add_signed(step).filter(|j| *j < lane.len())?;
            lane.swap(i, j);
            return Some(lanes);
        }
    }
    None
}

/// The toolbar with `id` shown (at the end) or not.
fn toolbar_toggled(config: &Config, id: &str, on: bool) -> Vec<String> {
    let mut tools: Vec<String> = config.menu.toolbar.iter().filter(|t| *t != id).cloned().collect();
    if on {
        tools.push(id.to_string());
    }
    tools
}

/// The toolbar with `id` one place earlier (`-1`) or later (`1`).
fn toolbar_moved(config: &Config, id: &str, step: isize) -> Option<Vec<String>> {
    let mut tools = config.menu.toolbar.clone();
    let i = tools.iter().position(|t| t == id)?;
    let j = i.checked_add_signed(step).filter(|j| *j < tools.len())?;
    tools.swap(i, j);
    Some(tools)
}

fn toolbar_edit(tools: Vec<String>) -> Effect {
    Effect::EditConfig(vec![ConfigEdit::set(&["menu", "toolbar"], EditValue::List(tools))])
}

/// The toolbar's buttons, shown ones first in their order.
fn tool_rows(config: &Config, tools: &[ToolEntry]) -> Vec<Node> {
    let shown = &config.menu.toolbar;
    let mut entries: Vec<&ToolEntry> = tools.iter().collect();
    entries.sort_by_key(|t| shown.iter().position(|s| *s == t.id).unwrap_or(usize::MAX));
    entries
        .into_iter()
        .map(|tool| {
            let at = shown.iter().position(|s| *s == tool.id);
            Node::row(vec![
                Node::label(&tool.title),
                Node::styled(&tool.plugin, TextStyle::Small),
                Node::spacer(),
                icon_button(format!("tool-up:{}", tool.id), "\u{f0143}", at.is_some_and(|i| i > 0)),
                icon_button(format!("tool-down:{}", tool.id), "\u{f0140}", at.is_some_and(|i| i + 1 < shown.len())),
                Node::Toggle { id: format!("tool:{}", tool.id), label: None, value: at.is_some(), enabled: true },
            ])
        })
        .collect()
}

/// Switching external plugin `id` on or off: its `[plugins.<id>]` table says so (made when
/// it isn't there yet).
fn plugin_toggle(id: &str, on: bool) -> Effect {
    Effect::EditConfig(vec![ConfigEdit::set(&["plugins", id, "enabled"], EditValue::Bool(on))])
}

/// An external plugin: its name, a switch, and what it's doing (or why it isn't).
fn plugin_row(entry: &PluginEntry) -> Node {
    let (detail, trouble) = match &entry.state {
        PluginState::Off => (entry.description.clone().unwrap_or_else(|| "Off".into()), false),
        PluginState::Starting => ("Starting…".into(), false),
        PluginState::Running if entry.widgets.is_empty() => ("Running".into(), false),
        PluginState::Running => (format!("Running · widgets: {}", entry.widgets.join(", ")), false),
        PluginState::NotRunning { reason, error: Some(error) } => (format!("Not running ({reason}): {error}"), true),
        PluginState::NotRunning { reason, error: None } => (format!("Not running: {reason}"), true),
        PluginState::NotInstalled => ("Not installed: the config names it, but there's no folder for it and no `exec`".into(), true),
        PluginState::Broken(err) => (format!("Can't be used: {err}"), true),
    };
    let usable = !matches!(entry.state, PluginState::Broken(_) | PluginState::NotInstalled);
    // Its id beside its name, when that says more.
    let source = match (entry.installed, entry.title == entry.id) {
        (true, true) => String::new(),
        (true, false) => entry.id.clone(),
        (false, _) => format!("{} · from the config", entry.id),
    };
    Node::Column {
        gap: Some(Num(2.0)),
        align: Align::Default,
        children: vec![
            Node::row(vec![
                Node::label(&entry.title),
                Node::styled(source, TextStyle::Small),
                Node::spacer(),
                Node::Toggle { id: format!("plugin:{}", entry.id), label: None, value: entry.enabled && usable, enabled: usable },
            ]),
            Node::Label { text: detail, style: TextStyle::Small, color: trouble.then(|| "error".into()), wrap: true },
        ],
    }
}

/// The plugins folder, with `~` for the home folder.
fn plugins_folder() -> (String, String) {
    let path = crate::irinmenu::installed::plugins_dir().display().to_string();
    let home = crate::paths::home().display().to_string();
    let shown = match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => path.clone(),
    };
    (path, shown)
}

fn lane_edits(lanes: [Vec<String>; 3]) -> Effect {
    let [top, bottom, temporary] = lanes;
    Effect::EditConfig(vec![
        ConfigEdit::set(&["menu", "top"], EditValue::List(top)),
        ConfigEdit::set(&["menu", "bottom"], EditValue::List(bottom)),
        ConfigEdit::set(&["menu", "temporary"], EditValue::List(temporary)),
    ])
}

pub struct Settings {
    info: PluginInfo,
}

impl Settings {
    pub fn new() -> Settings {
        Settings {
            info: PluginInfo {
                id: "settings".into(),
                title: "Settings".into(),
                glyph: "\u{f0493}".into(),
                page: true,
                widgets: Vec::new(),
            },
        }
    }
}

fn icon_button(id: String, glyph: &str, enabled: bool) -> Node {
    Node::Button { id, label: None, glyph: Some(glyph.into()), variant: Variant::Ghost, vertical: false, enabled, countdown: None, submit: None, color: None, text_color: None }
}

fn widget_row(config: &Config, widget: &WidgetEntry) -> Node {
    let placement = Placement::of(config, &widget.id);
    let lane_len = match placement {
        Placement::Top(_) => config.menu.top.len(),
        Placement::Bottom(_) => config.menu.bottom.len(),
        _ => 0,
    };
    let (first, last) = match placement {
        Placement::Top(i) | Placement::Bottom(i) => (i == 0, i + 1 == lane_len),
        _ => (true, true),
    };
    Node::Column {
        gap: Some(Num(2.0)),
        align: Align::Default,
        children: vec![
            Node::row(vec![
                Node::label(&widget.title),
                Node::styled(&widget.plugin, TextStyle::Small),
                Node::spacer(),
                icon_button(format!("up:{}", widget.id), "\u{f0143}", !first),
                icon_button(format!("down:{}", widget.id), "\u{f0140}", !last),
            ]),
            Node::Segmented {
                id: format!("mode:{}", widget.id),
                options: MODES.iter().map(|m| m.to_string()).collect(),
                selected: Some(placement.index()),
            },
        ],
    }
}

fn choice_row(label: &str, id: &str, options: &[&str], selected: usize) -> Node {
    Node::Row {
        gap: None,
        align: Align::Default,
        children: vec![
            Node::label(label),
            Node::Segmented {
                id: id.into(),
                options: options.iter().map(|o| o.to_string()).collect(),
                selected: Some(selected),
            },
        ],
    }
}

impl Plugin for Settings {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("settings", "Settings")]
    }

    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(&self.info.glyph, false))
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let config = cx.config;
        let mut widgets: Vec<&WidgetEntry> = cx.widgets.iter().filter(|w| !FIXED.contains(&w.id.as_str())).collect();
        widgets.sort_by_key(|w| Placement::of(config, &w.id));
        let mut menubar = vec![
            Node::styled("Menu island", TextStyle::Title),
            Node::Label {
                text: "Top and Bottom are the two lanes; Flash shows a widget under the clock for a moment when it changes.".into(),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            },
            Node::Toggle { id: "clock".into(), label: Some("Clock and date".into()), value: config.menu.clock, enabled: true },
            // The island and the rail under it, on the screen's left or right (every monitor;
            // `[[output]] rail_side` for one).
            choice_row("Side", "rail-side", &["Left", "Right"], usize::from(config.layout.stage.side == crate::config::RailSide::Right)),
            // Hidden (Mod+M) keeps the clock and the boards' icons on the screen's edge.
            Node::Toggle {
                id: "rail-strip".into(),
                label: Some("Slim strip when hidden".into()),
                value: config.layout.stage.hidden_strip,
                enabled: true,
            },
        ];
        menubar.extend(widgets.iter().map(|w| widget_row(config, w)));
        let mut toolbar = vec![
            Node::styled("Toolbar", TextStyle::Title),
            Node::Label {
                text: "Buttons along the bottom of the menu island while the pointer is on it.".into(),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            },
        ];
        toolbar.extend(tool_rows(config, cx.tools));

        let (_, folder) = plugins_folder();
        let mut plugins = vec![
            Node::styled("Plugins", TextStyle::Title),
            Node::Label {
                text: format!(
                    "Programs that add widgets, toolbar buttons, pages and notifications. Put a plugin's folder in {folder} and switch it on here."
                ),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            },
        ];
        if cx.plugins.is_empty() {
            plugins.push(Node::styled("None installed yet.", TextStyle::Dim));
        }
        plugins.extend(cx.plugins.iter().map(plugin_row));
        plugins.push(Node::row(vec![Node::spacer(), Node::button("plugins-folder", "Open folder")]));

        let theme = &config.theme;
        let source = SOURCES.iter().position(|(s, _, _)| *s == theme.source).unwrap_or(0);
        let mode = THEME_MODES.iter().position(|(m, _, _)| *m == theme.mode).unwrap_or(0);
        let scheme = SCHEMES.iter().find(|(s, _, _)| *s == theme.scheme).map_or("", |(_, _, name)| name);
        let opacity = ((theme.opacity - 0.5) / 0.5).clamp(0.0, 1.0);
        let colors = vec![
            Node::styled("Colors", TextStyle::Title),
            choice_row("From", "source", &SOURCES.map(|(_, _, n)| n), source),
            choice_row("Mode", "theme-mode", &THEME_MODES.map(|(_, _, n)| n), mode),
            Node::Stepper { id: "scheme".into(), label: "Scheme".into(), value: scheme.into() },
            Node::row(vec![
                Node::label("Opacity"),
                Node::Slider {
                    id: "opacity".into(),
                    value: Num::from(opacity),
                    glyph: None,
                    label: Some(format!("{}%", (theme.opacity * 100.0).round())),
                },
            ]),
        ];
        Some(Node::Column {
            gap: Some(Num(10.0)),
            align: Align::Default,
            children: vec![
                Node::Column { gap: Some(Num(6.0)), align: Align::Default, children: menubar },
                Node::Separator,
                Node::Column { gap: Some(Num(6.0)), align: Align::Default, children: toolbar },
                Node::Separator,
                Node::Column { gap: Some(Num(8.0)), align: Align::Default, children: plugins },
                Node::Separator,
                Node::Column { gap: Some(Num(8.0)), align: Align::Default, children: colors },
                Node::Separator,
                Node::Row {
                    gap: Some(Num(8.0)),
                    align: Align::Center,
                    children: vec![
                        Node::Column {
                            gap: Some(Num(2.0)),
                            align: Align::Default,
                            children: vec![
                                Node::styled("Notifications", TextStyle::Title),
                                Node::styled("Each app's mode, and filters by content", TextStyle::Small),
                            ],
                        },
                        Node::spacer(),
                        Node::button("notification-rules", "Rules…"),
                    ],
                },
            ],
        })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let config = cx.config;
        let set = |path: &[&str], value: EditValue| Effect::EditConfig(vec![ConfigEdit::set(path, value)]);
        match event {
            UiEvent::Click { id } if id == "notification-rules" => out.push(Effect::OpenPageAt("notifications".into(), "rules".into())),
            UiEvent::Click { id } if id == "plugins-folder" => {
                let (path, _) = plugins_folder();
                let quoted = format!("'{}'", path.replace('\'', r"'\''"));
                out.push(Effect::Action(crate::config::Action::Spawn(format!("mkdir -p {quoted} && xdg-open {quoted}"))));
            }
            UiEvent::Toggle { id, value } if id.starts_with("plugin:") => out.push(plugin_toggle(&id["plugin:".len()..], value)),
            UiEvent::Select { id, index } => {
                if let Some(widget) = id.strip_prefix("mode:") {
                    out.push(lane_edits(moved(config, widget, index)));
                } else if id == "rail-side" {
                    let side = if index == 1 { "right" } else { "left" };
                    out.push(set(&["layout", "rail", "side"], EditValue::Str(side.into())));
                } else if id == "source" {
                    if let Some((_, value, _)) = SOURCES.get(index) {
                        out.push(set(&["theme", "source"], EditValue::Str(value.to_string())));
                    }
                } else if id == "theme-mode"
                    && let Some((_, value, _)) = THEME_MODES.get(index)
                {
                    out.push(set(&["theme", "mode"], EditValue::Str(value.to_string())));
                }
            }
            UiEvent::Toggle { id, value } if id.starts_with("tool:") => {
                out.push(toolbar_edit(toolbar_toggled(config, &id["tool:".len()..], value)));
            }
            UiEvent::Click { id } if id.starts_with("tool-") => {
                let (step, tool) = match (id.strip_prefix("tool-up:"), id.strip_prefix("tool-down:")) {
                    (Some(t), _) => (-1, t),
                    (_, Some(t)) => (1, t),
                    _ => return,
                };
                if let Some(tools) = toolbar_moved(config, tool, step) {
                    out.push(toolbar_edit(tools));
                }
            }
            UiEvent::Click { id } => {
                let (step, widget) = match (id.strip_prefix("up:"), id.strip_prefix("down:")) {
                    (Some(w), _) => (-1, w),
                    (_, Some(w)) => (1, w),
                    _ => return,
                };
                if let Some(lanes) = reordered(config, widget, step) {
                    out.push(lane_edits(lanes));
                }
            }
            UiEvent::Toggle { id, value } if id == "clock" => out.push(set(&["menu", "clock"], EditValue::Bool(value))),
            UiEvent::Toggle { id, value } if id == "rail-strip" => out.push(set(&["layout", "rail", "hidden_strip"], EditValue::Bool(value))),
            UiEvent::Step { id, delta } if id == "scheme" => {
                let current = SCHEMES.iter().position(|(s, _, _)| *s == config.theme.scheme).unwrap_or(0) as isize;
                let next = (current + isize::from(delta)).rem_euclid(SCHEMES.len() as isize) as usize;
                out.push(set(&["theme", "scheme"], EditValue::Str(SCHEMES[next].1.to_string())));
            }
            UiEvent::Slide { id, value, done: true } if id == "opacity" => {
                let opacity = (0.5 + f64::from(value) * 0.5).clamp(0.5, 1.0);
                out.push(set(&["theme", "opacity"], EditValue::Float((opacity * 100.0).round() / 100.0)));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_switches_write_their_table() {
        let Effect::EditConfig(edits) = plugin_toggle("fans", true) else { panic!() };
        let text = crate::config::edit::apply("[plugins.weather]\nlocation = \"x\"\n", &edits).unwrap();
        assert!(text.contains("[plugins.fans]\nenabled = true"), "{text}");
        let Effect::EditConfig(edits) = plugin_toggle("fans", false) else { panic!() };
        let text = crate::config::edit::apply(&text, &edits).unwrap();
        assert!(text.contains("enabled = false") && !text.contains("enabled = true"), "{text}");
        // And the config takes a table without `exec`.
        assert!(crate::config::Config::parse(&text, None).is_ok());
    }

    #[test]
    fn plugin_rows_say_what_is_wrong() {
        let entry = |state| PluginEntry {
            id: "fans".into(),
            title: "Fans".into(),
            description: Some("From hwmon".into()),
            installed: true,
            enabled: true,
            widgets: vec!["Fan speed".into()],
            glyph: None,
            state,
        };
        let text = |node: &Node| format!("{node:?}");
        assert!(text(&plugin_row(&entry(PluginState::Running))).contains("widgets: Fan speed"));
        let failed = plugin_row(&entry(PluginState::NotRunning { reason: "exited (1)".into(), error: Some("no hwmon".into()) }));
        assert!(text(&failed).contains("Not running (exited (1)): no hwmon"));
        let broken = plugin_row(&entry(PluginState::Broken("bad manifest".into())));
        assert!(text(&broken).contains("enabled: false"));
    }

    #[test]
    fn widgets_move_between_lanes_and_reorder() {
        let mut config = Config::default();
        config.menu.top = vec!["workspace".into(), "cpu".into()];
        config.menu.bottom = vec!["wifi".into(), "battery".into()];
        config.menu.temporary = vec!["volume".into()];
        assert_eq!(Placement::of(&config, "cpu"), Placement::Top(1));
        assert_eq!(Placement::of(&config, "volume"), Placement::Flash);
        assert_eq!(Placement::of(&config, "memory"), Placement::Off);

        let [top, bottom, temporary] = moved(&config, "cpu", 1);
        assert_eq!((top, bottom, temporary), (vec!["workspace".to_string()], vec!["wifi".into(), "battery".into(), "cpu".into()], vec!["volume".into()]));
        let [top, _, temporary] = moved(&config, "volume", 3);
        assert_eq!(top.len(), 2);
        assert!(temporary.is_empty());

        let [top, ..] = reordered(&config, "cpu", -1).unwrap();
        assert_eq!(top, vec!["cpu".to_string(), "workspace".into()]);
        assert!(reordered(&config, "workspace", -1).is_none());
        assert!(reordered(&config, "volume", 1).is_none());
    }

    #[test]
    fn the_strip_switch_writes_the_rail_table() {
        let edits = [ConfigEdit::set(&["layout", "rail", "hidden_strip"], EditValue::Bool(false))];
        let text = crate::config::edit::apply(crate::config::DEFAULT_CONFIG, &edits).unwrap();
        let config = Config::parse(&text, None).unwrap();
        assert!(!config.layout.stage.hidden_strip);
        assert_eq!(text.matches("hidden_strip =").count(), 1, "set in place, not added again");
    }

    #[test]
    fn toolbar_buttons_toggle_and_reorder() {
        let mut config = Config::default();
        config.menu.toolbar = vec!["launcher".into(), "wifi".into()];
        assert_eq!(toolbar_toggled(&config, "lock", true), ["launcher", "wifi", "lock"]);
        assert_eq!(toolbar_toggled(&config, "launcher", false), ["wifi"]);
        assert_eq!(toolbar_moved(&config, "wifi", -1).unwrap(), ["wifi", "launcher"]);
        assert!(toolbar_moved(&config, "launcher", -1).is_none());
        assert!(toolbar_moved(&config, "lock", 1).is_none());
    }
}
