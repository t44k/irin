//! The compact rail (an icon tile per board) and the peek: the full rail drawn over the canvas
//! while a compact or hidden rail is hovered.

use std::collections::HashMap;

use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle};

use super::anim::{VisualFrame, lerp_rect};
use super::shaders::Shaders;
use super::thumbnail::{Fill, PlaneParams};
use super::{OutputElements, PlaneKey, SlotBlur, plane_element};
use crate::config::{Color, RailMode};
use crate::layout::SlotView;
use crate::layout::tiling::Rect;
use crate::state::Oppas;
use crate::ui::{key_of, rounded_rect, set_color};
use crate::wm::{WindowId, WorkspaceId, output_geometry};

/// A compact tile as drawn: its rect (relative to the column's buffer), its board's windows
/// where they are on the board, and how many windows the board has (tabs behind others too).
#[derive(Debug, Clone, PartialEq, Hash)]
struct Tile {
    rect: [u64; 4],
    windows: Vec<Mini>,
    count: usize,
    current: bool,
    empty: bool,
    pinned: bool,
}

/// A window in a compact tile: its rect normalised to the canvas (0..1), and its app's icon (or
/// initial).
#[derive(Debug, Clone, PartialEq, Hash)]
struct Mini {
    rect: [u64; 4],
    icon: Option<String>,
    initial: Option<char>,
}

/// Inside a compact tile, around its board's map.
const TILE_PAD: f64 = 4.0;

impl Oppas {
    /// The compact rail of workspace `ws`: a square per board with a map of its windows, each
    /// with its app's icon where it is on the board, a count when tabs hide some, the current
    /// board ringed, the empty one a "+".
    pub(super) fn compact_rail_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        ws: WorkspaceId,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        let Some(workspace) = self.workspace(ws) else { return };
        let Some(first) = workspace.slots.first() else { return };
        let output_loc = output_geometry(output).loc.to_f64();
        let bounds = workspace.slots.iter().fold(first.slot, |acc, s| acc.merge(s.slot));
        let origin = bounds.loc + offset;
        let mut tiles = Vec::new();
        for slot in &workspace.slots {
            let owner = slot.ghost.unwrap_or(ws);
            let Some(set) = self.workspace(owner).and_then(|w| w.strip.index_of(slot.set).map(|i| &w.strip.sets[i])) else { continue };
            // Where its windows are on the board, bottom to top: this workspace's own boards
            // from their placements, a pinned one from elsewhere from its preview.
            let rects: Vec<(WindowId, Rect)> = match slot.ghost {
                None => workspace
                    .placements
                    .iter()
                    .filter_map(|p| p.strip().filter(|v| v.set == slot.set).map(|v| (p.id, v.sub)))
                    .collect(),
                Some(_) => workspace.ghosts.iter().find(|g| g.set == slot.set).map(|g| g.previews.clone()).unwrap_or_default(),
            };
            let windows = rects
                .into_iter()
                .map(|(id, r)| {
                    let app_id = self.window(id).map(|w| w.app_id.clone()).filter(|a| !a.is_empty());
                    let icon = app_id.as_deref().and_then(|a| self.launcher.index.find(a).and_then(|app| app.icon.clone()).or_else(|| Some(a.to_lowercase())));
                    let initial = app_id.and_then(|a| a.rsplit('.').next().and_then(|s| s.chars().next())).map(|c| c.to_ascii_uppercase());
                    Mini { rect: [r.loc.x, r.loc.y, r.size.w, r.size.h].map(f64::to_bits), icon, initial }
                })
                .collect();
            let r = slot.slot;
            tiles.push(Tile {
                rect: [r.loc.x - bounds.loc.x, r.loc.y - bounds.loc.y, r.size.w, r.size.h].map(f64::to_bits),
                windows,
                count: set.windows().count(),
                current: slot.current,
                empty: slot.empty,
                pinned: slot.pinned,
            });
        }
        let side = first.slot.size.w.min(first.slot.size.h);
        let px = ((side * 0.62) * scale).round().max(1.0) as u32;
        let theme = self.config.ui.icon_theme.clone();
        let mut images: HashMap<String, cairo::ImageSurface> = HashMap::new();
        for name in tiles.iter().flat_map(|t| t.windows.iter().filter_map(|m| m.icon.clone())) {
            if let Some(image) = self.icons.get(&name, px, &theme) {
                images.insert(name, image.clone());
            }
        }
        let mut ready: Vec<&String> = images.keys().collect();
        ready.sort();
        let local = Rectangle::new(origin - output_loc, bounds.size);
        let geometry: Rectangle<i32, Physical> = local.to_physical_precise_round(scale);
        let key = key_of(((geometry.size.w, geometry.size.h, scale.to_bits()), &tiles, ready, self.theme.generation));
        let colors = self.theme.colors.clone();
        let font = crate::ui::node::text::Fonts::new(&self.config.ui);
        let buffer = self.renderables.rails.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            for tile in &tiles {
                let [x, y, w, h] = tile.rect.map(f64::from_bits);
                let r = 8.0f64.min(w / 3.0);
                rounded_rect(cr, x, y, w, h, [r; 4]);
                let bg = colors.bg.0;
                set_color(cr, Color([bg[0], bg[1], bg[2], bg[3] * if tile.empty { 0.55 } else { 0.85 }]));
                let _ = cr.fill();
                let (cx, cy, s) = (x + w / 2.0, y + h / 2.0, w.min(h));
                if tile.empty {
                    set_color(cr, colors.inactive);
                    cr.set_line_width(2.0);
                    cr.move_to(cx - s * 0.18, cy);
                    cr.line_to(cx + s * 0.18, cy);
                    cr.move_to(cx, cy - s * 0.18);
                    cr.line_to(cx, cy + s * 0.18);
                    let _ = cr.stroke();
                } else {
                    draw_board_map(cr, (x, y, w, h), &tile.windows, &images, &colors, &font);
                }
                // Tabs behind others don't show on the map: how many windows the board has.
                if tile.count > tile.windows.len() && tile.count > 1 && !tile.empty {
                    let (bx, by, br) = (x + w - 7.0, y + h - 7.0, 7.0);
                    cr.arc(bx, by, br, 0.0, std::f64::consts::TAU);
                    set_color(cr, colors.accent);
                    let _ = cr.fill();
                    let layout = crate::ui::node::text::layout_on(cr, &font.scaled(0.7, true), &tile.count.min(99).to_string(), None, false);
                    let (tw, th) = crate::ui::layout_size(&layout);
                    cr.move_to(bx - tw / 2.0, by - th / 2.0);
                    set_color(cr, colors.on_accent);
                    pangocairo::functions::show_layout(cr, &layout);
                }
                let ring = match (tile.current, tile.pinned) {
                    (true, true) => Some((colors.pinned, 2.0)),
                    (true, false) => Some((colors.accent, 2.0)),
                    (false, true) => Some((colors.pinned_inactive, 1.5)),
                    (false, false) => None,
                };
                if let Some((color, width)) = ring {
                    rounded_rect(cr, x + 1.0, y + 1.0, w - 2.0, h - 2.0, [r; 4]);
                    set_color(cr, color);
                    cr.set_line_width(width);
                    let _ = cr.stroke();
                }
            }
        });
        if let Some(element) = buffer.element(geometry.loc, 1.0) {
            out.push(OutputElements::Ui(element));
        }
    }

    /// The peek: the full rail growing out of the compact one (or in from the screen's edge on
    /// its side) over the canvas, on the panel colour over a blur of the windows behind.
    pub(super) fn peek_elements(&mut self, shaders: &Shaders, output: &Output, scale: f64, out: &mut Vec<OutputElements>) {
        let p = self.peek_progress(output);
        if p <= 0.0 {
            return;
        }
        let Some(ws) = self.rail_workspace(output) else { return };
        let Some(workspace) = self.workspace(ws) else { return };
        let set = workspace.set();
        if !workspace.has_strip || set.fullscreen.or(set.maximized).is_some() {
            return;
        }
        let full = self.full_strip_layout(ws, output);
        let mode = self.rail_mode(output);
        let geo = output_geometry(output).to_f64();
        let right = self.rail_side(output) == crate::config::RailSide::Right;
        let geo_right = geo.loc.x + geo.size.w;
        // How far the column reaches in from the screen's edge on its side.
        let away = if right { geo_right - full.column.loc.x } else { full.column.loc.x + full.column.size.w - geo.loc.x };
        let current = workspace.strip.current;
        let frames: Vec<(SlotView, VisualFrame)> = self
            .rail_entries(ws)
            .into_iter()
            .enumerate()
            // The island draws the pinned boards in its band.
            .filter(|(_, entry)| !(entry.pinned && self.config.menu.enabled))
            .filter_map(|(position, entry)| {
                let target = full.slots.get(position)?;
                let start = match mode {
                    RailMode::Compact => workspace.slots.get(position).map_or(target.rect, |s| s.slot),
                    _ => {
                        let x = if right { target.rect.loc.x + away } else { target.rect.loc.x - away };
                        Rectangle::new((x, target.rect.loc.y).into(), target.rect.size)
                    }
                };
                let ghost = (entry.owner != ws).then_some(entry.owner);
                let set = self.workspace(entry.owner)?.strip.sets.get(entry.index)?;
                let view = SlotView {
                    set: entry.set,
                    index: position,
                    slot: target.rect,
                    tilt: target.tilt,
                    current: ghost.is_none() && entry.index == current,
                    empty: set.is_empty(),
                    pinned: entry.pinned,
                    ghost,
                    bar: target.bar,
                };
                Some((view, VisualFrame { rect: lerp_rect(start, target.rect, p), tilt: target.tilt * p, thumbnail: true }))
            })
            .collect();
        self.rail_elements(shaders, ws, output, scale, &frames, out);

        // The column behind it.
        let start_w = match (mode, right) {
            (RailMode::Compact, false) => full.column.loc.x - geo.loc.x + self.compact_width(),
            (RailMode::Compact, true) => geo_right - (full.column.loc.x + full.column.size.w) + self.compact_width(),
            _ => 0.0,
        };
        let width = (start_w + (away - start_w) * p).max(1.0);
        let column_x = if right { geo_right - width } else { geo.loc.x };
        let column: Rect = Rectangle::new((column_x, geo.loc.y).into(), (width, geo.size.h).into());
        let deco = &self.config.decoration;
        let bg = self.theme.colors.bg.0;
        let params = PlaneParams {
            plane: column,
            tilt: 0.0,
            focal: self.config.layout.stage.perspective,
            sub: Rectangle::from_size((1.0, 1.0).into()),
            radius: deco.corner_radius,
            border_width: 0.0,
            border_color: [0.0; 4],
            alpha: p as f32,
        };
        let output_loc = geo.loc;
        out.push(OutputElements::Thumbnail(plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::RailPeek,
            Fill::Plate { color: Color([bg[0], bg[1], bg[2], 0.72]).premultiplied(), plus: false },
            &params,
            output_loc,
            scale,
        )));
        if let Some(blurring) = self.renderables.blurring.clone() {
            let area: Rectangle<i32, Physical> =
                Rectangle::new((column.loc - output_loc).to_physical_precise_round(scale), column.size.to_physical_precise_round(scale));
            let radii = [(deco.corner_radius * scale) as f32; 4];
            let shape = (area, vec![Rectangle::from_size(area.size)], radii);
            let entry = self.renderables.peek_blur.get_or_insert_with(|| SlotBlur {
                id: Id::new(),
                commit: CommitCounter::default(),
                shape: Default::default(),
            });
            if entry.shape != shape {
                entry.shape = shape;
                entry.commit.increment();
            }
            let element = blurring.area_element(entry.id.clone(), entry.commit, area, entry.shape.1.clone(), radii, p as f32);
            out.push(OutputElements::Backdrop(element));
        }
    }
}

/// A compact tile's board as a map in the tile at `(x, y, w, h)`: each window where it is on
/// the board (stretched to the square), in a cell of its own with its app's icon (or initial)
/// as large as the cell allows, up to the size a lone window's icon has.
fn draw_board_map(
    cr: &cairo::Context,
    (x, y, w, h): (f64, f64, f64, f64),
    windows: &[Mini],
    images: &HashMap<String, cairo::ImageSurface>,
    colors: &crate::theme::Colors,
    font: &crate::ui::node::text::Fonts,
) {
    let (ix, iy, iw, ih) = (x + TILE_PAD, y + TILE_PAD, (w - 2.0 * TILE_PAD).max(1.0), (h - 2.0 * TILE_PAD).max(1.0));
    let largest = w.min(h) * 0.62;
    let alone = windows.len() == 1;
    for mini in windows {
        let [nx, ny, nw, nh] = mini.rect.map(f64::from_bits);
        // A pixel apart from its neighbours (the gaps between tiles are too thin at this size).
        let (cx0, cy0) = ((ix + nx.clamp(0.0, 1.0) * iw).round() + 1.0, (iy + ny.clamp(0.0, 1.0) * ih).round() + 1.0);
        let (cx1, cy1) = ((ix + (nx + nw).clamp(0.0, 1.0) * iw).round() - 1.0, (iy + (ny + nh).clamp(0.0, 1.0) * ih).round() - 1.0);
        let (cw, ch) = (cx1 - cx0, cy1 - cy0);
        if cw < 2.0 || ch < 2.0 {
            continue;
        }
        // A lone window needs no cell; others have one, on top of what's under them.
        if !alone {
            let r = 3.0f64.min(cw / 3.0).min(ch / 3.0);
            rounded_rect(cr, cx0, cy0, cw, ch, [r; 4]);
            set_color(cr, colors.bg.with_alpha(1.0));
            let _ = cr.fill_preserve();
            set_color(cr, colors.fg.with_alpha(0.09));
            let _ = cr.fill();
            // Outlined, so a floating window shows over the one under it.
            rounded_rect(cr, cx0 + 0.5, cy0 + 0.5, cw - 1.0, ch - 1.0, [r; 4]);
            set_color(cr, colors.fg.with_alpha(0.16));
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
        let size = (cw.min(ch) * if alone { 1.0 } else { 0.78 }).min(largest);
        if size < 6.0 {
            continue;
        }
        let (mx, my) = (cx0 + cw / 2.0, cy0 + ch / 2.0);
        if let Some(image) = mini.icon.as_ref().and_then(|n| images.get(n)) {
            let k = size / f64::from(image.width().max(image.height()).max(1));
            let _ = cr.save();
            cr.translate(mx - size / 2.0, my - size / 2.0);
            cr.scale(k, k);
            let _ = cr.set_source_surface(image, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Good);
            let _ = cr.paint();
            let _ = cr.restore();
        } else if let Some(initial) = mini.initial {
            // As large as the icon would be (1.4 times the body font beside a lone one's).
            let layout = crate::ui::node::text::layout_on(cr, &font.scaled(1.4 * size / largest, true), &initial.to_string(), None, false);
            let (tw, th) = crate::ui::layout_size(&layout);
            cr.move_to(mx - tw / 2.0, my - th / 2.0);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &layout);
        }
    }
}
