//! leblaunch: type to search the installed applications, pick one with the arrows or the mouse.

use std::collections::HashMap;
use std::path::PathBuf;

use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use serde::{Deserialize, Serialize};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle};

use super::apps::{App, AppIndex};
use super::{layout_size, rounded_rect, set_color, text_layout};
use crate::config::{Color, UiConfig};
use crate::theme::Colors;
use crate::layout::tiling::Rect;
use crate::state::Lebedia;
use crate::wm::output_geometry;

/// Rows shown at once.
pub const ROWS: usize = 8;
const ROW_H: f64 = 46.0;
const SEARCH_H: f64 = 52.0;
const PAD: f64 = 10.0;
const ICON: f64 = 32.0;
const ICON_SEARCH: &str = "\u{f0349}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherKey {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    Accept,
    Close,
    Backspace,
    DeleteWord,
    Clear,
    Char(char),
}

impl LauncherKey {
    pub fn repeats(self) -> bool {
        !matches!(self, LauncherKey::Accept | LauncherKey::Close)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LauncherCmd {
    Toggle,
    Open,
    Close,
    /// Appends text to the query (scripting and tests).
    Type(String),
    Key(LauncherKey),
}

#[derive(Default)]
pub struct Launcher {
    /// Where it is open, if it is.
    pub output: Option<Output>,
    query: String,
    /// Indices into the app index, best first.
    results: Vec<usize>,
    selected: usize,
    scroll: usize,
    hover: Option<usize>,
    index: AppIndex,
    usage: Option<HashMap<String, u32>>,
    buffer: crate::ui::UiBuffer,
    /// Scrolling not yet turned into whole rows.
    scroll_acc: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsageFile {
    #[serde(default)]
    launches: HashMap<String, u32>,
}

fn usage_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"))
        .join("lebedia/launcher.toml")
}

/// Ranks apps for `query`: fuzzy matches on the name, generic name, keywords and program name,
/// where a field starting with the query (or a word in it) beats a substring match, which
/// beats scattered letters, and the name counts a little more. Ties go to the more often
/// launched app.
pub fn rank(apps: &[App], query: &str, usage: &HashMap<String, u32>) -> Vec<usize> {
    let query = query.trim();
    let uses = |app: &App| usage.get(&app.id).copied().unwrap_or(0);
    let mut scored: Vec<(i64, u32, usize)> = if query.is_empty() {
        apps.iter().enumerate().map(|(i, app)| (0, uses(app), i)).collect()
    } else {
        let matcher = SkimMatcherV2::default().ignore_case();
        let lower = query.to_lowercase();
        // Name, generic name, program name, keywords: in that order of weight.
        let field = |text: &str, weight: i64| -> Option<i64> {
            let score = matcher.fuzzy_match(text, query)?;
            let text = text.to_lowercase();
            let bonus = if text.starts_with(&lower) {
                400
            } else if text.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&lower)) {
                300
            } else if text.contains(&lower) {
                150
            } else {
                0
            };
            Some(score + bonus + weight + if weight >= 50 { score / 2 } else { 0 })
        };
        apps.iter()
            .enumerate()
            .filter_map(|(i, app)| {
                let best = std::iter::once(field(&app.name, 50))
                    .chain(app.generic_name.as_deref().map(|g| field(g, 30)))
                    .chain(std::iter::once(field(app.binary(), 10)))
                    .chain(app.keywords.iter().map(|k| field(k, 0)))
                    .flatten()
                    .max()?;
                Some((best, uses(app), i))
            })
            .collect()
    };
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| apps[a.2].name.to_lowercase().cmp(&apps[b.2].name.to_lowercase()))
    });
    scored.into_iter().map(|(_, _, i)| i).collect()
}

impl Lebedia {
    pub fn launcher_cmd(&mut self, cmd: LauncherCmd) {
        match cmd {
            LauncherCmd::Toggle if self.launcher.output.is_some() => self.close_launcher(),
            LauncherCmd::Toggle | LauncherCmd::Open => {
                let output = self.active_output();
                self.open_launcher(output);
            }
            LauncherCmd::Close => self.close_launcher(),
            LauncherCmd::Type(text) => {
                if self.launcher.output.is_some() {
                    self.launcher.query.push_str(&text);
                    self.update_launcher_results();
                }
            }
            LauncherCmd::Key(key) => self.launcher_key(key),
        }
    }

    pub fn open_launcher(&mut self, output: Option<Output>) {
        let Some(output) = output else { return };
        if self.is_locked() {
            return;
        }
        if let Some(old) = self.launcher.output.replace(output.clone()) {
            self.queue_redraw(&old);
        }
        if self.launcher.usage.is_none() {
            let usage = std::fs::read_to_string(usage_path())
                .ok()
                .and_then(|text| toml::from_str::<UsageFile>(&text).ok())
                .unwrap_or_default();
            self.launcher.usage = Some(usage.launches);
        }
        self.launcher.index.refresh();
        self.launcher.query.clear();
        self.launcher.hover = None;
        self.update_launcher_results();
    }

    pub fn close_launcher(&mut self) {
        if let Some(output) = self.launcher.output.take() {
            self.queue_redraw(&output);
        }
    }

    fn update_launcher_results(&mut self) {
        let usage = self.launcher.usage.clone().unwrap_or_default();
        self.launcher.results = rank(&self.launcher.index.apps, &self.launcher.query, &usage);
        self.launcher.selected = 0;
        self.launcher.scroll = 0;
        self.redraw_launcher();
    }

    fn redraw_launcher(&mut self) {
        if let Some(output) = self.launcher.output.clone() {
            self.queue_redraw(&output);
        }
    }

    pub fn launcher_icons_changed(&mut self) {
        self.redraw_launcher();
    }

    fn launcher_key(&mut self, key: LauncherKey) {
        let l = &mut self.launcher;
        if l.output.is_none() {
            return;
        }
        let n = l.results.len();
        let last = n.saturating_sub(1);
        match key {
            LauncherKey::Up => l.selected = if l.selected == 0 { last } else { l.selected - 1 },
            LauncherKey::Down => l.selected = if l.selected >= last { 0 } else { l.selected + 1 },
            LauncherKey::PageUp => l.selected = l.selected.saturating_sub(ROWS),
            LauncherKey::PageDown => l.selected = (l.selected + ROWS).min(last),
            LauncherKey::First => l.selected = 0,
            LauncherKey::Last => l.selected = last,
            LauncherKey::Accept => {
                if let Some(&app) = l.results.get(l.selected) {
                    self.launch_app(app);
                }
                return;
            }
            LauncherKey::Close => {
                self.close_launcher();
                return;
            }
            LauncherKey::Backspace | LauncherKey::DeleteWord | LauncherKey::Clear | LauncherKey::Char(_) => {
                match key {
                    LauncherKey::Backspace => {
                        l.query.pop();
                    }
                    LauncherKey::DeleteWord => {
                        let trimmed = l.query.trim_end().len();
                        l.query.truncate(trimmed);
                        let cut = l.query.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                        l.query.truncate(cut);
                    }
                    LauncherKey::Clear => l.query.clear(),
                    LauncherKey::Char(c) => l.query.push(c),
                    _ => unreachable!(),
                }
                self.update_launcher_results();
                return;
            }
        }
        l.hover = None;
        l.keep_selection_visible();
        self.redraw_launcher();
    }

    /// Starts an app from the index, counts the launch and closes the launcher.
    fn launch_app(&mut self, index: usize) {
        let Some(app) = self.launcher.index.apps.get(index).cloned() else { return };
        let command = if app.terminal {
            format!("{} -e {}", self.config.general.terminal, app.exec)
        } else {
            app.exec.clone()
        };
        tracing::info!("launching {} ({command})", app.id);
        crate::spawn::spawn_shell(self, &command);
        let usage = self.launcher.usage.get_or_insert_with(HashMap::new);
        *usage.entry(app.id.clone()).or_insert(0) += 1;
        let file = UsageFile { launches: usage.clone() };
        let path = usage_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = toml::to_string(&file)
            && let Err(err) = std::fs::write(&path, text)
        {
            tracing::warn!("couldn't save launch counts: {err}");
        }
        self.close_launcher();
    }

    /// The panel's rectangle (global logical) on `output`, if the launcher is open there.
    pub fn launcher_rect(&self, output: &Output) -> Option<Rect> {
        if self.launcher.output.as_ref() != Some(output) {
            return None;
        }
        let geo = output_geometry(output).to_f64();
        let w = 620.0f64.min(geo.size.w - 40.0);
        let rows = self.launcher.results.len().clamp(1, ROWS);
        let h = PAD + SEARCH_H + PAD / 2.0 + rows as f64 * ROW_H + PAD;
        Some(Rectangle::new(
            (geo.loc.x + (geo.size.w - w) / 2.0, geo.loc.y + geo.size.h * 0.2).into(),
            (w, h).into(),
        ))
    }

    /// `Some` inside the panel, with the result under `pos` if any.
    pub fn launcher_hit(&self, pos: Point<f64, Logical>) -> Option<Option<usize>> {
        let output = self.launcher.output.as_ref()?;
        let rect = self.launcher_rect(output)?;
        if !rect.contains(pos) {
            return None;
        }
        let top = rect.loc.y + PAD + SEARCH_H + PAD / 2.0;
        if pos.y < top || pos.x < rect.loc.x + PAD || pos.x > rect.loc.x + rect.size.w - PAD {
            return Some(None);
        }
        let row = ((pos.y - top) / ROW_H) as usize;
        let index = self.launcher.scroll + row;
        Some((row < ROWS && index < self.launcher.results.len()).then_some(index))
    }

    pub fn launcher_hover(&mut self, pos: Point<f64, Logical>) {
        let hover = self.launcher_hit(pos).flatten();
        if hover != self.launcher.hover {
            self.launcher.hover = hover;
            self.redraw_launcher();
        }
    }

    pub fn launcher_click(&mut self, pos: Point<f64, Logical>) {
        match self.launcher_hit(pos) {
            Some(Some(index)) => {
                if let Some(&app) = self.launcher.results.get(index) {
                    self.launch_app(app);
                }
            }
            Some(None) => (),
            None => self.close_launcher(),
        }
    }

    /// Scrolls by a wheel or touchpad amount (15 per wheel notch).
    pub fn launcher_axis(&mut self, amount: f64) {
        self.launcher.scroll_acc += amount;
        let rows = (self.launcher.scroll_acc / 15.0).trunc();
        if rows != 0.0 {
            self.launcher.scroll_acc -= rows * 15.0;
            self.launcher_scroll(rows as i32);
        }
    }

    pub fn launcher_scroll(&mut self, rows: i32) {
        let l = &mut self.launcher;
        let max = l.results.len().saturating_sub(ROWS);
        let scroll = (l.scroll as i64 + i64::from(rows)).clamp(0, max as i64) as usize;
        if scroll != l.scroll {
            l.scroll = scroll;
            l.selected = l.selected.clamp(scroll, scroll + ROWS - 1);
            l.hover = None;
            self.redraw_launcher();
        }
    }

    /// The panel as an element, if open on `output`.
    pub fn launcher_element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scale: f64,
    ) -> Option<crate::ui::UiElement> {
        let rect = self.launcher_rect(output)?;
        let output_loc = output_geometry(output).loc.to_f64();
        let geometry: Rectangle<i32, Physical> =
            Rectangle::new(rect.loc - output_loc, rect.size).to_physical_precise_round(scale);
        let icon_px = (ICON * scale).round() as u32;
        let theme = self.config.ui.icon_theme.clone();
        let l = &self.launcher;
        let visible: Vec<usize> = l.results.iter().skip(l.scroll).take(ROWS).copied().collect();
        let rows: Vec<Row> = visible
            .iter()
            .map(|&i| {
                let app = &l.index.apps[i];
                Row {
                    name: app.name.clone(),
                    detail: app.generic_name.clone().or_else(|| app.comment.clone()).unwrap_or_default(),
                    icon_name: app.icon.clone(),
                    icon: None,
                }
            })
            .collect();
        let mut rows = rows;
        for row in &mut rows {
            if let Some(name) = &row.icon_name {
                row.icon = self.icons.get(name, icon_px, &theme).cloned();
            }
        }
        let l = &self.launcher;
        let view = View {
            query: l.query.clone(),
            selected: l.selected.checked_sub(l.scroll).filter(|s| *s < ROWS),
            hover: l.hover.and_then(|h| h.checked_sub(l.scroll)),
            empty_text: if l.index.apps.is_empty() { "No applications found" } else { "No matches" },
        };
        let ui = &self.config.ui;
        let colors = &self.theme.colors;
        let key = crate::ui::key_of((
            geometry.size.w,
            geometry.size.h,
            scale.to_bits(),
            &view.query,
            &visible,
            view.selected,
            view.hover,
            self.icons.generation,
            self.theme.generation,
            crate::ui::style_key(ui),
        ));
        self.launcher.buffer.update(renderer, key, geometry.size, |cr| {
            draw(cr, scale, (rect.size.w, rect.size.h), &view, &rows, ui, colors);
        });
        self.launcher.buffer.element(geometry.loc, 1.0)
    }
}

impl Launcher {
    fn keep_selection_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + ROWS {
            self.scroll = self.selected + 1 - ROWS;
        }
    }
}

struct Row {
    name: String,
    detail: String,
    icon_name: Option<String>,
    icon: Option<cairo::ImageSurface>,
}

struct View {
    query: String,
    /// Visible row indices.
    selected: Option<usize>,
    hover: Option<usize>,
    empty_text: &'static str,
}

fn draw(cr: &cairo::Context, scale: f64, (w, h): (f64, f64), view: &View, rows: &[Row], ui: &UiConfig, c: &Colors) {
    cr.scale(scale, scale);
    let mut bg = c.bg;
    bg.0[3] = bg.0[3].max(0.96);
    rounded_rect(cr, 0.0, 0.0, w, h, [ui.radius; 4]);
    set_color(cr, bg);
    let _ = cr.fill_preserve();
    set_color(cr, c.highlight);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let font = pango::FontDescription::from_string(&ui.font);
    let base = f64::from(font.size()) / f64::from(pango::SCALE);
    let family = font.family().map(|f| f.to_string()).unwrap_or_else(|| "Sans".into());
    let query_font = format!("{family} {}", (base * 1.35).round());
    let small_font = format!("{family} {}", (base * 0.9).round());

    // The search field: icon, query with caret, or the placeholder.
    let mid = PAD + SEARCH_H / 2.0;
    let mut icon_font = pango::FontDescription::from_string(&ui.icon_font);
    icon_font.set_size(icon_font.size() * 3 / 2);
    let icon = text_layout(cr, &icon_font.to_string(), ICON_SEARCH, None);
    let (iw, ih) = layout_size(&icon);
    cr.move_to(PAD + 8.0 + (24.0 - iw) / 2.0, mid - ih / 2.0);
    set_color(cr, c.dim);
    pangocairo::functions::show_layout(cr, &icon);
    let text_x = PAD + 42.0;
    let empty = view.query.is_empty();
    let shown = if empty { "Search applications" } else { view.query.as_str() };
    let layout = text_layout(cr, &query_font, shown, Some(w - text_x - PAD * 2.0));
    let (tw, th) = layout_size(&layout);
    // The caret sits at the start; the placeholder starts just after it.
    cr.move_to(if empty { text_x + 5.0 } else { text_x }, mid - th / 2.0);
    set_color(cr, if empty { c.dim } else { c.fg });
    pangocairo::functions::show_layout(cr, &layout);
    let caret_x = if empty { text_x } else { (text_x + tw + 1.0).min(w - PAD * 2.0) };
    cr.rectangle(caret_x, mid - th * 0.42, 2.0, th * 0.84);
    set_color(cr, c.accent);
    let _ = cr.fill();

    let top = PAD + SEARCH_H;
    cr.rectangle(PAD, top, w - 2.0 * PAD, 1.0);
    set_color(cr, c.highlight);
    let _ = cr.fill();
    let top = top + PAD / 2.0;

    if rows.is_empty() {
        let layout = text_layout(cr, &ui.font, view.empty_text, None);
        let (tw, th) = layout_size(&layout);
        cr.move_to((w - tw) / 2.0, top + (ROW_H - th) / 2.0);
        set_color(cr, c.dim);
        pangocairo::functions::show_layout(cr, &layout);
        return;
    }
    for (i, row) in rows.iter().enumerate() {
        let y = top + i as f64 * ROW_H;
        let highlight = if view.selected == Some(i) {
            Some(Color([c.accent.0[0], c.accent.0[1], c.accent.0[2], 0.24]))
        } else if view.hover == Some(i) {
            Some(c.highlight)
        } else {
            None
        };
        if let Some(color) = highlight {
            rounded_rect(cr, PAD, y + 2.0, w - 2.0 * PAD, ROW_H - 4.0, [8.0; 4]);
            set_color(cr, color);
            let _ = cr.fill();
        }
        let icon_y = y + (ROW_H - ICON) / 2.0;
        match &row.icon {
            Some(surface) => {
                // The icon is rendered at physical size: draw it unscaled.
                let _ = cr.save();
                cr.scale(1.0 / scale, 1.0 / scale);
                let _ = cr.set_source_surface(surface, ((PAD + 10.0) * scale).round(), (icon_y * scale).round());
                let _ = cr.paint();
                let _ = cr.restore();
            }
            None => {
                rounded_rect(cr, PAD + 10.0, icon_y, ICON, ICON, [8.0; 4]);
                set_color(cr, c.highlight);
                let _ = cr.fill();
            }
        }
        let x = PAD + 10.0 + ICON + 12.0;
        let avail = w - x - PAD * 2.0;
        let name = text_layout(cr, &ui.font, &row.name, Some(avail));
        let (_, nh) = layout_size(&name);
        if row.detail.is_empty() {
            cr.move_to(x, y + (ROW_H - nh) / 2.0);
            set_color(cr, c.fg);
            pangocairo::functions::show_layout(cr, &name);
        } else {
            let detail = text_layout(cr, &small_font, &row.detail, Some(avail));
            let (_, dh) = layout_size(&detail);
            let block = nh + dh;
            cr.move_to(x, y + (ROW_H - block) / 2.0);
            set_color(cr, c.fg);
            pangocairo::functions::show_layout(cr, &name);
            cr.move_to(x, y + (ROW_H - block) / 2.0 + nh);
            set_color(cr, c.dim);
            pangocairo::functions::show_layout(cr, &detail);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, generic: Option<&str>, exec: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            generic_name: generic.map(Into::into),
            comment: None,
            keywords: Vec::new(),
            exec: exec.into(),
            icon: None,
            terminal: false,
        }
    }

    fn names(apps: &[App], order: &[usize]) -> Vec<String> {
        order.iter().map(|&i| apps[i].name.clone()).collect()
    }

    #[test]
    fn ranking() {
        let apps = vec![
            app("a", "Firefox", Some("Web Browser"), "firefox"),
            app("b", "Files", Some("File Manager"), "dolphin"),
            app("c", "Visual Studio Code", Some("Text Editor"), "code"),
            app("d", "Fish", None, "fish"),
            app("e", "Telegram", Some("New era of messaging"), "telegram-desktop"),
            app("f", "Alacritty", Some("Terminal"), "alacritty"),
            App { keywords: vec!["text".into(), "terminal".into()], ..app("g", "Micro", Some("Text Editor"), "micro") },
        ];
        let usage = HashMap::new();
        // Empty query: everything, alphabetically without usage.
        assert_eq!(
            names(&apps, &rank(&apps, "", &usage)),
            ["Alacritty", "Files", "Firefox", "Fish", "Micro", "Telegram", "Visual Studio Code"]
        );
        // A generic name starting with the query beats a keyword, which beats scattered letters.
        assert_eq!(names(&apps, &rank(&apps, "term", &usage))[..3], ["Alacritty", "Micro", "Telegram"]);
        // Prefix matches on the name rank first.
        assert_eq!(names(&apps, &rank(&apps, "fir", &usage))[0], "Firefox");
        // Generic names and program names match too.
        assert_eq!(names(&apps, &rank(&apps, "browser", &usage)), ["Firefox"]);
        assert_eq!(names(&apps, &rank(&apps, "code", &usage))[0], "Visual Studio Code");
        assert!(rank(&apps, "zzz", &usage).is_empty());
        // Launch counts break ties.
        let usage = HashMap::from([("d".to_string(), 5)]);
        assert_eq!(names(&apps, &rank(&apps, "", &usage))[0], "Fish");
    }
}
