//! Input: the keyboard (layouts, Caps Lock accents, key repeat, Num Lock, backlight), the mouse
//! and the touchpad (speed, acceleration, scrolling each way, tapping, palm rejection), and the
//! devices plugged in, with their own settings. A widget shows the layout in use.

use std::cell::OnceCell;

use crate::config::action::{Action, LayoutCmd};
use crate::config::edit::{ConfigEdit, EditValue};
use crate::config::{AccelProfile, DeviceConfig};
use crate::input::{DeviceKind, InputDevice};
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetInput, WidgetSpec, WidgetView};
use crate::services::ServiceCmd;
use crate::ui::node::{Align, Item, Node, Num, TextStyle, UiEvent, Variant};

const KEYBOARD: &str = "\u{f030c}";
const MOUSE: &str = "\u{f037d}";
const TOUCHPAD: &str = "\u{f0322}";
const BACKLIGHT: &str = "\u{f0335}";
const SPEED: &str = "\u{f04c5}";
const SCROLL: &str = "\u{f0a4a}";

/// Where xkb lists the layouts and their variants, with their names.
const XKB_LIST: &str = "/usr/share/X11/xkb/rules/evdev.lst";
/// The caps lock trick: Caps Lock is the Compose key.
const COMPOSE_CAPS: &str = "compose:caps";

/// Choices for the repeat delay, in milliseconds.
const REPEAT_DELAYS: [i64; 9] = [150, 200, 250, 300, 400, 500, 600, 800, 1000];
/// Repeats a second the slider covers.
const REPEAT_RATE: (f32, f32) = (10.0, 80.0);
/// Scroll speeds the sliders cover.
const SCROLL_FACTOR: (f32, f32) = (0.25, 3.0);
/// Choices for turning the backlight off when idle, in seconds (0 = never).
const BACKLIGHT_OFF: [i64; 7] = [0, 10, 30, 60, 120, 300, 600];

/// A layout xkb knows: `us`, or a variant of one (`hu` + `qwerty`), and what it's called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutEntry {
    pub layout: String,
    pub variant: String,
    pub name: String,
}

impl LayoutEntry {
    /// `hu`, or `hu(qwerty)` for a variant.
    fn code(&self) -> String {
        code(&self.layout, &self.variant)
    }
}

fn code(layout: &str, variant: &str) -> String {
    if variant.is_empty() { layout.to_string() } else { format!("{layout}({variant})") }
}

/// `hu(qwerty)` → (`hu`, `qwerty`); `hu` → (`hu`, "").
fn parse_code(code: &str) -> (&str, &str) {
    match code.split_once('(') {
        Some((layout, variant)) => (layout, variant.trim_end_matches(')')),
        None => (code, ""),
    }
}

/// The layouts and variants in xkb's `evdev.lst`.
pub fn parse_layouts(text: &str) -> Vec<LayoutEntry> {
    let mut section = "";
    let mut entries = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("! ") {
            section = if name.trim() == "layout" { "layout" } else if name.trim() == "variant" { "variant" } else { "" };
            continue;
        }
        let Some((code, rest)) = line.trim().split_once(char::is_whitespace) else { continue };
        let rest = rest.trim();
        match section {
            "layout" => entries.push(LayoutEntry { layout: code.into(), variant: String::new(), name: rest.into() }),
            "variant" => {
                if let Some((layout, name)) = rest.split_once(": ") {
                    entries.push(LayoutEntry { layout: layout.into(), variant: code.into(), name: name.into() });
                }
            }
            _ => {}
        }
    }
    entries
}

/// The configured layouts with their variants (`layout = "us,hu"`, `variant = ",qwerty"`).
pub fn configured(layout: &str, variant: &str) -> Vec<(String, String)> {
    let variants: Vec<&str> = variant.split(',').map(str::trim).collect();
    layout
        .split(',')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
        .map(|(i, l)| (l.to_string(), variants.get(i).copied().unwrap_or("").to_string()))
        .collect()
}

/// `layout` and `variant` written back: the variants only while one has one.
fn written(pairs: &[(String, String)]) -> (String, String) {
    let layout = pairs.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>().join(",");
    let variant = if pairs.iter().all(|(_, v)| v.is_empty()) {
        String::new()
    } else {
        pairs.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(",")
    };
    (layout, variant)
}

/// The config's `layout` and `variant` with one more layout at the end (none twice). Without
/// any, xkb uses `us`: it stays, the new one after it.
pub fn add_layout(layout: &str, variant: &str, new: (&str, &str)) -> (String, String) {
    let mut pairs = configured(layout, variant);
    if pairs.is_empty() {
        pairs.push(("us".into(), String::new()));
    }
    if !pairs.iter().any(|(l, v)| l == new.0 && v == new.1) {
        pairs.push((new.0.to_string(), new.1.to_string()));
    }
    written(&pairs)
}

/// The config's `layout` and `variant` without the layout at `index`; never the last one.
pub fn remove_layout(layout: &str, variant: &str, index: usize) -> Option<(String, String)> {
    let mut pairs = configured(layout, variant);
    if pairs.len() < 2 || index >= pairs.len() {
        return None;
    }
    pairs.remove(index);
    Some(written(&pairs))
}

/// xkb `options` with `option` in or out, the others kept as they were.
pub fn toggle_option(options: &str, option: &str, on: bool) -> String {
    let mut list: Vec<&str> = options.split(',').map(str::trim).filter(|o| !o.is_empty() && *o != option).collect();
    if on {
        list.push(option);
    }
    list.join(",")
}

fn has_option(options: &str, option: &str) -> bool {
    options.split(',').any(|o| o.trim() == option)
}

/// The next or previous choice from `current` (the nearest one past it).
fn step_in(list: &[i64], current: i64, delta: i8) -> i64 {
    if delta > 0 {
        list.iter().copied().find(|s| *s > current).unwrap_or(current)
    } else {
        list.iter().rev().copied().find(|s| *s < current).unwrap_or(current)
    }
}

fn seconds_label(secs: i64) -> String {
    match secs {
        0 => "Never".into(),
        s if s < 60 => format!("{s} s"),
        s => format!("{} min", s / 60),
    }
}

/// The backlight's levels by name.
fn backlight_levels(max: i32) -> Vec<String> {
    match max {
        1 => vec!["Off".into(), "On".into()],
        2 => vec!["Off".into(), "Low".into(), "High".into()],
        3 => vec!["Off".into(), "Low".into(), "Medium".into(), "High".into()],
        n => (0..=n).map(|l| if l == 0 { "Off".into() } else { l.to_string() }).collect(),
    }
}

/// Devices that only say they're keyboards for a key or two: buttons, switches, hotkeys.
fn auxiliary(name: &str) -> bool {
    let name = name.to_lowercase();
    ["button", "switch", "video bus", "hotkey", "control", "hid events", "speaker", "headphone", "wmi", "hda "]
        .iter()
        .any(|w| name.contains(w))
}

/// A device's own settings, in words (`[[input.device]]`, but where its screen is).
pub fn override_summary(d: &DeviceConfig) -> Vec<String> {
    let mut said = Vec::new();
    if let Some(p) = d.accel_profile {
        said.push(if p == AccelProfile::Flat { "flat acceleration" } else { "adaptive acceleration" }.to_string());
    }
    if let Some(s) = d.accel_speed {
        said.push(format!("speed {s:+.2}"));
    }
    if let Some(n) = d.natural_scroll {
        said.push(if n { "natural scrolling" } else { "traditional scrolling" }.to_string());
    }
    if let Some(l) = d.left_handed {
        said.push(if l { "left-handed" } else { "right-handed" }.to_string());
    }
    if let Some(f) = d.scroll_factor {
        said.push(format!("scroll speed {f:.2}×"));
    }
    if d.enabled == Some(false) {
        said.push("switched off".into());
    }
    said
}

/// The keys of a device's own settings, as the config has them (not `name`, not `output`).
const OVERRIDE_KEYS: [&str; 6] = ["accel_profile", "accel_speed", "natural_scroll", "left_handed", "scroll_factor", "enabled"];

/// Its own settings gone: the whole entry, or only those keys where it says where its screen is.
fn reset_device(d: &DeviceConfig) -> Vec<ConfigEdit> {
    let array = ["input", "device"];
    if d.output.is_none() {
        return vec![ConfigEdit::remove_in(&array, ("name", &d.name))];
    }
    OVERRIDE_KEYS.iter().map(|key| ConfigEdit::unset_in(&array, ("name", &d.name), key)).collect()
}

/// `value` on the nearest `step` (0.05: twentieths), worked out so it's written as typed
/// ("1.3", not "1.3000000715255737").
fn round_to(value: f32, step: f32) -> f64 {
    let steps_per_unit = (1.0 / f64::from(step)).round();
    (f64::from(value) * steps_per_unit).round() / steps_per_unit
}

/// Slider positions (0..1) for values in `range`, and back.
fn to_slider(value: f64, (lo, hi): (f32, f32)) -> f32 {
    ((value as f32 - lo) / (hi - lo)).clamp(0.0, 1.0)
}

fn from_slider(position: f32, (lo, hi): (f32, f32)) -> f32 {
    lo + position.clamp(0.0, 1.0) * (hi - lo)
}

fn speed_label(speed: f64) -> String {
    if speed.abs() < 0.005 { "Normal".into() } else { format!("{speed:+.2}") }
}

fn title(text: &str) -> Node {
    Node::styled(text, TextStyle::Title)
}

fn small(text: impl Into<String>) -> Node {
    Node::Label { text: text.into(), style: TextStyle::Small, color: None, wrap: true }
}

fn toggle(id: &str, label: &str, value: bool) -> Node {
    Node::Toggle { id: id.into(), label: Some(label.into()), value, enabled: true }
}

fn segmented_row(label: &str, id: &str, options: &[&str], selected: Option<usize>) -> Node {
    Node::Row {
        gap: None,
        align: Align::Default,
        children: vec![
            Node::label(label),
            Node::Segmented { id: id.into(), options: options.iter().map(|o| o.to_string()).collect(), selected },
        ],
    }
}

fn button(id: &str, label: &str, variant: Variant, enabled: bool) -> Node {
    Node::Button {
        id: id.into(),
        label: Some(label.into()),
        glyph: None,
        variant,
        vertical: false,
        enabled,
        countdown: None,
        submit: None,
        color: None,
        text_color: None,
    }
}

/// The mouse's or the touchpad's settings, as one section reads them.
struct Pointing {
    accel_profile: Option<AccelProfile>,
    accel_speed: Option<f64>,
    natural: Option<bool>,
    natural_h: Option<bool>,
    factor: Option<f64>,
    factor_h: Option<f64>,
}

pub struct Input {
    info: PluginInfo,
    /// The layouts xkb knows, read the first time they're needed.
    catalog: OnceCell<Vec<LayoutEntry>>,
    /// What was typed to add a layout.
    search: Option<String>,
    /// The configured layout opened for its buttons.
    selected_layout: Option<usize>,
    /// The device opened for its own settings.
    selected_device: Option<String>,
    /// A slider being dragged, and where it is (its value is written once let go).
    drag: Option<(String, f32)>,
}

impl Input {
    pub fn new() -> Input {
        Input {
            info: PluginInfo {
                id: "input".into(),
                title: "Input".into(),
                glyph: KEYBOARD.into(),
                page: true,
                widgets: vec![WidgetSpec::new("keyboard-layout", "Keyboard layout (with two or more)")],
            },
            catalog: OnceCell::new(),
            search: None,
            selected_layout: None,
            selected_device: None,
            drag: None,
        }
    }

    fn catalog(&self) -> &[LayoutEntry] {
        self.catalog.get_or_init(|| std::fs::read_to_string(XKB_LIST).map(|t| parse_layouts(&t)).unwrap_or_default())
    }

    /// A configured layout's name ("Hungarian (QWERTY)"), else its code.
    fn layout_name(&self, layout: &str, variant: &str) -> String {
        self.catalog()
            .iter()
            .find(|e| e.layout == layout && e.variant == variant)
            .map_or_else(|| code(layout, variant), |e| e.name.clone())
    }

    /// Up to 8 layouts matching `query` (by name or code), plain layouts first.
    fn matches(&self, query: &str) -> Vec<&LayoutEntry> {
        let query = query.to_lowercase();
        let mut found: Vec<&LayoutEntry> =
            self.catalog().iter().filter(|e| e.name.to_lowercase().contains(&query) || e.code().to_lowercase() == query).collect();
        found.sort_by_key(|e| (!e.variant.is_empty(), !e.name.to_lowercase().starts_with(&query)));
        found.truncate(8);
        found
    }

    /// A slider's position: where it's being dragged, else `value`.
    fn slider_at(&self, id: &str, value: f32) -> f32 {
        match &self.drag {
            Some((dragged, at)) if dragged == id => *at,
            _ => value,
        }
    }

    fn keyboard(&self, cx: &Cx<'_>, children: &mut Vec<Node>) {
        let kb = &cx.config.input.keyboard;
        children.push(title("Keyboard"));
        // The layouts, each opened (a click) for its buttons; the one in use marked.
        let pairs = configured(&kb.layout, &kb.variant);
        let shown = if pairs.is_empty() { vec![("us".to_string(), String::new())] } else { pairs.clone() };
        let items = shown
            .iter()
            .enumerate()
            .map(|(i, (layout, variant))| {
                let active = shown.len() > 1 && cx.kb_layout.0 == i;
                let expanded = (self.selected_layout == Some(i)).then(|| {
                    Box::new(Node::row(vec![
                        button("layout-use", "Use now", Variant::Primary, !active && shown.len() > 1),
                        button("layout-remove", "Remove", Variant::Normal, pairs.len() > 1),
                    ]))
                });
                Item {
                    key: i.to_string(),
                    title: self.layout_name(layout, variant),
                    subtitle: Some(code(layout, variant)),
                    glyph: Some(KEYBOARD.into()),
                    trailing: active.then(|| "In use".into()),
                    active,
                    expanded,
                }
            })
            .collect();
        children.push(Node::List { id: "layouts".into(), items });
        children.push(Node::Input { id: "layout-search".into(), placeholder: "Add a layout: type a language and press Enter".into(), secret: false });
        if let Some(query) = &self.search {
            let found = self.matches(query);
            if found.is_empty() {
                children.push(small(format!("No layout is called “{query}”.")));
            } else {
                let items = found
                    .into_iter()
                    .map(|e| Item {
                        key: e.code(),
                        title: e.name.clone(),
                        subtitle: Some(e.code()),
                        glyph: Some("\u{f0415}".into()),
                        trailing: None,
                        active: false,
                        expanded: None,
                    })
                    .collect();
                children.push(Node::List { id: "layout-add".into(), items });
            }
        }
        if shown.len() > 1 {
            let keys = crate::config::keysheet::bind_keys(cx.config, &Action::KeyboardLayout(LayoutCmd::Next));
            children.push(small(match keys {
                Some(keys) => format!("{keys} switches to the next one; the first is used at the start."),
                None => "Bind `keyboard-layout next` to switch between them.".into(),
            }));
        }
        children.push(toggle("compose", "Caps Lock types accents", has_option(&kb.options, COMPOSE_CAPS)));
        children.push(small("Caps Lock, then ' and o types ó, \" and o types ö, = and o types ő (Caps Lock as the Compose key)."));

        children.push(Node::Stepper { id: "repeat-delay".into(), label: "Repeat after".into(), value: format!("{} ms", kb.repeat_delay) });
        let rate = self.slider_at("repeat-rate", to_slider(f64::from(kb.repeat_rate), REPEAT_RATE));
        children.push(Node::label("Repeat speed"));
        children.push(Node::Slider {
            id: "repeat-rate".into(),
            value: Num::from(rate),
            glyph: Some(SPEED.into()),
            label: Some(format!("{:.0} a second", from_slider(rate, REPEAT_RATE).round())),
        });
        children.push(toggle("numlock", "Num Lock on at the start", kb.numlock));

        if let Some(light) = cx.services.kbd_backlight {
            let levels = backlight_levels(light.max);
            if levels.len() <= 5 {
                children.push(Node::Row {
                    gap: None,
                    align: Align::Default,
                    children: vec![
                        Node::Glyph { glyph: BACKLIGHT.into(), size: None, color: None },
                        Node::label("Backlight"),
                        Node::Segmented { id: "backlight".into(), options: levels, selected: usize::try_from(light.level).ok() },
                    ],
                });
            } else {
                let at = self.slider_at("backlight-level", light.level as f32 / light.max.max(1) as f32);
                children.push(Node::label("Backlight"));
                children.push(Node::Slider {
                    id: "backlight-level".into(),
                    value: Num::from(at),
                    glyph: Some(BACKLIGHT.into()),
                    label: Some(format!("{}", (at * light.max as f32).round())),
                });
            }
            children.push(Node::Stepper {
                id: "backlight-off".into(),
                label: "Backlight off when idle after".into(),
                value: seconds_label(kb.backlight_off_after as i64),
            });
        }
    }

    /// The speed, acceleration and scrolling of the mouse (`prefix` "mouse") or touchpad ("tp").
    fn pointing(&self, prefix: &str, p: &Pointing, children: &mut Vec<Node>) {
        let id = |name: &str| format!("{prefix}-{name}");
        let speed = self.slider_at(&id("speed"), ((p.accel_speed.unwrap_or(0.0) as f32 + 1.0) / 2.0).clamp(0.0, 1.0));
        children.push(Node::label("Speed"));
        children.push(Node::Slider {
            id: id("speed"),
            value: Num::from(speed),
            glyph: Some(SPEED.into()),
            label: Some(speed_label(round_to(speed * 2.0 - 1.0, 0.05))),
        });
        let flat = p.accel_profile == Some(AccelProfile::Flat);
        children.push(segmented_row("Acceleration", &id("accel"), &["Adaptive", "Flat"], Some(usize::from(flat))));
        let vertical = p.factor.unwrap_or(1.0);
        let horizontal = p.factor_h.unwrap_or(vertical);
        for (name, label, value) in [("scroll-v", "Scroll speed, up and down", vertical), ("scroll-h", "Scroll speed, sideways", horizontal)] {
            let at = self.slider_at(&id(name), to_slider(value, SCROLL_FACTOR));
            children.push(Node::label(label));
            children.push(Node::Slider {
                id: id(name),
                value: Num::from(at),
                glyph: Some(SCROLL.into()),
                label: Some(format!("{:.2}×", round_to(from_slider(at, SCROLL_FACTOR), 0.05))),
            });
        }
        let natural = p.natural.unwrap_or(false);
        children.push(toggle(&id("natural-v"), "Natural scrolling up and down", natural));
        children.push(toggle(&id("natural-h"), "Natural scrolling sideways", p.natural_h.unwrap_or(natural)));
    }

    /// The keyboards, mice and touchpads plugged in; one with its own settings opens to show
    /// them and put it back on the general ones.
    fn devices(&self, cx: &Cx<'_>, children: &mut Vec<Node>) {
        children.push(title("Devices"));
        let mut seen: Vec<(&str, DeviceKind)> = Vec::new();
        let mut items = Vec::new();
        for InputDevice { name, kind, .. } in cx.input_devices {
            if (*kind == DeviceKind::Keyboard && auxiliary(name)) || seen.contains(&(name.as_str(), *kind)) {
                continue;
            }
            seen.push((name.as_str(), *kind));
            let (glyph, what) = match kind {
                DeviceKind::Keyboard => (KEYBOARD, "Keyboard"),
                DeviceKind::Mouse => (MOUSE, "Mouse"),
                DeviceKind::Touchpad => (TOUCHPAD, "Touchpad"),
            };
            let own = cx.config.device_config(name).map(|d| (d, override_summary(d))).filter(|(_, said)| !said.is_empty());
            let subtitle = match &own {
                Some((_, said)) => format!("{what} · its own: {}", said.join(", ")),
                None => what.to_string(),
            };
            let expanded = own.as_ref().filter(|_| self.selected_device.as_deref() == Some(name.as_str())).map(|_| {
                Box::new(Node::row(vec![button("device-reset", "Use the general settings", Variant::Primary, true)]))
            });
            items.push(Item {
                key: name.clone(),
                title: name.clone(),
                subtitle: Some(subtitle),
                glyph: Some(glyph.into()),
                trailing: None,
                active: own.is_some(),
                expanded,
            });
        }
        if items.is_empty() {
            children.push(small("No keyboards, mice or touchpads are reported here (a nested session has none of its own)."));
        } else {
            children.push(Node::List { id: "devices".into(), items });
            children.push(small("Highlighted ones have settings of their own, over the general ones: click one to drop them."));
        }
    }
}

impl Plugin for Input {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// The layout in use ("HU"), while there are two or more.
    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "keyboard-layout" {
            return None;
        }
        let (active, names) = cx.kb_layout;
        if names.len() < 2 {
            return None;
        }
        let name = names.get(*active)?;
        let pairs = configured(&cx.config.input.keyboard.layout, &cx.config.input.keyboard.variant);
        let full = pairs.get(*active).map_or_else(|| name.clone(), |(l, v)| self.layout_name(l, v));
        Some(WidgetView {
            text: Some(name.to_uppercase()),
            reserve: Some("WW".into()),
            hint: Some(format!("Keyboard: {full}")),
            ..WidgetView::default()
        })
    }

    /// A click switches to the next layout.
    fn widget_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::Action(Action::KeyboardLayout(LayoutCmd::Next)));
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let input = &cx.config.input;
        let mut children = Vec::new();
        self.keyboard(cx, &mut children);
        children.push(Node::Separator);

        children.push(title("Mouse"));
        let p = &input.pointer;
        self.pointing(
            "mouse",
            &Pointing {
                accel_profile: p.accel_profile,
                accel_speed: p.accel_speed,
                natural: p.natural_scroll,
                natural_h: p.natural_scroll_horizontal,
                factor: p.scroll_factor,
                factor_h: p.scroll_factor_horizontal,
            },
            &mut children,
        );
        children.push(toggle("mouse-left-handed", "Left-handed (buttons swapped)", p.left_handed.unwrap_or(false)));
        children.push(toggle("mouse-middle", "Middle click with both buttons", p.middle_emulation.unwrap_or(false)));
        let own = cx
            .input_devices
            .iter()
            .filter(|d| d.kind == DeviceKind::Mouse)
            .filter(|d| cx.config.device_config(&d.name).is_some_and(|c| !override_summary(c).is_empty()))
            .count();
        if own > 0 {
            children.push(small(format!(
                "{own} of the mice plugged in {} settings of {} own, over these: see Devices.",
                if own == 1 { "has" } else { "have" },
                if own == 1 { "its" } else { "their" },
            )));
        }
        children.push(Node::Separator);

        children.push(title("Touchpad"));
        if !cx.input_devices.iter().any(|d| d.kind == DeviceKind::Touchpad) {
            children.push(small("No touchpad is plugged in; these apply once one is."));
        }
        let t = &input.touchpad;
        children.push(toggle("tp-tap", "Tap to click", t.tap.unwrap_or(false)));
        children.push(toggle("tp-drag", "Tap and drag", t.tap_and_drag.unwrap_or(true)));
        children.push(toggle("tp-dwt", "Ignore while typing (palm rejection)", t.dwt.or(t.disabled_while_typing).unwrap_or(true)));
        let click = match t.click_method.as_deref() {
            Some("clickfinger") => Some(1),
            Some("button-areas") => Some(0),
            _ => None,
        };
        children.push(segmented_row("Right click with", "tp-click", &["The corner", "Two fingers"], click));
        self.pointing(
            "tp",
            &Pointing {
                accel_profile: t.accel_profile,
                accel_speed: t.accel_speed,
                natural: t.natural_scroll,
                natural_h: t.natural_scroll_horizontal,
                factor: t.scroll_factor,
                factor_h: t.scroll_factor_horizontal,
            },
            &mut children,
        );
        children.push(toggle("tp-off-with-mouse", "Off while a mouse is plugged in", t.disable_with_mouse.unwrap_or(false)));
        children.push(Node::Separator);

        self.devices(cx, &mut children);
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {
        if !visible {
            self.search = None;
            self.selected_layout = None;
            self.selected_device = None;
            self.drag = None;
        }
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let kb = &cx.config.input.keyboard;
        let set = |path: &[&str], value: EditValue| Effect::EditConfig(vec![ConfigEdit::set(path, value)]);
        let layouts = |(layout, variant): (String, String)| {
            Effect::EditConfig(vec![
                ConfigEdit::set(&["input", "keyboard", "layout"], EditValue::Str(layout)),
                ConfigEdit::set(&["input", "keyboard", "variant"], EditValue::Str(variant)),
            ])
        };
        match event {
            // Keyboard.
            UiEvent::Item { list, key } if list == "layouts" => {
                let index = key.parse().ok();
                self.selected_layout = if self.selected_layout == index { None } else { index };
                out.push(Effect::Changed);
            }
            UiEvent::Click { id } if id == "layout-use" => {
                if let Some(index) = self.selected_layout {
                    out.push(Effect::Action(Action::KeyboardLayout(LayoutCmd::Index(index as u32))));
                }
            }
            UiEvent::Click { id } if id == "layout-remove" => {
                if let Some(written) = self.selected_layout.and_then(|i| remove_layout(&kb.layout, &kb.variant, i)) {
                    out.push(layouts(written));
                }
                self.selected_layout = None;
            }
            UiEvent::Submit { id, text } if id == "layout-search" => {
                let text = text.expose().trim();
                self.search = (!text.is_empty()).then(|| text.to_string());
                out.push(Effect::Changed);
            }
            UiEvent::Item { list, key } if list == "layout-add" => {
                let (layout, variant) = parse_code(&key);
                out.push(layouts(add_layout(&kb.layout, &kb.variant, (layout, variant))));
                self.search = None;
            }
            UiEvent::Toggle { id, value } if id == "compose" => {
                out.push(set(&["input", "keyboard", "options"], EditValue::Str(toggle_option(&kb.options, COMPOSE_CAPS, value))));
            }
            UiEvent::Toggle { id, value } if id == "numlock" => out.push(set(&["input", "keyboard", "numlock"], EditValue::Bool(value))),
            UiEvent::Step { id, delta } if id == "repeat-delay" => {
                let delay = step_in(&REPEAT_DELAYS, i64::from(kb.repeat_delay), delta);
                out.push(set(&["input", "keyboard", "repeat_delay"], EditValue::Int(delay)));
            }
            UiEvent::Step { id, delta } if id == "backlight-off" => {
                let after = step_in(&BACKLIGHT_OFF, kb.backlight_off_after as i64, delta);
                out.push(set(&["input", "keyboard", "backlight_off_after"], EditValue::Int(after)));
            }
            UiEvent::Select { id, index } if id == "backlight" => {
                out.push(Effect::Service(ServiceCmd::KbdBacklight(index as i32)));
            }
            // Sliders show where they're dragged, and are written once let go.
            UiEvent::Slide { id, value, done: false } => {
                self.drag = Some((id, value));
                out.push(Effect::Changed);
            }
            UiEvent::Slide { id, value, done: true } => {
                self.drag = None;
                let written = match id.as_str() {
                    "repeat-rate" => {
                        set(&["input", "keyboard", "repeat_rate"], EditValue::Int(from_slider(value, REPEAT_RATE).round() as i64))
                    }
                    "backlight-level" => {
                        let max = cx.services.kbd_backlight.map_or(0, |l| l.max);
                        Effect::Service(ServiceCmd::KbdBacklight((value * max as f32).round() as i32))
                    }
                    _ => {
                        let Some((section, name)) = pointing_id(&id) else { return };
                        let (key, number) = match name {
                            "speed" => ("accel_speed", round_to(value * 2.0 - 1.0, 0.05)),
                            "scroll-v" => ("scroll_factor", round_to(from_slider(value, SCROLL_FACTOR), 0.05)),
                            "scroll-h" => ("scroll_factor_horizontal", round_to(from_slider(value, SCROLL_FACTOR), 0.05)),
                            _ => return,
                        };
                        set(&["input", section, key], EditValue::Float(number))
                    }
                };
                out.push(written);
            }
            UiEvent::Select { id, index } if id == "tp-click" => {
                let method = if index == 1 { "clickfinger" } else { "button-areas" };
                out.push(set(&["input", "touchpad", "click_method"], EditValue::Str(method.into())));
            }
            UiEvent::Select { id, index } if pointing_id(&id).is_some_and(|(_, name)| name == "accel") => {
                let (section, _) = pointing_id(&id).unwrap_or_default();
                let profile = if index == 1 { "flat" } else { "adaptive" };
                out.push(set(&["input", section, "accel_profile"], EditValue::Str(profile.into())));
            }
            UiEvent::Toggle { id, value } => {
                let path: &[&str] = match id.as_str() {
                    "mouse-left-handed" => &["input", "pointer", "left_handed"],
                    "mouse-middle" => &["input", "pointer", "middle_emulation"],
                    "mouse-natural-v" => &["input", "pointer", "natural_scroll"],
                    "mouse-natural-h" => &["input", "pointer", "natural_scroll_horizontal"],
                    "tp-tap" => &["input", "touchpad", "tap"],
                    "tp-drag" => &["input", "touchpad", "tap_and_drag"],
                    "tp-dwt" => &["input", "touchpad", "dwt"],
                    "tp-natural-v" => &["input", "touchpad", "natural_scroll"],
                    "tp-natural-h" => &["input", "touchpad", "natural_scroll_horizontal"],
                    "tp-off-with-mouse" => &["input", "touchpad", "disable_with_mouse"],
                    _ => return,
                };
                let mut edits = vec![ConfigEdit::set(path, EditValue::Bool(value))];
                // The old name for palm rejection goes, so it can't disagree.
                if id == "tp-dwt" {
                    edits.push(ConfigEdit::remove(&["input", "touchpad", "disabled_while_typing"]));
                }
                out.push(Effect::EditConfig(edits));
            }
            // Devices.
            UiEvent::Item { list, key } if list == "devices" => {
                self.selected_device = if self.selected_device.as_deref() == Some(key.as_str()) { None } else { Some(key) };
                out.push(Effect::Changed);
            }
            UiEvent::Click { id } if id == "device-reset" => {
                if let Some(own) = self.selected_device.as_deref().and_then(|name| cx.config.device_config(name)) {
                    out.push(Effect::EditConfig(reset_device(own)));
                }
                self.selected_device = None;
            }
            _ => {}
        }
    }
}

/// `mouse-speed` → (`pointer`, `speed`), `tp-scroll-h` → (`touchpad`, `scroll-h`).
fn pointing_id(id: &str) -> Option<(&'static str, &str)> {
    if let Some(name) = id.strip_prefix("mouse-") {
        Some(("pointer", name))
    } else {
        id.strip_prefix("tp-").map(|name| ("touchpad", name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "! model\n  pc101           Generic 101-key PC\n\n! layout\n  us              English (US)\n  hu              Hungarian\n\n! variant\n  qwerty          hu: Hungarian (QWERTY)\n  intl            us: English (US, intl., with dead keys)\n\n! option\n  grp                  Switching to another layout\n";

    #[test]
    fn layouts_come_from_xkb() {
        let entries = parse_layouts(LIST);
        assert_eq!(entries.len(), 4, "{entries:?}");
        assert_eq!(entries[1], LayoutEntry { layout: "hu".into(), variant: String::new(), name: "Hungarian".into() });
        assert_eq!(entries[2], LayoutEntry { layout: "hu".into(), variant: "qwerty".into(), name: "Hungarian (QWERTY)".into() });
        assert_eq!(entries[2].code(), "hu(qwerty)");
        assert_eq!(parse_code("hu(qwerty)"), ("hu", "qwerty"));
        assert_eq!(parse_code("us"), ("us", ""));
    }

    #[test]
    fn layouts_are_added_and_removed() {
        assert_eq!(add_layout("us", "", ("hu", "")), ("us,hu".into(), String::new()));
        assert_eq!(add_layout("", "", ("hu", "")), ("us,hu".into(), String::new()), "xkb's us stays");
        assert_eq!(add_layout("us,hu", "", ("hu", "")), ("us,hu".into(), String::new()), "not twice");
        assert_eq!(add_layout("us", "", ("hu", "qwerty")), ("us,hu".into(), ",qwerty".into()), "variants line up");
        assert_eq!(remove_layout("us,hu", ",qwerty", 1), Some(("us".into(), String::new())));
        assert_eq!(remove_layout("us,hu", "intl,", 1), Some(("us".into(), "intl".into())));
        assert_eq!(remove_layout("us", "", 0), None, "never the last");
        assert_eq!(configured("us, hu", "intl"), vec![("us".into(), "intl".into()), ("hu".into(), String::new())]);
    }

    #[test]
    fn options_toggle_one_at_a_time() {
        assert_eq!(toggle_option("", COMPOSE_CAPS, true), "compose:caps");
        assert_eq!(toggle_option("grp:alt_shift_toggle", COMPOSE_CAPS, true), "grp:alt_shift_toggle,compose:caps");
        assert_eq!(toggle_option("compose:caps,grp:alt_shift_toggle", COMPOSE_CAPS, true), "grp:alt_shift_toggle,compose:caps", "not twice");
        assert_eq!(toggle_option("compose:caps, ctrl:nocaps", COMPOSE_CAPS, false), "ctrl:nocaps");
        assert!(has_option("ctrl:nocaps,compose:caps", COMPOSE_CAPS));
    }

    #[test]
    fn steps_and_sliders() {
        assert_eq!(step_in(&REPEAT_DELAYS, 300, 1), 400);
        assert_eq!(step_in(&REPEAT_DELAYS, 300, -1), 250);
        assert_eq!(step_in(&REPEAT_DELAYS, 320, -1), 300, "an odd value steps to the nearest");
        assert_eq!(step_in(&REPEAT_DELAYS, 1000, 1), 1000);
        assert_eq!(step_in(&BACKLIGHT_OFF, 0, 1), 10);
        assert_eq!(seconds_label(120), "2 min");
        assert_eq!(round_to(from_slider(to_slider(1.5, SCROLL_FACTOR), SCROLL_FACTOR), 0.05), 1.5);
        assert_eq!(round_to(1.3000001, 0.05).to_string(), "1.3", "written as typed");
        assert_eq!(round_to(0.1000000015, 0.05).to_string(), "0.1");
        assert_eq!(from_slider(to_slider(60.0, REPEAT_RATE), REPEAT_RATE).round(), 60.0);
        assert_eq!(backlight_levels(2), vec!["Off", "Low", "High"]);
    }

    #[test]
    fn devices_own_settings() {
        let mouse = DeviceConfig { name: "MX".into(), natural_scroll: Some(true), ..Default::default() };
        assert_eq!(override_summary(&mouse), vec!["natural scrolling"]);
        assert!(matches!(reset_device(&mouse).as_slice(), [ConfigEdit::RemoveIn { .. }]), "the whole entry goes");
        let screen = DeviceConfig { output: Some("eDP-1".into()), ..mouse };
        assert_eq!(reset_device(&screen).len(), OVERRIDE_KEYS.len(), "where its screen is stays");
        assert!(auxiliary("Power Button") && auxiliary("ThinkPad Extra Buttons") && !auxiliary("AT Translated Set 2 keyboard"));
    }
}
