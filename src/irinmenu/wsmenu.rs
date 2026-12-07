//! The workspace menu: resting the pointer on the workspace number in the menu island (or
//! tapping it) opens a list under it of the workspaces with windows on them, and the one shown;
//! a click goes to one. Leaving both the number and the list closes it a moment later.

use std::time::{Duration, Instant};

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Physical, Point, Rectangle};

use crate::layout::tiling::Rect;
use crate::state::Irin;
use crate::ui::node::text::{Fonts, layout_on};
use crate::ui::{UiElement, key_of, layout_size, rounded_rect, set_color};
use crate::wm::{WorkspaceId, WorkspaceKind, output_geometry};

const ROW_H: f64 = 36.0;
const PAD: f64 = 6.0;
const WIDTH: f64 = 248.0;
/// The number's box, and the apps' icons after it.
const BOX: f64 = 26.0;
const ICON: f64 = 20.0;
const ICON_STEP: f64 = 25.0;
const MAX_ICONS: usize = 5;
/// Between the number in the island and the list.
const GAP: f64 = 2.0;
/// How long the pointer rests on the number before the list opens, and how long it may be off
/// both before the list closes.
const OPEN_AFTER: Duration = Duration::from_millis(120);
const CLOSE_AFTER: Duration = Duration::from_millis(300);

/// The open list.
#[derive(Debug, Clone, PartialEq)]
pub struct WsMenu {
    pub output: String,
    /// The number it hangs from (global logical): where the pointer rested or clicked, even
    /// once the card is drawn differently (the compact island grows into the full card).
    pub anchor: Rect,
    /// The workspace under the pointer.
    pub selected: Option<WorkspaceId>,
    /// Since when the pointer has been off both the number and the list.
    pub left_at: Option<Instant>,
}

/// A workspace as the list shows it.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct WsRow {
    pub ws: WorkspaceId,
    /// Its number, or a special workspace's label.
    pub label: String,
    pub special: bool,
    /// The one the output shows.
    pub current: bool,
    /// Its windows' apps, each once, by icon name (or app id), in the order they came.
    pub apps: Vec<String>,
    pub windows: usize,
    /// The output it's on, when that's another one.
    pub elsewhere: Option<String>,
}

/// Numbered workspaces by number, then special ones by name.
fn sort_key(kind: &WorkspaceKind) -> (u8, u32, String) {
    match kind {
        WorkspaceKind::Regular(n) => (0, *n, String::new()),
        WorkspaceKind::Special(name) => (1, 0, name.clone()),
    }
}

impl Irin {
    fn output_named(&self, name: &str) -> Option<Output> {
        self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == name)
    }

    /// What the list on `output` shows: every workspace with a window, and the ones the output
    /// shows (the regular one too while a special one is up over it).
    pub fn ws_menu_rows(&self, output: &Output) -> Vec<WsRow> {
        let Some(os) = self.output_state(output) else { return Vec::new() };
        let shown = os.special.unwrap_or(os.workspace);
        let many_outputs = self.outputs.len() > 1;
        let mut rows: Vec<((u8, u32, String), WsRow)> = Vec::new();
        for ws in &self.workspaces {
            let windows: Vec<_> = self.windows.iter().filter(|w| w.workspace == ws.id).collect();
            if windows.is_empty() && ws.id != shown && ws.id != os.workspace {
                continue;
            }
            let mut apps: Vec<String> = Vec::new();
            for w in windows.iter().filter(|w| !w.app_id.is_empty()) {
                let app = self.launcher.index.find(&w.app_id).and_then(|a| a.icon.clone()).unwrap_or_else(|| w.app_id.to_lowercase());
                if !apps.contains(&app) {
                    apps.push(app);
                }
            }
            let (label, special) = match &ws.kind {
                WorkspaceKind::Regular(n) => (n.to_string(), false),
                WorkspaceKind::Special(name) => (self.config.special_label(name), true),
            };
            let elsewhere = (many_outputs && !special)
                .then(|| ws.output.as_ref().filter(|o| *o != output).map(|o| o.name()))
                .flatten();
            let row = WsRow { ws: ws.id, label, special, current: ws.id == shown, apps, windows: windows.len(), elsewhere };
            rows.push((sort_key(&ws.kind), row));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Where the workspace number is on `output`'s card (global logical), as last drawn.
    fn ws_number_rect(&self, output: &str) -> Option<Rect> {
        let (origin, layout) = self.irinmenu.layouts.get(output)?;
        let (b, _) = layout.widgets.iter().find(|(_, id)| id == "workspace")?;
        Some(Rectangle::new((origin.x + b.x, origin.y + b.y).into(), (b.w, b.h).into()))
    }

    /// Where the list goes: under the number, centred on it, kept on the output.
    fn ws_menu_rect(&self, menu: &WsMenu, rows: usize) -> Option<Rect> {
        let output = self.output_named(&menu.output)?;
        let number = menu.anchor;
        let geo = output_geometry(&output).to_f64();
        let x = (number.loc.x + number.size.w / 2.0 - WIDTH / 2.0).min(geo.loc.x + geo.size.w - WIDTH - 8.0).max(geo.loc.x + 8.0);
        let y = number.loc.y + number.size.h + GAP;
        Some(Rectangle::new((x, y).into(), (WIDTH, rows.max(1) as f64 * ROW_H + 2.0 * PAD).into()))
    }

    /// The open list's rows and where it is.
    fn ws_menu_shown(&self) -> Option<(WsMenu, Vec<WsRow>, Rect)> {
        let menu = self.irinmenu.ws_menu.clone()?;
        let rows = self.ws_menu_rows(&self.output_named(&menu.output)?);
        let rect = self.ws_menu_rect(&menu, rows.len())?;
        Some((menu, rows, rect))
    }

    fn ws_row_at(rows: &[WsRow], rect: Rect, pos: Point<f64, Logical>) -> Option<WorkspaceId> {
        if !rect.contains(pos) {
            return None;
        }
        let index = ((pos.y - rect.loc.y - PAD) / ROW_H).floor();
        (index >= 0.0).then(|| rows.get(index as usize).map(|r| r.ws)).flatten()
    }

    pub fn ws_menu_open(&self) -> bool {
        self.irinmenu.ws_menu.is_some()
    }

    /// Whether `pos` is on the open list.
    pub fn ws_menu_contains(&self, pos: Point<f64, Logical>) -> bool {
        self.ws_menu_shown().is_some_and(|(_, _, rect)| rect.contains(pos))
    }

    /// Something else takes over (the hub, the launcher, Alt+Tab, a tray menu, the lock).
    fn ws_menu_blocked(&self) -> bool {
        self.irinmenu.panel.is_open() || self.launcher.output.is_some() || self.tray_menu_open() || self.overlay_open() || self.is_locked()
    }

    /// Opens the list on `output` under `anchor`, the number as the pointer found it (the
    /// number as drawn now without one).
    pub fn open_ws_menu(&mut self, output: &str, anchor: Option<Rect>) {
        if self.ws_menu_blocked() {
            return;
        }
        let Some(anchor) = anchor.or_else(|| self.ws_number_rect(output)) else { return };
        // The apps' icons come from their desktop entries.
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        self.irinmenu.ws_hover = None;
        self.irinmenu.ws_menu = Some(WsMenu { output: output.to_string(), anchor, selected: None, left_at: None });
        if let Some(output) = self.output_named(output) {
            self.queue_redraw(&output);
        }
    }

    pub fn close_ws_menu(&mut self) {
        let Some(menu) = self.irinmenu.ws_menu.take() else { return };
        // The fold-out it kept open folds away unless the pointer is on the island.
        if self.irinmenu.hover.as_ref().is_none_or(|h| h.output != menu.output) {
            self.fold(&menu.output, false, true);
        }
        if let Some(output) = self.output_named(&menu.output) {
            self.queue_redraw(&output);
        }
    }

    /// The pointer moved to `pos`: resting on a workspace number opens its list; on the list it
    /// picks the row under it; off both the number and the list, the list closes a moment later.
    pub(super) fn ws_menu_motion(&mut self, pos: Point<f64, Logical>) {
        if self.ws_menu_blocked() {
            self.irinmenu.ws_hover = None;
            self.close_ws_menu();
            return;
        }
        // On a number: the one drawn now, or the spot a rest began on (a compact island grows
        // into the full card under the pointer, and its number moves away).
        let on_number = self
            .output_under(pos)
            .filter(|o| self.menu_visible(o))
            .map(|o| o.name())
            .and_then(|name| {
                let resting = self.irinmenu.ws_hover.as_ref().filter(|(o, _, at)| *o == name && at.contains(pos)).map(|(_, _, at)| *at);
                resting.or_else(|| self.ws_number_rect(&name).filter(|r| r.contains(pos))).map(|at| (name, at))
            });
        if let Some((menu, rows, rect)) = self.ws_menu_shown() {
            let selected = Self::ws_row_at(&rows, rect, pos);
            let inside = rect.contains(pos)
                || menu.anchor.contains(pos)
                || on_number.as_ref().is_some_and(|(o, _)| *o == menu.output);
            let mut redraw = false;
            if let Some(open) = self.irinmenu.ws_menu.as_mut() {
                redraw = open.selected != selected;
                open.selected = selected;
                match (inside, open.left_at) {
                    (true, _) => open.left_at = None,
                    (false, Some(_)) => {}
                    (false, None) => {
                        open.left_at = Some(Instant::now());
                        let _ = self.loop_handle.insert_source(Timer::from_duration(CLOSE_AFTER), |_, _, state| {
                            let lb = &mut state.irin;
                            if lb.irinmenu.ws_menu.as_ref().and_then(|m| m.left_at).is_some_and(|t| t.elapsed() >= CLOSE_AFTER) {
                                lb.close_ws_menu();
                            }
                            TimeoutAction::Drop
                        });
                    }
                }
            }
            if redraw && let Some(output) = self.output_named(&menu.output) {
                self.queue_redraw(&output);
            }
        }
        match on_number {
            Some((output, at)) if self.irinmenu.ws_menu.as_ref().is_none_or(|m| m.output != output) => {
                if self.irinmenu.ws_hover.as_ref().is_some_and(|(o, _, _)| *o == output) {
                    return;
                }
                self.irinmenu.ws_hover = Some((output, Instant::now(), at));
                let _ = self.loop_handle.insert_source(Timer::from_duration(OPEN_AFTER), |_, _, state| {
                    let lb = &mut state.irin;
                    if let Some((output, since, at)) = lb.irinmenu.ws_hover.clone()
                        && since.elapsed() >= OPEN_AFTER
                    {
                        lb.open_ws_menu(&output, Some(at));
                    }
                    TimeoutAction::Drop
                });
            }
            Some(_) => {}
            None => self.irinmenu.ws_hover = None,
        }
    }

    /// A click while the list is open. On a workspace it goes there; elsewhere on the list it
    /// does nothing. Off the list, the list closes and false says the click goes on.
    pub fn ws_menu_click(&mut self, pos: Point<f64, Logical>) -> bool {
        let Some((menu, rows, rect)) = self.ws_menu_shown() else {
            self.close_ws_menu();
            return false;
        };
        if !rect.contains(pos) {
            self.close_ws_menu();
            return false;
        }
        if let Some(ws) = Self::ws_row_at(&rows, rect, pos) {
            self.close_ws_menu();
            if let Some(output) = self.output_named(&menu.output) {
                self.go_to_workspace_from_menu(&output, ws);
            }
        }
        true
    }

    /// Shows `ws` as the list on `output` picked it: a special workspace comes up over the one
    /// shown; a numbered one comes up without the special one over it.
    fn go_to_workspace_from_menu(&mut self, output: &Output, ws: WorkspaceId) {
        let Some(kind) = self.workspace(ws).map(|w| w.kind.clone()) else { return };
        // Special workspaces come and go on the focused output.
        self.focused_output = Some(output.clone());
        let special = self.output_state(output).and_then(|o| o.special);
        match kind {
            WorkspaceKind::Special(name) => {
                if special != Some(ws) {
                    self.toggle_special(&name);
                }
            }
            WorkspaceKind::Regular(_) => {
                if let Some(WorkspaceKind::Special(name)) = special.and_then(|s| self.workspace(s)).map(|w| w.kind.clone()) {
                    self.toggle_special(&name);
                }
                self.switch_to_workspace(ws);
            }
        }
        self.queue_redraw(output);
    }

    /// The open list on `output`, drawn.
    pub fn ws_menu_element(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64) -> Option<UiElement> {
        if self.ws_menu_blocked() {
            return None;
        }
        let (menu, rows, rect) = self.ws_menu_shown().filter(|(m, _, _)| m.output == output.name())?;
        let output_loc = output_geometry(output).loc.to_f64();
        let geometry: Rectangle<i32, Physical> = Rectangle::new(rect.loc - output_loc, rect.size).to_physical_precise_round(scale);
        let colors = self.theme.colors;
        let ui = self.config.ui.clone();
        let icon_px = (ICON * scale).round().max(1.0) as u32;
        let theme = self.config.ui.icon_theme.clone();
        let icons: Vec<Vec<Option<cairo::ImageSurface>>> = rows
            .iter()
            .map(|row| row.apps.iter().take(MAX_ICONS).map(|name| self.icons.get(name, icon_px, &theme).cloned()).collect())
            .collect();
        // Icons arrive from their loader a moment later: their generation redraws it then.
        let key = key_of(((geometry.size.w, geometry.size.h, scale.to_bits()), &rows, menu.selected, self.theme.generation, self.icons.generation));
        let buffer = self.ws_menu_buffers.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            let fonts = Fonts::new(&ui);
            rounded_rect(cr, 0.0, 0.0, rect.size.w, rect.size.h, [ui.radius; 4]);
            set_color(cr, colors.bg.with_alpha(colors.bg.0[3].max(0.96)));
            let _ = cr.fill_preserve();
            set_color(cr, colors.highlight);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            let mut y = PAD;
            for (row, icons) in rows.iter().zip(&icons) {
                if menu.selected == Some(row.ws) {
                    rounded_rect(cr, 4.0, y, rect.size.w - 8.0, ROW_H, [8.0; 4]);
                    set_color(cr, colors.accent.with_alpha(0.2));
                    let _ = cr.fill();
                }
                // The number in a box as the island shows it, filled for the one shown.
                let ink = if row.special { colors.special } else { colors.fg };
                let (bx, by) = (12.0, y + (ROW_H - BOX) / 2.0);
                rounded_rect(cr, bx + 0.75, by + 0.75, BOX - 1.5, BOX - 1.5, [6.0; 4]);
                if row.current {
                    set_color(cr, if row.special { colors.special } else { colors.accent });
                    let _ = cr.fill();
                } else {
                    set_color(cr, ink);
                    cr.set_line_width(1.5);
                    let _ = cr.stroke();
                }
                let label = layout_on(cr, &fonts.scaled(0.9, true), &row.label, Some(BOX), false);
                let (lw, lh) = layout_size(&label);
                cr.move_to(bx + (BOX - lw) / 2.0, by + (BOX - lh) / 2.0);
                set_color(cr, if row.current { colors.on_accent } else { ink });
                pangocairo::functions::show_layout(cr, &label);
                // Its apps' icons (their initials without one), then how many more.
                let mut x = bx + BOX + 12.0;
                let cy = y + ROW_H / 2.0;
                for (app, icon) in row.apps.iter().zip(icons) {
                    match icon {
                        Some(icon) => {
                            let k = ICON / f64::from(icon.width().max(icon.height()).max(1));
                            let _ = cr.save();
                            cr.translate(x, cy - ICON / 2.0);
                            cr.scale(k, k);
                            let _ = cr.set_source_surface(icon, 0.0, 0.0);
                            let _ = cr.paint();
                            let _ = cr.restore();
                        }
                        None => {
                            rounded_rect(cr, x, cy - ICON / 2.0, ICON, ICON, [5.0; 4]);
                            set_color(cr, colors.highlight);
                            let _ = cr.fill();
                            let initial: String = app.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                            let letter = layout_on(cr, &fonts.scaled(0.75, true), &initial, None, false);
                            let (iw, ih) = layout_size(&letter);
                            cr.move_to(x + (ICON - iw) / 2.0, cy - ih / 2.0);
                            set_color(cr, colors.fg);
                            pangocairo::functions::show_layout(cr, &letter);
                        }
                    }
                    x += ICON_STEP;
                }
                let more = row.apps.len().saturating_sub(MAX_ICONS);
                let note = if row.windows == 0 { "Empty".to_string() } else if more > 0 { format!("+{more}") } else { String::new() };
                if !note.is_empty() {
                    let layout = layout_on(cr, &fonts.scaled(0.85, false), &note, None, false);
                    let (_, nh) = layout_size(&layout);
                    cr.move_to(x + 2.0, cy - nh / 2.0);
                    set_color(cr, colors.dim);
                    pangocairo::functions::show_layout(cr, &layout);
                }
                // At the end: how many windows, and the output when it's another one.
                let count = match (&row.elsewhere, row.windows) {
                    (Some(o), n) => format!("{n} · {o}"),
                    (None, 0) => String::new(),
                    (None, n) => n.to_string(),
                };
                if !count.is_empty() {
                    let layout = layout_on(cr, &fonts.scaled(0.85, false), &count, Some(90.0), false);
                    let (cw, ch) = layout_size(&layout);
                    cr.move_to(rect.size.w - 14.0 - cw, cy - ch / 2.0);
                    set_color(cr, colors.dim);
                    pangocairo::functions::show_layout(cr, &layout);
                }
                y += ROW_H;
            }
        });
        buffer.element(geometry.loc, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_first_then_specials() {
        let mut kinds = vec![
            WorkspaceKind::Special("qconsole".into()),
            WorkspaceKind::Regular(10),
            WorkspaceKind::Special("special".into()),
            WorkspaceKind::Regular(2),
        ];
        kinds.sort_by_key(sort_key);
        assert_eq!(
            kinds,
            vec![
                WorkspaceKind::Regular(2),
                WorkspaceKind::Regular(10),
                WorkspaceKind::Special("qconsole".into()),
                WorkspaceKind::Special("special".into()),
            ]
        );
    }

    #[test]
    fn rows_by_height() {
        let rows: Vec<WsRow> = (1..=3)
            .map(|n| WsRow { ws: WorkspaceId(n), label: n.to_string(), special: false, current: n == 1, apps: vec![], windows: 1, elsewhere: None })
            .collect();
        let rect: Rect = Rectangle::new((100.0, 50.0).into(), (WIDTH, 3.0 * ROW_H + 2.0 * PAD).into());
        let at = |y: f64| Irin::ws_row_at(&rows, rect, (150.0, y).into());
        assert_eq!(at(50.0 + PAD + 1.0), Some(WorkspaceId(1)));
        assert_eq!(at(50.0 + PAD + ROW_H + 1.0), Some(WorkspaceId(2)));
        assert_eq!(at(50.0 + PAD + 2.0 * ROW_H + 30.0), Some(WorkspaceId(3)));
        // The padding under the last row, and off the list.
        assert_eq!(at(50.0 + PAD + 3.0 * ROW_H + 2.0), None);
        assert_eq!(at(40.0), None);
    }
}
