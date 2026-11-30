//! Settings: where each menubar widget shows, and where the colors come from. Changes are
//! written into config.toml, comments and all, and apply at once.

use crate::config::Config;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::oppmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolEntry, ToolSpec, ToolView, WidgetEntry};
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
    Node::Button { id, label: None, glyph: Some(glyph.into()), variant: Variant::Ghost, vertical: false, enabled, countdown: None, submit: None }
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
                Node::Column { gap: Some(Num(8.0)), align: Align::Default, children: colors },
            ],
        })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let config = cx.config;
        let set = |path: &[&str], value: EditValue| Effect::EditConfig(vec![ConfigEdit::set(path, value)]);
        match event {
            UiEvent::Select { id, index } => {
                if let Some(widget) = id.strip_prefix("mode:") {
                    out.push(lane_edits(moved(config, widget, index)));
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
