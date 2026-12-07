//! Tray icons in the menu island's fold-out, and their menus: a list irin draws under the
//! island, chosen from with the pointer or the keys (Up/Down, Enter, Left or BackSpace back out of
//! a submenu, Escape closes).

use std::collections::HashMap;

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle};

use super::menubar::TrayView;
use crate::layout::tiling::Rect;
use crate::services::ServiceCmd;
use crate::services::state::{TrayItem, TrayMenu, TrayMenuItem};
use crate::services::tray::TrayCmd;
use crate::state::Irin;
use crate::ui::node::text::{Fonts, layout_on};
use crate::ui::{UiBuffer, UiElement, key_of, layout_size, rounded_rect, set_color};
use crate::wm::output_geometry;

const ROW_H: f64 = 30.0;
const SEPARATOR_H: f64 = 9.0;
const PAD: f64 = 6.0;
const WIDTH: f64 = 260.0;

/// An open tray menu.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayMenuView {
    pub key: String,
    pub output: String,
    /// Where its left edge and top are (global logical).
    pub x: f64,
    pub y: f64,
    pub items: Vec<TrayMenuItem>,
    /// The submenu shown: indices down from the top level.
    pub path: Vec<usize>,
    /// The row under the pointer or chosen with the keys.
    pub selected: Option<usize>,
    pub buffer_key: Option<u64>,
}

/// A row of the menu as shown.
#[derive(Debug, Clone, PartialEq, Hash)]
enum Row {
    Back,
    Item { index: usize, label: String, enabled: bool, separator: bool, toggle: Option<bool>, submenu: bool },
}

impl Row {
    fn height(&self) -> f64 {
        match self {
            Row::Item { separator: true, .. } => SEPARATOR_H,
            _ => ROW_H,
        }
    }

    fn selectable(&self) -> bool {
        match self {
            Row::Back => true,
            Row::Item { enabled, separator, .. } => *enabled && !separator,
        }
    }
}

impl TrayMenuView {
    /// The entries of the submenu shown.
    fn level(&self) -> &[TrayMenuItem] {
        let mut items = self.items.as_slice();
        for &i in &self.path {
            match items.get(i) {
                Some(item) => items = &item.children,
                None => return &[],
            }
        }
        items
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if !self.path.is_empty() {
            rows.push(Row::Back);
        }
        rows.extend(self.level().iter().enumerate().map(|(index, item)| Row::Item {
            index,
            label: item.label.clone(),
            enabled: item.enabled,
            separator: item.separator,
            toggle: item.toggle,
            submenu: !item.children.is_empty(),
        }));
        rows
    }

    fn rect(&self) -> Rect {
        let h: f64 = self.rows().iter().map(Row::height).sum::<f64>() + 2.0 * PAD;
        Rectangle::new((self.x, self.y).into(), (WIDTH, h.max(ROW_H)).into())
    }

    /// The row at `pos`.
    fn row_at(&self, pos: Point<f64, Logical>) -> Option<usize> {
        let rect = self.rect();
        if !rect.contains(pos) {
            return None;
        }
        let mut y = rect.loc.y + PAD;
        for (i, row) in self.rows().iter().enumerate() {
            if pos.y >= y && pos.y < y + row.height() {
                return row.selectable().then_some(i);
            }
            y += row.height();
        }
        None
    }
}

impl Irin {
    /// How a tray icon shows: its pixels, its theme icon (looked for in its own theme path
    /// first), or its initial.
    pub fn tray_view(&self, item: &TrayItem) -> TrayView {
        let image = if item.pixmap.is_some() {
            Some(format!("tray:{}", item.key))
        } else {
            item.icon_name.as_ref().map(|name| {
                let own = item.icon_theme_path.as_ref().and_then(|dir| {
                    ["png", "svg"].iter().map(|ext| format!("{dir}/{name}.{ext}")).find(|p| std::path::Path::new(p).is_file())
                });
                format!("icon:{}", own.unwrap_or_else(|| name.clone()))
            })
        };
        TrayView { key: item.key.clone(), image, initial: item.title.chars().next().map(|c| c.to_ascii_uppercase()), attention: item.attention }
    }

    /// A tray icon's pixels as a cairo surface (kept until they change).
    pub fn tray_image(&mut self, key: &str) -> Option<cairo::ImageSurface> {
        let pixmap = self.services_state.tray.iter().find(|i| i.key == key)?.pixmap.clone()?;
        let hash = key_of(&pixmap);
        if let Some((h, surface)) = self.tray_images.get(key)
            && *h == hash
        {
            return Some(surface.clone());
        }
        let stride = cairo::Format::ARgb32.stride_for_width(pixmap.width).ok()?;
        let mut data = vec![0u8; stride as usize * pixmap.height as usize];
        for y in 0..pixmap.height as usize {
            let row = y * pixmap.width as usize * 4;
            data[y * stride as usize..y * stride as usize + pixmap.width as usize * 4].copy_from_slice(&pixmap.data[row..row + pixmap.width as usize * 4]);
        }
        let surface = cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, pixmap.width as i32, pixmap.height as i32, stride).ok()?;
        self.tray_images.insert(key.to_string(), (hash, surface.clone()));
        Some(surface)
    }

    /// A click on a tray icon: left activates it (or opens its menu when it wants that), middle
    /// is its secondary action, right opens its menu.
    pub fn tray_click(&mut self, output: &Output, key: &str, pos: Point<f64, Logical>, button: u32) {
        let Some(item) = self.services_state.tray.iter().find(|i| i.key == key).cloned() else { return };
        let (x, y) = (pos.x.round() as i32, pos.y.round() as i32);
        let key = key.to_string();
        let menu = item.has_menu && (button == 0x111 || item.item_is_menu);
        let cmd = match button {
            _ if menu => {
                // Lined up with the island's outer edge (its right one on the right).
                let left = match self.menu_rect(output) {
                    Some(r) if self.rail_side(output) == crate::config::RailSide::Right => r.loc.x + r.size.w - WIDTH,
                    Some(r) => r.loc.x,
                    None => pos.x,
                };
                self.irinmenu.tray_pending = Some((key.clone(), output.name(), left));
                TrayCmd::OpenMenu { key }
            }
            0x112 => TrayCmd::SecondaryActivate { key, x, y },
            0x111 => TrayCmd::ContextMenu { key, x, y },
            _ => TrayCmd::Activate { key, x, y },
        };
        self.services.send(ServiceCmd::Tray(cmd));
    }

    /// The menu asked for came: it opens under the island.
    pub fn tray_menu_arrived(&mut self, menu: TrayMenu) {
        let Some((key, output, x)) = self.irinmenu.tray_pending.take() else { return };
        if key != menu.key || menu.items.is_empty() {
            return;
        }
        let Some(out) = self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == output) else { return };
        let y = self.menu_card_rect(&out).map_or(0.0, |r| r.loc.y + r.size.h) + 6.0;
        let geo = output_geometry(&out).to_f64();
        let x = x.min(geo.loc.x + geo.size.w - WIDTH - 8.0).max(geo.loc.x + 8.0);
        self.irinmenu.tray_menu = Some(TrayMenuView { key, output, x, y, items: menu.items, path: Vec::new(), selected: None, buffer_key: None });
        self.queue_redraw(&out);
    }

    pub fn tray_menu_open(&self) -> bool {
        self.irinmenu.tray_menu.is_some()
    }

    /// Whether `pos` is on the open menu.
    pub fn tray_menu_contains(&self, pos: Point<f64, Logical>) -> bool {
        self.irinmenu.tray_menu.as_ref().is_some_and(|m| m.rect().contains(pos))
    }

    pub fn close_tray_menu(&mut self) {
        if let Some(menu) = self.irinmenu.tray_menu.take()
            && let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == menu.output)
        {
            // The fold-out it kept open folds away unless the pointer is on the island.
            if self.irinmenu.hover.as_ref().is_none_or(|h| h.output != menu.output) {
                self.fold(&menu.output, false, true);
            }
            self.queue_redraw(&output);
        }
    }

    fn tray_menu_redraw(&mut self) {
        if let Some(menu) = &self.irinmenu.tray_menu
            && let Some(output) = self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == menu.output)
        {
            self.queue_redraw(&output);
        }
    }

    /// Chooses the row `index` of the menu shown: a submenu opens, "Back" goes up, an entry is
    /// sent to the app and the menu closes.
    fn tray_menu_choose(&mut self, index: usize) {
        let Some(menu) = self.irinmenu.tray_menu.as_mut() else { return };
        match menu.rows().get(index).cloned() {
            Some(Row::Back) => {
                menu.path.pop();
                menu.selected = None;
            }
            Some(Row::Item { index, submenu: true, .. }) => {
                menu.path.push(index);
                menu.selected = None;
            }
            Some(Row::Item { index, enabled: true, separator: false, .. }) => {
                let id = menu.level().get(index).map(|i| i.id);
                let key = menu.key.clone();
                if let Some(id) = id {
                    self.services.send(ServiceCmd::Tray(TrayCmd::MenuClicked { key, id }));
                }
                self.close_tray_menu();
                return;
            }
            _ => return,
        }
        self.tray_menu_redraw();
    }

    /// A click while the menu is open: on a row it's chosen; anywhere else the menu closes.
    pub fn tray_menu_click(&mut self, pos: Point<f64, Logical>) {
        match self.irinmenu.tray_menu.as_ref().and_then(|m| m.row_at(pos)) {
            Some(row) => self.tray_menu_choose(row),
            None if self.irinmenu.tray_menu.as_ref().is_some_and(|m| m.rect().contains(pos)) => {}
            None => self.close_tray_menu(),
        }
    }

    pub fn tray_menu_motion(&mut self, pos: Point<f64, Logical>) {
        let Some(menu) = self.irinmenu.tray_menu.as_mut() else { return };
        let row = menu.row_at(pos);
        if row != menu.selected && (row.is_some() || menu.rect().contains(pos)) {
            menu.selected = row;
            self.tray_menu_redraw();
        }
    }

    /// The keys while the menu is open. Returns whether one was used.
    pub fn tray_menu_key(&mut self, sym: smithay::input::keyboard::Keysym) -> bool {
        use smithay::input::keyboard::Keysym;
        let Some(menu) = self.irinmenu.tray_menu.as_mut() else { return false };
        let rows = menu.rows();
        let step = |from: Option<usize>, down: bool| -> Option<usize> {
            let n = rows.len();
            let mut i = from.map_or(if down { n - 1 } else { 0 }, |i| i);
            for _ in 0..n {
                i = if down { (i + 1) % n } else { (i + n - 1) % n };
                if rows[i].selectable() {
                    return Some(i);
                }
            }
            None
        };
        match sym {
            Keysym::Escape => self.close_tray_menu(),
            Keysym::Down | Keysym::KP_Down => {
                menu.selected = step(menu.selected, true);
                self.tray_menu_redraw();
            }
            Keysym::Up | Keysym::KP_Up => {
                menu.selected = step(menu.selected, false);
                self.tray_menu_redraw();
            }
            Keysym::Left | Keysym::BackSpace if !menu.path.is_empty() => {
                menu.path.pop();
                menu.selected = None;
                self.tray_menu_redraw();
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::Right => {
                if let Some(row) = menu.selected {
                    self.tray_menu_choose(row);
                }
            }
            _ => {}
        }
        true
    }

    /// The open menu on `output`, drawn.
    pub fn tray_menu_element(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64) -> Option<UiElement> {
        let menu = self.irinmenu.tray_menu.clone().filter(|m| m.output == output.name())?;
        let rect = menu.rect();
        let output_loc = output_geometry(output).loc.to_f64();
        let geometry: Rectangle<i32, Physical> = Rectangle::new(rect.loc - output_loc, rect.size).to_physical_precise_round(scale);
        let rows = menu.rows();
        let colors = self.theme.colors;
        let ui = self.config.ui.clone();
        let key = key_of(((geometry.size.w, geometry.size.h, scale.to_bits()), &rows, menu.selected, self.theme.generation));
        let buffer = self.tray_menu_buffers.entry(output.name()).or_insert_with(UiBuffer::default);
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
            for (i, row) in rows.iter().enumerate() {
                let h = row.height();
                if menu.selected == Some(i) {
                    rounded_rect(cr, 4.0, y, rect.size.w - 8.0, h, [8.0; 4]);
                    set_color(cr, colors.accent.with_alpha(0.2));
                    let _ = cr.fill();
                }
                let (label, dim, mark, submenu) = match row {
                    Row::Back => ("‹ Back".to_string(), false, None, false),
                    Row::Item { separator: true, .. } => {
                        cr.rectangle(12.0, y + h / 2.0, rect.size.w - 24.0, 1.0);
                        set_color(cr, colors.highlight);
                        let _ = cr.fill();
                        y += h;
                        continue;
                    }
                    Row::Item { label, enabled, toggle, submenu, .. } => (label.clone(), !enabled, *toggle, *submenu),
                };
                let x = 34.0;
                if let Some(on) = mark {
                    let glyph = layout_on(cr, &fonts.body, if on { "✓" } else { "" }, None, false);
                    let (_, gh) = layout_size(&glyph);
                    cr.move_to(14.0, y + (h - gh) / 2.0);
                    set_color(cr, colors.accent);
                    pangocairo::functions::show_layout(cr, &glyph);
                }
                let layout = layout_on(cr, &fonts.body, &label, Some(rect.size.w - x - 28.0), false);
                let (_, lh) = layout_size(&layout);
                cr.move_to(if matches!(row, Row::Back) { 14.0 } else { x }, y + (h - lh) / 2.0);
                set_color(cr, if dim { colors.dim.with_alpha(0.6) } else { colors.fg });
                pangocairo::functions::show_layout(cr, &layout);
                if submenu {
                    let arrow = layout_on(cr, &fonts.body, "›", None, false);
                    let (aw, ah) = layout_size(&arrow);
                    cr.move_to(rect.size.w - 14.0 - aw, y + (h - ah) / 2.0);
                    set_color(cr, colors.dim);
                    pangocairo::functions::show_layout(cr, &arrow);
                }
                y += h;
            }
        });
        buffer.element(geometry.loc, 1.0)
    }
}

/// Kept with irinmenu: the pixels of tray icons as surfaces.
pub type TrayImages = HashMap<String, (u64, cairo::ImageSurface)>;

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i32, label: &str, children: Vec<TrayMenuItem>) -> TrayMenuItem {
        TrayMenuItem { id, label: label.into(), enabled: true, separator: false, toggle: None, children }
    }

    #[test]
    fn submenus_open_in_place_with_a_way_back() {
        let mut menu = TrayMenuView {
            key: "k".into(),
            output: "o".into(),
            x: 0.0,
            y: 100.0,
            items: vec![item(1, "Open", vec![]), TrayMenuItem { separator: true, ..item(2, "", vec![]) }, item(3, "Exit node", vec![item(4, "None", vec![])])],
            path: Vec::new(),
            selected: None,
            buffer_key: None,
        };
        assert_eq!(menu.rows().len(), 3);
        assert_eq!(menu.rect().size.h, 2.0 * ROW_H + SEPARATOR_H + 2.0 * PAD);
        // The separator can't be chosen.
        assert_eq!(menu.row_at((10.0, 100.0 + PAD + ROW_H + 2.0).into()), None);
        assert_eq!(menu.row_at((10.0, 100.0 + PAD + 2.0).into()), Some(0));
        menu.path.push(2);
        assert_eq!(menu.rows()[0], Row::Back);
        assert_eq!(menu.level()[0].label, "None");
    }
}
