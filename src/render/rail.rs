//! The compact rail (an icon tile per board), the hidden rail's strip on the screen's edge (a
//! smaller one per board, under the clock island) and the peek: the full rail drawn over the
//! canvas while a compact or hidden rail is hovered.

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
use crate::layout::set::SetId;
use crate::layout::tiling::Rect;
use crate::state::Irin;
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

impl Irin {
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
            let r = slot.slot;
            tiles.push(Tile {
                rect: [r.loc.x - bounds.loc.x, r.loc.y - bounds.loc.y, r.size.w, r.size.h].map(f64::to_bits),
                windows: self.board_minis(ws, slot.set, slot.ghost),
                count: set.windows().count(),
                current: slot.current,
                empty: slot.empty,
                pinned: slot.pinned,
            });
        }
        let images = self.tile_images(&tiles, first.slot.size.w.min(first.slot.size.h), scale);
        let mut ready: Vec<&String> = images.keys().collect();
        ready.sort();
        let local = Rectangle::new(origin - output_loc, bounds.size);
        let geometry: Rectangle<i32, Physical> = local.to_physical_precise_round(scale);
        let key = key_of(((geometry.size.w, geometry.size.h, scale.to_bits()), &tiles, ready, self.theme.generation));
        let colors = self.theme.colors;
        let font = crate::ui::node::text::Fonts::new(&self.config.ui);
        let bg = colors.bg.0;
        let plates = (Color([bg[0], bg[1], bg[2], bg[3] * 0.85]), Color([bg[0], bg[1], bg[2], bg[3] * 0.55]));
        let buffer = self.renderables.rails.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            for tile in &tiles {
                draw_tile(cr, tile, plates, &images, &colors, &font);
            }
        });
        if let Some(element) = buffer.element(geometry.loc, 1.0) {
            out.push(OutputElements::Ui(element));
        }
    }

    /// The hidden rail's strip on `output`, under its clock island (the menu island's): the
    /// boards' island growing out of the screen's edge, a small tile per board as the compact
    /// rail has them, over a blur of what's behind; fading as the peek comes out over it.
    pub(super) fn strip_elements(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64, out: &mut Vec<OutputElements>) {
        let Some(strip) = self.edge_strip(output) else { return };
        let Some(island) = strip.boards else { return };
        let alpha = 1.0 - self.peek_progress(output);
        if alpha <= 0.0 {
            return;
        }
        let Some(ws) = self.rail_workspace(output) else { return };
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        let Some(current) = self.workspace(ws).map(|w| w.strip.current) else { return };
        let output_loc = output_geometry(output).loc.to_f64();
        let body: Rectangle<i32, Physical> = Rectangle::new(island.loc - output_loc, island.size).to_physical_precise_round(scale);
        let fillet = (crate::wm::rail::STRIP_FILLET * scale).round() as i32;
        let geometry: Rectangle<i32, Physical> =
            Rectangle::new((body.loc.x, body.loc.y - fillet).into(), (body.size.w, body.size.h + 2 * fillet).into());
        let f = f64::from(fillet) / scale;
        let mut tiles = Vec::new();
        for (entry, rect) in self.rail_entries(ws).iter().zip(&strip.tiles) {
            let ghost = (entry.owner != ws).then_some(entry.owner);
            let Some(set) = self.workspace(entry.owner).and_then(|w| w.strip.sets.get(entry.index)) else { continue };
            let (count, empty) = (set.windows().count(), set.is_empty());
            tiles.push(Tile {
                rect: [rect.loc.x - island.loc.x, rect.loc.y - island.loc.y + f, rect.size.w, rect.size.h].map(f64::to_bits),
                windows: self.board_minis(ws, entry.set, ghost),
                count,
                current: ghost.is_none() && entry.index == current,
                empty,
                pinned: entry.pinned,
            });
        }
        let images = self.tile_images(&tiles, strip.tiles.first().map_or(1.0, |t| t.size.w), scale);
        let mut ready: Vec<&String> = images.keys().collect();
        ready.sort();
        let side = strip.side;
        let key = key_of(((geometry.size.w, geometry.size.h, scale.to_bits()), side.name(), &tiles, ready, self.theme.generation));
        let colors = self.theme.colors;
        let palette = self.theme.palette.clone();
        let font = crate::ui::node::text::Fonts::new(&self.config.ui);
        let radius = self.config.ui.radius.min(island.size.w / 3.0);
        // On the island's own colour the tiles are just a shade lighter.
        let hl = colors.highlight.0;
        let plates = (colors.highlight, Color([hl[0], hl[1], hl[2], hl[3] * 0.5]));
        let buffer = self.renderables.strips.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| {
            cr.scale(scale, scale);
            let (w, h) = (island.size.w, island.size.h);
            crate::ui::edge_island(cr, side, (0.0, f, w, h), radius, f, true);
            set_color(cr, colors.bg);
            let _ = cr.fill();
            crate::irinmenu::menubar::stroke_edge_border(cr, side, (w, h), radius, f, &palette);
            for tile in &tiles {
                draw_tile(cr, tile, plates, &images, &colors, &font);
            }
        });
        if let Some(element) = buffer.element(geometry.loc, alpha as f32) {
            out.push(OutputElements::Ui(element));
        }
        if let Some(blurring) = self.renderables.blurring.clone() {
            let shape = super::edge_blur_shape(geometry, side, fillet, (radius * scale) as f32);
            let entry = self
                .renderables
                .strip_blurs
                .entry(output.name())
                .or_insert_with(|| SlotBlur { id: Id::new(), commit: CommitCounter::default(), shape: Default::default() });
            if entry.shape != shape {
                entry.shape = shape;
                entry.commit.increment();
            }
            let (area, radii) = (entry.shape.0, entry.shape.2);
            let element = blurring
                .area_element(entry.id.clone(), entry.commit, area, entry.shape.1.clone(), radii, alpha as f32)
                .with_notch(side == crate::config::RailSide::Left, fillet as f32);
            out.push(OutputElements::Backdrop(element));
        }
    }

    /// A board's windows as its tile maps them, bottom to top: where each is on the board, with
    /// its app's icon (or initial). This workspace's own boards go by their placements, a pinned
    /// one from elsewhere (`ghost`) by its preview.
    fn board_minis(&self, ws: WorkspaceId, set: SetId, ghost: Option<WorkspaceId>) -> Vec<Mini> {
        let Some(workspace) = self.workspace(ws) else { return Vec::new() };
        let rects: Vec<(WindowId, Rect)> = match ghost {
            None => workspace.placements.iter().filter_map(|p| p.strip().filter(|v| v.set == set).map(|v| (p.id, v.sub))).collect(),
            Some(_) => workspace.ghosts.iter().find(|g| g.set == set).map(|g| g.previews.clone()).unwrap_or_default(),
        };
        rects
            .into_iter()
            .map(|(id, r)| {
                let app_id = self.window(id).map(|w| w.app_id.clone()).filter(|a| !a.is_empty());
                let icon = app_id.as_deref().and_then(|a| self.launcher.index.find(a).and_then(|app| app.icon.clone()).or_else(|| Some(a.to_lowercase())));
                let initial = app_id.and_then(|a| a.rsplit('.').next().and_then(|s| s.chars().next())).map(|c| c.to_ascii_uppercase());
                Mini { rect: [r.loc.x, r.loc.y, r.size.w, r.size.h].map(f64::to_bits), icon, initial }
            })
            .collect()
    }

    /// The app icons `tiles` show, for tiles `side` wide, by name (those loaded so far).
    fn tile_images(&mut self, tiles: &[Tile], side: f64, scale: f64) -> HashMap<String, cairo::ImageSurface> {
        let px = ((side * 0.62) * scale).round().max(1.0) as u32;
        let theme = self.config.ui.icon_theme.clone();
        let mut images = HashMap::new();
        for name in tiles.iter().flat_map(|t| t.windows.iter().filter_map(|m| m.icon.clone())) {
            if let Some(image) = self.icons.get(&name, px, &theme) {
                images.insert(name, image.clone());
            }
        }
        images
    }

    /// The peek: the full rail growing out of the compact one or the hidden one's strip (or in
    /// from the screen's edge on its side) over the canvas, on the panel colour over a blur of the
    /// windows behind.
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
        // A hidden rail's strip: the peek grows out of it as out of the compact rail.
        let strip = self.edge_strip(output);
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
                let tile = strip.as_ref().and_then(|s| s.tiles.get(position)).copied();
                let start = match (mode, tile) {
                    (RailMode::Compact, _) => workspace.slots.get(position).map_or(target.rect, |s| s.slot),
                    (_, Some(tile)) => tile,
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
            _ if strip.is_some() => crate::wm::rail::STRIP_W,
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

/// A board's tile: on a plate (`plates`: a board's, the empty one's), its windows' map, the empty
/// board's "+", a count when tabs hide windows (a dot on a small tile), and a ring for the current
/// and pinned boards.
fn draw_tile(
    cr: &cairo::Context,
    tile: &Tile,
    plates: (Color, Color),
    images: &HashMap<String, cairo::ImageSurface>,
    colors: &crate::theme::Colors,
    font: &crate::ui::node::text::Fonts,
) {
    let [x, y, w, h] = tile.rect.map(f64::from_bits);
    let r = 8.0f64.min(w / 4.0);
    rounded_rect(cr, x, y, w, h, [r; 4]);
    set_color(cr, if tile.empty { plates.1 } else { plates.0 });
    let _ = cr.fill();
    let (cx, cy, s) = (x + w / 2.0, y + h / 2.0, w.min(h));
    if tile.empty {
        set_color(cr, colors.inactive);
        cr.set_line_width(if s < 36.0 { 1.5 } else { 2.0 });
        cr.move_to(cx - s * 0.18, cy);
        cr.line_to(cx + s * 0.18, cy);
        cr.move_to(cx, cy - s * 0.18);
        cr.line_to(cx, cy + s * 0.18);
        let _ = cr.stroke();
    } else {
        draw_board_map(cr, (x, y, w, h), &tile.windows, images, colors, font);
    }
    // Tabs behind others don't show on the map: how many windows the board has.
    if tile.count > tile.windows.len() && tile.count > 1 && !tile.empty {
        if s < 36.0 {
            cr.arc(x + w - 4.0, y + h - 4.0, 3.0, 0.0, std::f64::consts::TAU);
            set_color(cr, colors.accent);
            let _ = cr.fill();
        } else {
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
