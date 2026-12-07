//! The window settings view (Mod+I): the hub over the canvas for one window. On the left, its
//! `[[window_rule]]`: how it picks windows (app id and title regexes), always float, the optimal
//! size it gets when it floats, how see-through it is when it isn't focused, pinned. On the
//! right, every open window the rule picks, live. Changes go straight into config.toml.

use std::collections::HashMap;

use regex::Regex;

use crate::config::edit::{ConfigEdit, EditValue};
use crate::config::{RuleLength, WindowRuleConfig};
use crate::layout::tiling::Rect;
use crate::render::thumbnail::Thumbnail;
use crate::state::Irin;
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};
use crate::wm::WindowId;

/// The panel page it's shown as (never a tab).
pub const PAGE: &str = "window";
const RULES: [&str; 1] = ["window_rule"];
/// Room under each picture for its title and caption.
pub const LABEL_H: f64 = 42.0;
const PREVIEW_GAP: f64 = 18.0;

/// How a rule picks windows, as written: its `app_id` and `title` regexes (`None`: any).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Selector {
    pub app_id: Option<String>,
    pub title: Option<String>,
}

impl Selector {
    /// The keys that tell its `[[window_rule]]` apart.
    fn select(&self) -> [(&str, Option<&str>); 2] {
        [("app_id", self.app_id.as_deref()), ("title", self.title.as_deref())]
    }

    /// Whether it picks a window of `app_id` and `title` (a regex that doesn't compile picks
    /// nothing).
    #[cfg(test)]
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        self.matcher().is_some_and(|m| m.matches(app_id, title))
    }

    /// Its regexes compiled once, for going through many windows; `None` when it picks nothing.
    pub fn matcher(&self) -> Option<Matcher> {
        if self.app_id.is_none() && self.title.is_none() {
            return None;
        }
        let compile = |re: &Option<String>| re.as_deref().map(Regex::new).transpose();
        Some(Matcher { app_id: compile(&self.app_id).ok()?, title: compile(&self.title).ok()? })
    }

    fn describe(&self) -> String {
        let part = |key: &str, re: &Option<String>| re.as_ref().map(|re| format!("{key} = \"{re}\""));
        [part("app_id", &self.app_id), part("title", &self.title)].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
}

/// A selector's regexes, compiled.
pub struct Matcher {
    app_id: Option<Regex>,
    title: Option<Regex>,
}

impl Matcher {
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        self.app_id.as_ref().is_none_or(|re| re.is_match(app_id)) && self.title.as_ref().is_none_or(|re| re.is_match(title))
    }
}

/// The view's state, kept with the panel while it shows.
pub struct Inspect {
    /// The window it was opened on (or picked on the right since).
    pub window: WindowId,
    /// The rule being edited, by its selector as written; `None` until the first change writes
    /// a new one.
    pub rule: Option<Selector>,
    /// The selector shown (applied with Enter).
    pub selector: Selector,
    pub error: Option<String>,
    /// The windows it picks and their pictures (panel-local), from the last render.
    pub previews: Vec<(WindowId, Rect)>,
    pub thumbs: HashMap<WindowId, Thumbnail>,
}

/// A rule's width or height as typed: "900" or "65%".
pub fn length_text(length: RuleLength) -> String {
    match length {
        RuleLength::Px(px) => px.to_string(),
        RuleLength::Percent(p) => format!("{}%", (p * 100.0).round() / 100.0),
    }
}

/// A width or height typed into the view, as written to the config: a number of pixels or a
/// share of the screen ("65%"); `None` for anything else.
pub fn parse_length(text: &str) -> Option<EditValue> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        let p: f64 = percent.trim().parse().ok()?;
        return (p > 0.0 && p <= 100.0).then(|| EditValue::Str(format!("{p}%")));
    }
    let px: i64 = text.parse().ok()?;
    (px >= 50).then_some(EditValue::Int(px))
}

/// Pictures for windows of these sizes in `area`, in a grid that fits them best, each keeping its
/// shape with room for its label under it.
pub fn preview_grid(area: Rect, sizes: &[(WindowId, (f64, f64))]) -> Vec<(WindowId, Rect)> {
    let n = sizes.len();
    if n == 0 || area.size.w <= 0.0 || area.size.h <= 0.0 {
        return Vec::new();
    }
    // The column count that leaves the pictures biggest.
    let mut best = (1, 0.0);
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        let cell_w = (area.size.w - PREVIEW_GAP * (cols - 1) as f64) / cols as f64;
        let cell_h = (area.size.h - PREVIEW_GAP * (rows - 1) as f64) / rows as f64 - LABEL_H;
        if cell_w <= 0.0 || cell_h <= 0.0 {
            continue;
        }
        let shown: f64 = sizes.iter().map(|(_, (w, h))| (cell_w / w.max(1.0)).min(cell_h / h.max(1.0)).min(1.0)).sum();
        if shown > best.1 {
            best = (cols, shown);
        }
    }
    let cols = best.0;
    let rows = n.div_ceil(cols);
    let cell_w = (area.size.w - PREVIEW_GAP * (cols - 1) as f64) / cols as f64;
    let cell_h = (area.size.h - PREVIEW_GAP * (rows - 1) as f64) / rows as f64;
    sizes
        .iter()
        .enumerate()
        .map(|(i, (id, (w, h)))| {
            let (col, row) = ((i % cols) as f64, (i / cols) as f64);
            let k = (cell_w / w.max(1.0)).min((cell_h - LABEL_H).max(1.0) / h.max(1.0)).min(1.0);
            let (pw, ph) = (w * k, h * k);
            let x = area.loc.x + col * (cell_w + PREVIEW_GAP) + (cell_w - pw) / 2.0;
            let y = area.loc.y + row * (cell_h + PREVIEW_GAP) + (cell_h - LABEL_H - ph) / 2.0;
            (*id, Rect::new((x, y).into(), (pw, ph).into()))
        })
        .collect()
}

impl Irin {
    /// `window-settings` (Mod+I): the view for the focused window, or closing it.
    pub fn toggle_window_settings(&mut self) {
        if self.irinmenu.panel.inspect.is_some() && self.irinmenu.panel.is_open() {
            self.close_panel();
            return;
        }
        if let Some(id) = self.focused_window() {
            self.open_window_settings(id);
        }
    }

    /// Opens the view on `id`: the first rule that picks it, else a new one picking its app id.
    pub fn open_window_settings(&mut self, id: WindowId) {
        let Some(w) = self.window(id) else { return };
        let (app_id, title, ws) = (w.app_id.clone(), w.title.clone(), w.workspace);
        let rule = self
            .config
            .window_rule
            .iter()
            .zip(&self.config.compiled.rules)
            .find(|(_, compiled)| compiled.matches(&app_id, &title))
            .map(|(rule, _)| Selector { app_id: rule.app_id.clone(), title: rule.title.clone() });
        let selector = rule.clone().unwrap_or_else(|| Selector {
            app_id: Some(if app_id.is_empty() { ".*".into() } else { format!("^{}$", regex::escape(&app_id)) }),
            title: None,
        });
        let output = self.showing_output(ws);
        self.irinmenu.panel.inspect = Some(Inspect { window: id, rule, selector, error: None, previews: Vec::new(), thumbs: HashMap::new() });
        self.open_panel(output, Some(PAGE.into()));
        self.inspect_drafts();
    }

    /// The rule being edited, as the config has it.
    fn inspect_rule(&self) -> Option<&WindowRuleConfig> {
        let selector = self.irinmenu.panel.inspect.as_ref()?.rule.as_ref()?;
        self.config.window_rule.iter().find(|r| r.app_id == selector.app_id && r.title == selector.title)
    }

    /// The text fields as the rule has them.
    fn inspect_drafts(&mut self) {
        let Some(inspect) = &self.irinmenu.panel.inspect else { return };
        let selector = inspect.selector.clone();
        let size = self.inspect_rule().and_then(|r| r.size);
        let panel = &mut self.irinmenu.panel;
        panel.set_draft(&format!("{PAGE}/app-id"), selector.app_id.unwrap_or_default());
        panel.set_draft(&format!("{PAGE}/title"), selector.title.unwrap_or_default());
        panel.set_draft(&format!("{PAGE}/width"), size.map(|[w, _]| length_text(w)).unwrap_or_default());
        panel.set_draft(&format!("{PAGE}/height"), size.map(|[_, h]| length_text(h)).unwrap_or_default());
    }

    /// The open windows the selector shown picks: the one it was opened on first.
    pub fn inspect_matches(&self) -> Vec<WindowId> {
        let Some(inspect) = &self.irinmenu.panel.inspect else { return Vec::new() };
        let Some(matcher) = inspect.selector.matcher() else { return Vec::new() };
        let mut ids: Vec<WindowId> = self.windows.iter().filter(|w| matcher.matches(&w.app_id, &w.title)).map(|w| w.id).collect();
        if let Some(i) = ids.iter().position(|id| *id == inspect.window) {
            ids.remove(i);
            ids.insert(0, inspect.window);
        }
        ids
    }

    /// The pictures of the windows it picks, in `area` (panel-local).
    pub fn inspect_layout(&self, area: Rect) -> Vec<(WindowId, Rect)> {
        let sizes: Vec<(WindowId, (f64, f64))> = self
            .inspect_matches()
            .into_iter()
            .filter_map(|id| {
                let size = self.window(id)?.window.geometry().size;
                Some((id, (f64::from(size.w.max(1)), f64::from(size.h.max(1)))))
            })
            .collect();
        preview_grid(area, &sizes)
    }

    /// Writes a change to the rule (a new rule, picked by the selector shown, if there's none
    /// yet): `edits` gets the keys that pick it.
    fn inspect_write(&mut self, set: bool, edits: impl FnOnce(&[(&str, Option<&str>)]) -> Vec<ConfigEdit>) {
        let Some(inspect) = &self.irinmenu.panel.inspect else { return };
        let target = inspect.rule.clone().unwrap_or_else(|| inspect.selector.clone());
        if inspect.rule.is_none() && !set {
            return;
        }
        let edits = edits(&target.select());
        self.edit_config(&edits);
        if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
            inspect.rule = Some(target);
            inspect.error = None;
        }
        self.refresh_panel();
    }

    fn inspect_error(&mut self, message: &str) {
        if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
            inspect.error = Some(message.to_string());
        }
        self.refresh_panel();
    }

    /// The windows the rule picks take what it now says at once: floating, the optimal size,
    /// the opacity.
    fn inspect_apply(&mut self) {
        let ids = self.inspect_matches();
        let Some(rule) = self.inspect_rule().cloned() else { return };
        let mut arrange = Vec::new();
        for id in ids {
            let Some(w) = self.window(id) else { continue };
            let (ws, floating, fullscreen) = (w.workspace, w.floating, w.fullscreen);
            if rule.floating == Some(true) && !floating && !fullscreen {
                self.toggle_floating(id);
            }
            let area = self.workspace_output(ws).and_then(|o| self.output_state(&o)).map(|o| o.work_area).unwrap_or_default();
            if let Some(w) = self.window_mut(id) {
                if let Some(opacity) = rule.opacity {
                    w.opacity = opacity.clamp(crate::config::MIN_OPACITY, 1.0) as f32;
                }
                if let (true, Some([rw, rh]), Some(rect)) = (w.floating, rule.size, w.float_rect) {
                    let size = smithay::utils::Size::from((rw.resolve(area.size.w), rh.resolve(area.size.h)));
                    let center = rect.loc + smithay::utils::Point::from((rect.size.w / 2, rect.size.h / 2));
                    w.float_rect = Some(smithay::utils::Rectangle::new(center - smithay::utils::Point::from((size.w / 2, size.h / 2)), size));
                    arrange.push(ws);
                }
            }
        }
        arrange.dedup();
        for ws in arrange {
            self.arrange_workspace(ws);
        }
        self.queue_redraw_all();
    }

    /// The left side.
    pub fn inspect_tree(&self) -> Node {
        let Some(inspect) = &self.irinmenu.panel.inspect else { return Node::label("") };
        let rule = self.inspect_rule();
        let mut children = Vec::new();
        if let Some(w) = self.window(inspect.window) {
            let size = self.placement(inspect.window).map(|p| p.rect.size).unwrap_or_default();
            let how = if w.fullscreen {
                "fullscreen"
            } else if w.floating {
                "floating"
            } else {
                "tiled"
            };
            let title = if w.title.is_empty() { w.app_id.clone() } else { w.title.clone() };
            children.push(Node::card(Node::column(vec![
                Node::Label { text: title, style: TextStyle::Title, color: None, wrap: true },
                Node::styled(format!("{} · {:.0}×{:.0} · {how}", w.app_id, size.w, size.h), TextStyle::Small),
            ])));
        }

        children.push(Node::styled("Picks windows by", TextStyle::Title));
        children.push(Node::styled("App id (a regex; empty: any)", TextStyle::Small));
        children.push(Node::Input { id: "app-id".into(), placeholder: "any app".into(), secret: false });
        children.push(Node::styled("Title (a regex; empty: any)", TextStyle::Small));
        children.push(Node::Input { id: "title".into(), placeholder: "any title".into(), secret: false });
        let matches = self.inspect_matches().len();
        let line = match &inspect.error {
            Some(error) => error.clone(),
            None => format!(
                "Enter applies. It picks {matches} open window{}, shown on the right.",
                if matches == 1 { "" } else { "s" }
            ),
        };
        children.push(Node::Label {
            text: line,
            style: TextStyle::Small,
            color: inspect.error.as_ref().map(|_| "error".into()),
            wrap: true,
        });
        // Other rules that pick this window too.
        if let Some(w) = self.window(inspect.window) {
            let others: Vec<String> = self
                .config
                .window_rule
                .iter()
                .zip(&self.config.compiled.rules)
                .enumerate()
                .filter(|(_, (raw, compiled))| {
                    compiled.matches(&w.app_id, &w.title)
                        && inspect.rule.as_ref().is_none_or(|r| r.app_id != raw.app_id || r.title != raw.title)
                })
                .map(|(i, (raw, _))| format!("rule {} ({})", i + 1, Selector { app_id: raw.app_id.clone(), title: raw.title.clone() }.describe()))
                .collect();
            if !others.is_empty() {
                children.push(Node::Label {
                    text: format!("Also picks it: {} (the first rule to set something wins)", others.join(", ")),
                    style: TextStyle::Small,
                    color: None,
                    wrap: true,
                });
            }
        }
        children.push(Node::Separator);

        children.push(Node::Toggle {
            id: "float".into(),
            label: Some("Always float".into()),
            value: rule.and_then(|r| r.floating) == Some(true),
            enabled: true,
        });
        children.push(Node::styled("Optimal size (px or %): floating, and its tile's when it tiles", TextStyle::Body));
        children.push(Node::Row {
            gap: Some(Num(8.0)),
            align: Align::Default,
            children: vec![
                Node::Input { id: "width".into(), placeholder: "width".into(), secret: false },
                Node::Input { id: "height".into(), placeholder: "height".into(), secret: false },
            ],
        });
        let current = self.placement(inspect.window).map(|p| p.rect.size).unwrap_or_default();
        children.push(Node::Row {
            gap: Some(Num(8.0)),
            align: Align::Default,
            children: vec![
                button("size-current", &format!("Use the current size ({:.0}×{:.0})", current.w, current.h), Variant::Normal, true),
                button("size-clear", "Clear", Variant::Ghost, rule.is_some_and(|r| r.size.is_some())),
            ],
        });
        let opacity = rule.and_then(|r| r.opacity).unwrap_or(1.0);
        children.push(Node::styled("Opacity while floating and not focused", TextStyle::Body));
        children.push(Node::Slider {
            id: "opacity".into(),
            value: Num::from(((opacity - crate::config::MIN_OPACITY) / (1.0 - crate::config::MIN_OPACITY)) as f32),
            glyph: Some("\u{f0ad3}".into()),
            label: Some(format!("{:.0}%", opacity * 100.0)),
        });
        children.push(Node::Toggle {
            id: "pin".into(),
            label: Some("Keep on every board (pinned)".into()),
            value: rule.and_then(|r| r.pin) == Some(true),
            enabled: true,
        });
        children.push(Node::Separator);
        let saved = match &inspect.rule {
            Some(selector) => format!("Saved in config.toml: [[window_rule]] {}", selector.describe()),
            None => "Not in config.toml yet: the first change writes a new [[window_rule]].".into(),
        };
        children.push(Node::Label { text: saved, style: TextStyle::Small, color: None, wrap: true });
        children.push(Node::Row {
            gap: Some(Num(8.0)),
            align: Align::Default,
            children: vec![
                button("delete", "Delete this rule", Variant::Danger, inspect.rule.is_some()),
                Node::spacer(),
                button("done", "Done", Variant::Primary, true),
            ],
        });
        Node::Column { gap: Some(Num(10.0)), align: Align::Default, children }
    }

    /// What was done on the left side.
    pub fn inspect_event(&mut self, event: UiEvent) {
        let Some(inspect) = &self.irinmenu.panel.inspect else { return };
        let (target, current_rule, current_selector) = (inspect.window, inspect.rule.clone(), inspect.selector.clone());
        match event {
            UiEvent::Submit { id, text } if id == "app-id" || id == "title" => {
                let typed = text.expose().trim().to_string();
                let value = (!typed.is_empty()).then_some(typed.clone());
                let key = if id == "app-id" { "app_id" } else { "title" };
                let mut selector = current_selector.clone();
                if key == "app_id" {
                    selector.app_id = value.clone();
                } else {
                    selector.title = value.clone();
                }
                self.irinmenu.panel.set_draft(&format!("{PAGE}/{id}"), typed);
                if let Some(Err(err)) = value.as_deref().map(Regex::new) {
                    return self.inspect_error(&format!("Not a regex: {err}"));
                }
                if selector.app_id.is_none() && selector.title.is_none() {
                    return self.inspect_error("A rule picks windows by an app id, a title or both.");
                }
                // A rule in the config gets its selector changed; a new one just picks anew.
                if let Some(old) = current_rule.clone() {
                    let select = old.select();
                    let edit = match &value {
                        Some(v) => ConfigEdit::set_where(&RULES, &select, key, EditValue::Str(v.clone())),
                        None => ConfigEdit::unset_where(&RULES, &select, key),
                    };
                    self.edit_config(&[edit]);
                }
                if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
                    if inspect.rule.is_some() {
                        inspect.rule = Some(selector.clone());
                    }
                    inspect.selector = selector;
                    inspect.error = None;
                    inspect.thumbs.clear();
                }
                self.refresh_panel();
            }
            UiEvent::Toggle { id, value } if id == "float" => {
                self.inspect_write(value, |select| {
                    vec![if value {
                        ConfigEdit::set_where(&RULES, select, "floating", EditValue::Bool(true))
                    } else {
                        ConfigEdit::unset_where(&RULES, select, "floating")
                    }]
                });
                self.inspect_apply();
            }
            UiEvent::Toggle { id, value } if id == "pin" => {
                self.inspect_write(value, |select| {
                    vec![if value {
                        ConfigEdit::set_where(&RULES, select, "pin", EditValue::Bool(true))
                    } else {
                        ConfigEdit::unset_where(&RULES, select, "pin")
                    }]
                });
            }
            UiEvent::Submit { id, text } if id == "width" || id == "height" => {
                let typed = text.expose().trim().to_string();
                self.irinmenu.panel.set_draft(&format!("{PAGE}/{id}"), typed.clone());
                let Some(value) = parse_length(&typed) else {
                    return self.inspect_error("A width or height is a number of pixels (50 or more) or a share like 65%.");
                };
                // The other side as the rule has it, else as big as the window is now.
                let current = self.placement(target).map(|p| p.rect.size).unwrap_or_default();
                let size = self.inspect_rule().and_then(|r| r.size);
                let other = |i: usize, now: f64| match size {
                    Some(size) => match size[i] {
                        RuleLength::Px(px) => EditValue::Int(i64::from(px)),
                        RuleLength::Percent(p) => EditValue::Str(format!("{p}%")),
                    },
                    None => EditValue::Int(now.round() as i64),
                };
                let pair = if id == "width" { vec![value, other(1, current.h)] } else { vec![other(0, current.w), value] };
                self.inspect_write(true, |select| vec![ConfigEdit::set_where(&RULES, select, "size", EditValue::Items(pair))]);
                self.inspect_drafts();
                self.inspect_apply();
            }
            UiEvent::Click { id } if id == "size-current" => {
                let Some(size) = self.placement(target).map(|p| p.rect.size) else { return };
                let pair = vec![EditValue::Int(size.w.round() as i64), EditValue::Int(size.h.round() as i64)];
                self.inspect_write(true, |select| vec![ConfigEdit::set_where(&RULES, select, "size", EditValue::Items(pair))]);
                self.inspect_drafts();
            }
            UiEvent::Click { id } if id == "size-clear" => {
                self.inspect_write(false, |select| vec![ConfigEdit::unset_where(&RULES, select, "size")]);
                self.inspect_drafts();
            }
            UiEvent::Slide { id, value, done: true } if id == "opacity" => {
                let min = crate::config::MIN_OPACITY;
                let opacity = ((min + f64::from(value) * (1.0 - min)) * 20.0).round() / 20.0;
                self.inspect_write(opacity < 1.0, |select| {
                    vec![if opacity < 1.0 {
                        ConfigEdit::set_where(&RULES, select, "opacity", EditValue::Float(opacity))
                    } else {
                        ConfigEdit::unset_where(&RULES, select, "opacity")
                    }]
                });
                // Every window it picks, whole again or at the new opacity.
                for id in self.inspect_matches() {
                    if let Some(w) = self.window_mut(id) {
                        w.opacity = opacity as f32;
                    }
                }
                self.queue_redraw_all();
            }
            UiEvent::Click { id } if id == "delete" => {
                let Some(rule) = current_rule.clone() else { return };
                self.edit_config(&[ConfigEdit::remove_where(&RULES, &rule.select())]);
                if let Some(inspect) = self.irinmenu.panel.inspect.as_mut() {
                    inspect.rule = None;
                }
                self.inspect_drafts();
                self.refresh_panel();
            }
            UiEvent::Click { id } if id == "done" => self.close_panel(),
            _ => {}
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_pick_windows() {
        let foo = Selector { app_id: Some("^foo$".into()), title: None };
        assert!(foo.matches("foo", "anything") && !foo.matches("foobar", "x"));
        let both = Selector { app_id: Some("^foo$".into()), title: Some("Settings".into()) };
        assert!(both.matches("foo", "App Settings") && !both.matches("foo", "Main"));
        assert!(!Selector::default().matches("foo", "x"), "a rule with nothing to pick by picks nothing");
        assert!(!Selector { app_id: Some("(".into()), title: None }.matches("(", "x"), "a broken regex picks nothing");
        assert_eq!(both.describe(), "app_id = \"^foo$\", title = \"Settings\"");
    }

    #[test]
    fn lengths_as_typed() {
        assert_eq!(parse_length("900"), Some(EditValue::Int(900)));
        assert_eq!(parse_length(" 65% "), Some(EditValue::Str("65%".into())));
        assert_eq!(parse_length("20"), None, "too small to be a window");
        assert_eq!(parse_length("120%"), None);
        assert_eq!(length_text(RuleLength::Percent(65.0)), "65%");
        assert_eq!(length_text(RuleLength::Px(900)), "900");
    }

    #[test]
    fn previews_fill_their_area() {
        let area = Rect::new((0.0, 0.0).into(), (1000.0, 800.0).into());
        let one = preview_grid(area, &[(WindowId(1), (1600.0, 1000.0))]);
        assert_eq!(one.len(), 1);
        assert!((one[0].1.size.w - 1000.0).abs() < 1.0 || one[0].1.size.h <= 800.0 - LABEL_H + 0.5, "as big as fits: {:?}", one[0].1);
        let small = preview_grid(area, &[(WindowId(1), (300.0, 200.0))]);
        assert_eq!(small[0].1.size.w, 300.0, "never bigger than the window");
        let three = preview_grid(area, &[(WindowId(1), (800.0, 600.0)), (WindowId(2), (800.0, 600.0)), (WindowId(3), (800.0, 600.0))]);
        assert_eq!(three.len(), 3);
        for (_, r) in &three {
            assert!(r.loc.x >= 0.0 && r.loc.x + r.size.w <= 1000.5 && r.loc.y >= 0.0 && r.loc.y + r.size.h <= 800.5, "{r:?}");
        }
        assert!(three.windows(2).all(|p| p[0].1.loc != p[1].1.loc), "each in its own cell");
    }
}
