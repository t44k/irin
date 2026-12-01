//! Drawing Alt+Tab's switcher and Super+Tab's overview (`wm::overlay`) over the blurred screen,
//! and finding what's under the pointer in them.

use std::time::{Duration, Instant};

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};

use super::shaders::Shaders;
use super::thumbnail::{self, Due, Fill, PlaneParams};
use super::{OutputElements, PREVIEW_DETAIL, PlaneKey, plane_element};
use crate::layout::set::SetId;
use crate::layout::tiling::Rect;
use crate::state::Oppas;
use crate::ui::{UiBuffer, key_of, layout_size, rounded_rect, set_color, style_key, text_layout};
use crate::wm::overlay::{Overlay, OverlayKind};
use crate::wm::{WindowId, WorkspaceId, WorkspaceKind, output_geometry};

/// Kept clear at the screen's sides.
const MARGIN: f64 = 40.0;
/// Between two windows in the switcher.
const GAP: f64 = 14.0;
/// Around a window's picture in its card.
const PAD: f64 = 10.0;
/// The title and the workspace under a window's picture.
const LABEL_H: f64 = 40.0;
/// Between the overview's columns, and between the boards in one.
const COLUMN_GAP: f64 = 36.0;
const ROW_GAP: f64 = 26.0;
/// How many window copies one frame makes at most (the rest come in the next frames).
const COPIES_PER_FRAME: usize = 6;

/// Where the first of `n` items `size` long with `gap` between them starts along a line `avail`
/// long: centred while they fit, else scrolled so the item at `focus` (fractional) is in the
/// middle, as far as the ends allow.
pub fn row_start(n: usize, size: f64, gap: f64, avail: f64, focus: f64) -> f64 {
    let total = n as f64 * size + n.saturating_sub(1) as f64 * gap;
    if total <= avail {
        return (avail - total) / 2.0;
    }
    let center = focus * (size + gap) + size / 2.0;
    -(center - avail / 2.0).clamp(0.0, total - avail)
}

/// A window in the switcher, global logical.
#[derive(Debug, Clone, PartialEq)]
pub struct SwitchCell {
    /// Its place in the switcher's entries (0: the most recent, drawn leftmost).
    pub index: usize,
    pub id: WindowId,
    pub card: Rect,
    pub picture: Rect,
    pub label: Rect,
}

/// A board in the overview, global logical.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardCell {
    pub col: usize,
    pub row: usize,
    /// The column's workspace (a pinned board may live in another).
    pub ws: WorkspaceId,
    pub set: SetId,
    pub rect: Rect,
    /// Boards away from the middle row fade.
    pub alpha: f64,
}

pub enum OverlayLayout {
    Switcher {
        cells: Vec<SwitchCell>,
        /// The selection, where it glides.
        ring: Rect,
    },
    Overview {
        cells: Vec<BoardCell>,
        ring: Rect,
        /// Each column's middle cell, for its label.
        middles: Vec<(usize, WorkspaceId, Rect)>,
        /// The canvas a board fills, and where its tiles go (for the previews).
        stage: Rect,
        area: Rect,
    },
}

/// What the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq)]
enum OverlayHit {
    Window(usize),
    Board(usize, usize),
}

impl Oppas {
    /// How much the overlay shows on `output` (0 when it's not there).
    pub fn overlay_shown_on(&self, output: &Output) -> f64 {
        self.overlay.as_ref().filter(|o| o.output == *output).map_or(0.0, |o| o.shown(Instant::now()))
    }

    fn overlay_layout(&self, overlay: &Overlay, now: Instant) -> OverlayLayout {
        let geo = output_geometry(&overlay.output).to_f64();
        let avail = (geo.size.w - 2.0 * MARGIN).max(1.0);
        match &overlay.kind {
            OverlayKind::Switcher { switcher, ring } => {
                let n = switcher.entries.len();
                let h0 = (geo.size.h * 0.2).clamp(90.0, 300.0);
                let w0 = h0 * 1.5;
                // Smaller when they don't fit, down to a point; past that it scrolls.
                let fit = (avail + GAP) / (n.max(1) as f64 * (w0 + 2.0 * PAD + GAP));
                let f = fit.clamp(0.6, 1.0);
                let (tw, th) = (w0 * f, h0 * f);
                let (cw, ch) = (tw + 2.0 * PAD, PAD + th + 6.0 + LABEL_H + 4.0);
                let y = geo.loc.y + (geo.size.h - ch) / 2.0;
                // The most recent is on the left, older ones on to the right.
                let selected = ring.value(now);
                let x0 = geo.loc.x + MARGIN + row_start(n, cw, GAP, avail, selected);
                let cells = switcher
                    .entries
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &id)| {
                        let x = x0 + index as f64 * (cw + GAP);
                        if x + cw < geo.loc.x || x > geo.loc.x + geo.size.w {
                            return None;
                        }
                        let size = self.window(id).map(|w| w.window.geometry().size.to_f64()).unwrap_or_else(|| (16.0, 10.0).into());
                        let k = (tw / size.w.max(1.0)).min(th / size.h.max(1.0));
                        let (pw, ph) = (size.w.max(1.0) * k, size.h.max(1.0) * k);
                        Some(SwitchCell {
                            index,
                            id,
                            card: Rect::new((x, y).into(), (cw, ch).into()),
                            picture: Rect::new((x + PAD + (tw - pw) / 2.0, y + PAD + (th - ph) / 2.0).into(), (pw, ph).into()),
                            label: Rect::new((x, y + PAD + th + 6.0).into(), (cw, LABEL_H).into()),
                        })
                    })
                    .collect();
                let ring = Rect::new((x0 + selected * (cw + GAP), y).into(), (cw, ch).into());
                OverlayLayout::Switcher { cells, ring }
            }
            OverlayKind::Overview { overview, col, rows } => {
                // Boards keep the shape of the canvas of the workspace up here.
                let up = self.output_state(&overlay.output).and_then(|o| self.workspace(o.workspace));
                let (stage, area) =
                    up.filter(|w| w.stage.size.w > 1.0 && w.stage.size.h > 1.0).map_or((geo, geo), |w| (w.stage, w.tiling_area));
                let aspect = stage.size.w / stage.size.h.max(1.0);
                let n = overview.columns.len();
                let h0 = (geo.size.h * 0.27).clamp(100.0, 400.0);
                let w0 = h0 * aspect;
                let fit = (avail + COLUMN_GAP) / (n.max(1) as f64 * (w0 + COLUMN_GAP));
                let f = fit.clamp(0.7, 1.0);
                let (w, h) = (w0 * f, h0 * f);
                let selected = col.value(now);
                let x0 = geo.loc.x + MARGIN + row_start(n, w, COLUMN_GAP, avail, selected);
                let mid = geo.loc.y + (geo.size.h - h) / 2.0;
                let mut cells = Vec::new();
                let mut middles = Vec::new();
                for (c, column) in overview.columns.iter().enumerate() {
                    let x = x0 + c as f64 * (w + COLUMN_GAP);
                    if x + w < geo.loc.x || x > geo.loc.x + geo.size.w {
                        continue;
                    }
                    let shift = rows.get(c).map_or(column.row as f64, |r| r.value(now));
                    for (r, &set) in column.sets.iter().enumerate() {
                        let y = mid + (r as f64 - shift) * (h + ROW_GAP);
                        if y + h < geo.loc.y || y > geo.loc.y + geo.size.h {
                            continue;
                        }
                        let alpha = (1.0 - 0.55 * (r as f64 - shift).abs()).clamp(0.12, 1.0);
                        cells.push(BoardCell { col: c, row: r, ws: column.ws, set, rect: Rect::new((x, y).into(), (w, h).into()), alpha });
                    }
                    middles.push((c, column.ws, Rect::new((x, mid).into(), (w, h).into())));
                }
                let ring = Rect::new((x0 + selected * (w + COLUMN_GAP), mid).into(), (w, h).into());
                OverlayLayout::Overview { cells, ring, middles, stage, area }
            }
        }
    }

    fn overlay_hit(&self, pos: Point<f64, Logical>) -> Option<OverlayHit> {
        let overlay = self.overlay_active()?;
        if !output_geometry(&overlay.output).to_f64().contains(pos) {
            return None;
        }
        match self.overlay_layout(overlay, Instant::now()) {
            OverlayLayout::Switcher { cells, .. } => cells.iter().find(|c| c.card.contains(pos)).map(|c| OverlayHit::Window(c.index)),
            OverlayLayout::Overview { cells, .. } => {
                cells.iter().find(|c| c.alpha > 0.3 && c.rect.contains(pos)).map(|c| OverlayHit::Board(c.col, c.row))
            }
        }
    }

    /// The pointer moved over the overlay: a window under it in the switcher gets picked.
    pub fn overlay_hover(&mut self, pos: Point<f64, Logical>) {
        let Some(OverlayHit::Window(index)) = self.overlay_hit(pos) else { return };
        if let Some(Overlay { kind: OverlayKind::Switcher { switcher, ring }, output, .. }) = self.overlay.as_mut()
            && switcher.selected != index
        {
            switcher.selected = index;
            ring.set(index as f64, Instant::now());
            let output = output.clone();
            self.queue_redraw(&output);
        }
    }

    /// A click on the overlay: goes to the window or board under it, or (anywhere else)
    /// closes it.
    pub fn overlay_click(&mut self, pos: Point<f64, Logical>) {
        let hit = self.overlay_hit(pos);
        let Some(overlay) = self.overlay.as_mut() else { return };
        match (hit, &mut overlay.kind) {
            (Some(OverlayHit::Window(index)), OverlayKind::Switcher { switcher, .. }) => switcher.selected = index,
            (Some(OverlayHit::Board(c, r)), OverlayKind::Overview { overview, .. }) => {
                overview.col = c;
                if let Some(column) = overview.columns.get_mut(c) {
                    column.row = r;
                }
            }
            _ => return self.close_overlay(),
        }
        self.overlay_commit();
    }

    /// The overlay's elements on `output` (front to back), at `shown` opacity.
    pub(super) fn overlay_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        output: &Output,
        scale: f64,
        shown: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(shaders) = shaders else { return };
        let Some(overlay) = self.overlay.as_ref().filter(|o| o.output == *output) else { return };
        let layout = self.overlay_layout(overlay, Instant::now());
        self.refresh_overlay_copies(renderer, output, scale, &layout);
        match layout {
            OverlayLayout::Switcher { cells, ring } => self.switcher_elements(renderer, shaders, output, scale, shown, &cells, ring, out),
            OverlayLayout::Overview { cells, ring, middles, stage, area } => {
                self.overview_elements(renderer, shaders, output, scale, shown, &cells, ring, &middles, stage, area, out)
            }
        }
    }

    /// The windows a board shows in the overview, bottom to top, and where.
    fn overview_previews(&self, set: SetId, area: Rect, stage: Rect) -> Vec<(WindowId, Rect)> {
        let Some((_, set)) = self.find_set(set) else { return Vec::new() };
        match set.fullscreen.or(set.maximized) {
            Some(id) => vec![(id, Rect::from_size((1.0, 1.0).into()))],
            None => self.board_view(set, area, stage),
        }
    }

    /// Makes the overlay's copies of the windows it shows, at the size it shows them, and
    /// keeps them up to date (at most `thumbnail_fps`).
    fn refresh_overlay_copies(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64, layout: &OverlayLayout) {
        let wanted: Vec<(WindowId, f64)> = match layout {
            OverlayLayout::Switcher { cells, .. } => cells
                .iter()
                .filter_map(|c| {
                    let w = self.window(c.id)?.window.geometry().size.w;
                    Some((c.id, scale * (c.picture.size.w / f64::from(w.max(1))).min(1.0)))
                })
                .collect(),
            OverlayLayout::Overview { cells, stage, area, .. } => {
                let detail = cells.first().map_or(1.0, |c| (PREVIEW_DETAIL * c.rect.size.w / stage.size.w.max(1.0)).min(1.0));
                let mut ids: Vec<WindowId> = cells.iter().flat_map(|c| self.overview_previews(c.set, *area, *stage)).map(|(id, _)| id).collect();
                ids.sort();
                ids.dedup();
                ids.into_iter().map(|id| (id, scale * detail)).collect()
            }
        };
        let fps = self.config.layout.stage.thumbnail_fps.max(1);
        let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
        let now: Duration = self.clock.now().into();
        let mut retry_in: Option<Duration> = None;
        let mut made = 0;
        let Oppas { overlay, windows, .. } = self;
        let Some(overlay) = overlay.as_mut() else { return };
        for (id, scale) in wanted {
            let Some(mapped) = windows.iter().find(|w| w.id == id) else { continue };
            match thumbnail::due(overlay.thumbs.get(&id), mapped.commits, scale, interval, now) {
                Due::Fresh => continue,
                Due::Later(wait) => {
                    retry_in = Some(retry_in.map_or(wait, |r| r.min(wait)));
                    continue;
                }
                Due::Now if made >= COPIES_PER_FRAME => {
                    retry_in = Some(Duration::ZERO);
                    continue;
                }
                Due::Now => {}
            }
            made += 1;
            let mut slot = overlay.thumbs.remove(&id);
            thumbnail::refresh(renderer, &mut slot, &mapped.window, mapped.commits, scale, now);
            if let Some(copy) = slot {
                overlay.thumbs.insert(id, copy);
            }
        }
        self.schedule_thumbnail_retry(output, retry_in);
    }

    /// What a window's label under its picture says its workspace is.
    fn workspace_caption(&self, ws: WorkspaceId, pinned: bool) -> String {
        if pinned {
            return "Pinned".into();
        }
        match self.workspace(ws).map(|w| &w.kind) {
            Some(WorkspaceKind::Regular(n)) => format!("Workspace {n}"),
            Some(WorkspaceKind::Special(name)) if name == crate::config::action::DEFAULT_SPECIAL => "Scratchboard".into(),
            Some(WorkspaceKind::Special(name)) => {
                let mut chars = name.chars();
                chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
            }
            None => String::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn switcher_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        output: &Output,
        scale: f64,
        shown: f64,
        cells: &[SwitchCell],
        ring: Rect,
        out: &mut Vec<OutputElements>,
    ) {
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        let output_loc = output_geometry(output).loc.to_f64();
        let alpha = shown as f32;
        let colors = self.theme.colors;
        let radius = self.config.ui.radius;
        let corner = self.config.decoration.corner_radius;
        let focal = self.config.layout.stage.perspective;
        let selected = match self.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Switcher { switcher, .. }) => switcher.selected,
            _ => 0,
        };
        let unit = Rectangle::from_size((1.0, 1.0).into());
        let flat = |plane: Rect, radius: f64| PlaneParams {
            plane,
            tilt: 0.0,
            focal,
            sub: unit,
            radius,
            border_width: 0.0,
            border_color: [0.0; 4],
            alpha,
        };

        let mut labels = Vec::new();
        let mut pictures = Vec::new();
        let mut cards = Vec::new();
        let icon_px = (18.0 * scale).round().max(1.0) as u32;
        let theme = self.config.ui.icon_theme.clone();
        let fonts = crate::ui::node::text::Fonts::new(&self.config.ui);
        let style = style_key(&self.config.ui);
        // What each label says, and the app's icon.
        struct Item<'a> {
            cell: &'a SwitchCell,
            title: String,
            caption: String,
            icon: Option<String>,
            window_w: f64,
        }
        let items: Vec<Item<'_>> = cells
            .iter()
            .filter_map(|cell| {
                let mapped = self.window(cell.id)?;
                let pinned = self.workspace(mapped.workspace).is_some_and(|w| w.is_pinned(cell.id));
                let app_id = mapped.app_id.clone();
                Some(Item {
                    cell,
                    title: if mapped.title.is_empty() { app_id.clone() } else { mapped.title.clone() },
                    caption: self.workspace_caption(mapped.workspace, pinned),
                    icon: (!app_id.is_empty())
                        .then(|| self.launcher.index.find(&app_id).and_then(|app| app.icon.clone()).unwrap_or_else(|| app_id.to_lowercase())),
                    window_w: f64::from(mapped.window.geometry().size.w.max(1)),
                })
            })
            .collect();
        let icons: Vec<Option<cairo::ImageSurface>> =
            items.iter().map(|item| item.icon.as_ref().and_then(|n| self.icons.get(n, icon_px, &theme)).cloned()).collect();

        let generation = self.theme.generation;
        let Oppas { overlay, windows, renderables, .. } = self;
        for (item, icon) in items.iter().zip(icons) {
            let cell = item.cell;
            let Some(mapped) = windows.iter().find(|w| w.id == cell.id) else { continue };
            // The window's picture: the overlay's copy, else the rail's, else a plate.
            let params = flat(cell.picture, (corner * cell.picture.size.w / item.window_w).max(2.0));
            let copy = overlay.as_ref().and_then(|o| o.thumbs.get(&cell.id)).or(mapped.thumbnail.as_ref());
            let fill = match copy {
                Some(copy) => Fill::Texture(copy),
                None => Fill::Plate { color: colors.bg.with_alpha(0.9).premultiplied(), plus: false },
            };
            pictures.push(OutputElements::Thumbnail(plane_element(
                renderables,
                shaders,
                PlaneKey::SwitcherWindow(cell.id),
                fill,
                &params,
                output_loc,
                scale,
            )));
            let card = Fill::Plate { color: colors.bg.with_alpha(colors.bg.0[3] * 0.55).premultiplied(), plus: false };
            cards.push(OutputElements::Thumbnail(plane_element(
                renderables,
                shaders,
                PlaneKey::SwitcherCard(cell.id),
                card,
                &flat(cell.card, radius),
                output_loc,
                scale,
            )));

            // Its title (with the app's icon) and its workspace.
            let size: Size<i32, Physical> = cell.label.size.to_physical_precise_round(scale);
            let loc: Point<i32, Physical> = (cell.label.loc - output_loc).to_physical_precise_round(scale);
            let is_selected = cell.index == selected;
            let key = key_of((&item.title, &item.caption, is_selected, icon.is_some(), (size.w, size.h, scale.to_bits()), generation, style));
            let (w, h) = (cell.label.size.w, cell.label.size.h);
            let buffer = renderables.overlay_labels.entry(cell.id.0).or_default();
            buffer.update(renderer, key, size, |cr| {
                cr.scale(scale, scale);
                let font = if is_selected { fonts.scaled(1.0, true) } else { fonts.body.clone() };
                let icon_w = if icon.is_some() { 18.0 + 6.0 } else { 0.0 };
                let layout = text_layout(cr, &font, &item.title, Some(w - 2.0 * PAD - icon_w));
                let (tw, th) = layout_size(&layout);
                let x = ((w - tw - icon_w) / 2.0).max(PAD);
                if let Some(icon) = &icon {
                    let k = 18.0 / f64::from(icon.width().max(icon.height()).max(1));
                    let _ = cr.save();
                    cr.translate(x, (th - 18.0) / 2.0 + 1.0);
                    cr.scale(k, k);
                    let _ = cr.set_source_surface(icon, 0.0, 0.0);
                    cr.source().set_filter(cairo::Filter::Good);
                    let _ = cr.paint();
                    let _ = cr.restore();
                }
                cr.move_to(x + icon_w, 1.0);
                set_color(cr, colors.fg);
                pangocairo::functions::show_layout(cr, &layout);
                let small = text_layout(cr, &fonts.small, &item.caption, Some(w - 2.0 * PAD));
                let (cw, _) = layout_size(&small);
                cr.move_to(((w - cw) / 2.0).max(PAD), (th + 3.0).min(h - 14.0));
                set_color(cr, colors.dim);
                pangocairo::functions::show_layout(cr, &small);
            });
            if let Some(element) = buffer.element(loc, alpha) {
                labels.push(OutputElements::Ui(element));
            }
        }

        let ring_params = PlaneParams { border_width: 2.5, border_color: colors.accent.with_alpha(alpha).premultiplied(), ..flat(ring, radius) };
        let ring_element = plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::SwitcherRing,
            Fill::Plate { color: [0.0; 4], plus: false },
            &ring_params,
            output_loc,
            scale,
        );
        let tint = colors.accent.with_alpha(0.2).premultiplied();
        let highlight = plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::SwitcherHighlight,
            Fill::Plate { color: tint, plus: false },
            &flat(ring, radius),
            output_loc,
            scale,
        );
        out.extend(labels);
        out.push(OutputElements::Thumbnail(ring_element));
        out.extend(pictures);
        out.push(OutputElements::Thumbnail(highlight));
        out.extend(cards);
    }

    #[allow(clippy::too_many_arguments)]
    fn overview_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        output: &Output,
        scale: f64,
        shown: f64,
        cells: &[BoardCell],
        ring: Rect,
        middles: &[(usize, WorkspaceId, Rect)],
        stage: Rect,
        area: Rect,
        out: &mut Vec<OutputElements>,
    ) {
        let output_loc = output_geometry(output).loc.to_f64();
        let colors = self.theme.colors;
        let rounding = self.config.layout.stage.thumb_rounding;
        let corner = self.config.decoration.corner_radius;
        let focal = self.config.layout.stage.perspective;
        let up = self.output_state(output).map(|o| o.workspace);
        let unit = Rectangle::from_size((1.0, 1.0).into());
        let flat = |plane: Rect, sub: Rect, radius: f64, alpha: f32| PlaneParams {
            plane,
            tilt: 0.0,
            focal,
            sub,
            radius,
            border_width: 0.0,
            border_color: [0.0; 4],
            alpha,
        };

        // Each column's workspace, on its middle board.
        let fonts = crate::ui::node::text::Fonts::new(&self.config.ui);
        let style = style_key(&self.config.ui);
        let mut labels = Vec::new();
        for &(_, ws, rect) in middles {
            let text = self.workspace_caption(ws, false);
            let current = Some(ws) == up;
            let size: Size<i32, Physical> = Size::<f64, Logical>::from((rect.size.w, 34.0)).to_physical_precise_round(scale);
            let loc: Point<i32, Physical> = (rect.loc - output_loc).to_physical_precise_round(scale);
            let key = key_of((&text, current, (size.w, size.h, scale.to_bits()), self.theme.generation, style));
            let buffer: &mut UiBuffer = self.renderables.overlay_labels.entry(ws.0 | 1 << 63).or_default();
            let width = rect.size.w;
            buffer.update(renderer, key, size, |cr| {
                cr.scale(scale, scale);
                let layout = text_layout(cr, &fonts.scaled(0.9, true), &text, Some(width - 32.0));
                let (tw, th) = layout_size(&layout);
                let (x, y, ph) = (8.0, 8.0, th + 6.0);
                rounded_rect(cr, x, y, tw + 16.0, ph, [ph / 2.0; 4]);
                set_color(cr, if current { colors.accent } else { colors.bg.with_alpha(0.9) });
                let _ = cr.fill();
                cr.move_to(x + 8.0, y + 3.0);
                set_color(cr, if current { colors.on_accent } else { colors.fg });
                pangocairo::functions::show_layout(cr, &layout);
            });
            if let Some(element) = buffer.element(loc, shown as f32) {
                labels.push(OutputElements::Ui(element));
            }
        }
        out.extend(labels);

        let ring_params = PlaneParams {
            border_width: 3.0,
            border_color: colors.accent.with_alpha(shown as f32).premultiplied(),
            ..flat(ring, unit, rounding, shown as f32)
        };
        out.push(OutputElements::Thumbnail(plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::OverviewRing,
            Fill::Plate { color: [0.0; 4], plus: false },
            &ring_params,
            output_loc,
            scale,
        )));

        for cell in cells {
            let alpha = (cell.alpha * shown) as f32;
            let Some((owner, set)) = self.find_set(cell.set) else { continue };
            let empty = set.is_empty();
            let pinned = set.pinned.is_some();
            let current = self.workspace(owner).is_some_and(|w| w.set().id == cell.set);
            let previews = self.overview_previews(cell.set, area, stage);
            let radius = (corner * cell.rect.size.w / stage.size.w.max(1.0)).max(1.5);
            for (id, sub) in previews.into_iter().rev() {
                let Some(mapped) = self.windows.iter().find(|w| w.id == id) else { continue };
                let copy = self.overlay.as_ref().and_then(|o| o.thumbs.get(&id)).or(mapped.thumbnail.as_ref());
                let Some(copy) = copy else { continue };
                out.push(OutputElements::Thumbnail(plane_element(
                    &mut self.renderables,
                    shaders,
                    PlaneKey::OverviewWindow(id, cell.ws),
                    Fill::Texture(copy),
                    &flat(cell.rect, sub, radius, alpha),
                    output_loc,
                    scale,
                )));
            }
            let (border_width, border_color) = match (current, pinned) {
                (_, true) => (1.5, colors.pinned_inactive),
                (true, false) => (1.5, colors.inactive),
                _ => (0.0, colors.inactive),
            };
            // The panel colour, see-through for the empty board.
            let fill = colors.bg.with_alpha(colors.bg.0[3] * if empty { 0.55 } else { 0.8 } * alpha);
            let params = PlaneParams {
                border_width,
                border_color: border_color.with_alpha(alpha).premultiplied(),
                ..flat(cell.rect, unit, rounding, 1.0)
            };
            out.push(OutputElements::Thumbnail(plane_element(
                &mut self.renderables,
                shaders,
                PlaneKey::OverviewPlate(cell.set, cell.ws),
                Fill::Plate { color: fill.premultiplied(), plus: empty },
                &params,
                output_loc,
                scale,
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_centre_while_they_fit() {
        // Three of 100 with 10 between: 320 in 500.
        assert_eq!(row_start(3, 100.0, 10.0, 500.0, 0.0), 90.0);
        assert_eq!(row_start(3, 100.0, 10.0, 500.0, 2.0), 90.0);
        assert_eq!(row_start(0, 100.0, 10.0, 500.0, 0.0), 250.0);
    }

    #[test]
    fn long_rows_follow_the_focus() {
        // Ten of 100 with 10 between: 1090 in 300.
        assert_eq!(row_start(10, 100.0, 10.0, 300.0, 0.0), 0.0);
        // The fifth (at 440..540) in the middle of 300: starts at 490 - 150 = 340.
        assert_eq!(row_start(10, 100.0, 10.0, 300.0, 4.0), -340.0);
        // Not past the end.
        assert_eq!(row_start(10, 100.0, 10.0, 300.0, 9.0), -790.0);
        // In between two (gliding).
        let a = row_start(10, 100.0, 10.0, 300.0, 4.0);
        let b = row_start(10, 100.0, 10.0, 300.0, 5.0);
        let half = row_start(10, 100.0, 10.0, 300.0, 4.5);
        assert!((half - (a + b) / 2.0).abs() < 1e-9);
    }
}
