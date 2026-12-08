//! Drawing Alt+Tab's switcher, Super+Tab's overview, the share picker and the keys sheet
//! (`wm::overlay`) over the blurred screen, and finding what's under the pointer in them.

use std::time::{Duration, Instant};

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::Color32F;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};

use super::shaders::Shaders;
use super::thumbnail::{self, Due, Fill, PlaneParams, Thumbnail};
use super::{OutputElements, PREVIEW_DETAIL, PlaneKey, plane_element};
use crate::layout::set::SetId;
use crate::layout::tiling::Rect;
use crate::state::Irin;
use crate::ui::node::text::layout_on;
use crate::ui::{UiBuffer, key_of, layout_size, rounded_rect, set_color, style_key, text_layout};
use crate::wm::overlay::{Overlay, OverlayKind};
use crate::wm::share::ShareEntry;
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
/// The share picker's title and hint, and a heading over the screens or the windows.
const SHARE_TITLE_H: f64 = 64.0;
const HEADING_H: f64 = 30.0;
/// A screen's picture in the share picker is taken again at most this often.
const SCREEN_COPY_INTERVAL: Duration = Duration::from_millis(250);

/// A card's places: all of it, the picture in it and the label under the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardRects {
    pub card: Rect,
    pub picture: Rect,
    pub label: Rect,
}

/// The share picker's layout, global logical.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareGeometry {
    /// The title and the hint under it.
    pub title: Rect,
    pub headings: Vec<(&'static str, Rect)>,
    pub screens: Vec<CardRects>,
    /// Each window's card; `None` while scrolled out of view.
    pub windows: Vec<Option<CardRects>>,
    pub cols: usize,
}

/// A window's card in the share picker's grid on a screen `geo`: picture size, card size, and
/// how many fit in a row.
fn share_window_card(geo: Rect) -> (f64, f64, f64, f64, usize) {
    let avail = (geo.size.w - 2.0 * MARGIN).max(1.0);
    let th = (geo.size.h * 0.15).clamp(70.0, 180.0);
    let tw = th * 1.5;
    let (cw, ch) = (tw + 2.0 * PAD, PAD + th + 6.0 + LABEL_H + 4.0);
    let cols = (((avail + GAP) / (cw + GAP)).floor() as usize).max(1);
    (tw, th, cw, ch, cols)
}

/// Fits a picture `size` into `tw`×`th` at the top left `(x, y)` of a card's picture area,
/// centred.
fn fit_picture(x: f64, y: f64, tw: f64, th: f64, size: Size<f64, Logical>) -> Rect {
    let k = (tw / size.w.max(1.0)).min(th / size.h.max(1.0));
    let (pw, ph) = (size.w.max(1.0) * k, size.h.max(1.0) * k);
    Rect::new((x + (tw - pw) / 2.0, y + (th - ph) / 2.0).into(), (pw, ph).into())
}

/// The share picker on a screen `geo`: the title, then the screens (`screens` their logical
/// sizes) in a row as big as fits, then the windows in a grid scrolled so that window row
/// `focus_row` is in view when they don't all fit.
pub fn share_geometry(geo: Rect, screens: &[Size<f64, Logical>], windows: &[Size<f64, Logical>], focus_row: f64) -> ShareGeometry {
    let left = geo.loc.x + MARGIN;
    let avail = (geo.size.w - 2.0 * MARGIN).max(1.0);
    let mut y = geo.loc.y + MARGIN;
    let title = Rect::new((left, y).into(), (avail, SHARE_TITLE_H).into());
    y += SHARE_TITLE_H + 8.0;
    let mut headings = Vec::new();
    let mut screen_cells = Vec::new();
    if !screens.is_empty() {
        headings.push(("Screens", Rect::new((left, y).into(), (avail, HEADING_H).into())));
        y += HEADING_H;
        let th0 = (geo.size.h * 0.2).clamp(90.0, 240.0);
        let widths: Vec<f64> = screens.iter().map(|s| th0 * s.w / s.h.max(1.0)).collect();
        let total: f64 = widths.iter().map(|w| w + 2.0 * PAD).sum::<f64>() + GAP * (screens.len() - 1) as f64;
        // Smaller when they don't fit side by side.
        let f = (avail / total).min(1.0);
        let th = th0 * f;
        let ch = PAD + th + 6.0 + LABEL_H + 4.0;
        let mut x = left + (avail - total * f) / 2.0;
        for w in widths {
            let pw = w * f;
            let cw = pw + 2.0 * PAD;
            screen_cells.push(CardRects {
                card: Rect::new((x, y).into(), (cw, ch).into()),
                picture: Rect::new((x + PAD, y + PAD).into(), (pw, th).into()),
                label: Rect::new((x, y + PAD + th + 6.0).into(), (cw, LABEL_H).into()),
            });
            x += cw + GAP * f;
        }
        y += ch + 18.0;
    }
    let (tw, th, cw, ch, cols) = share_window_card(geo);
    let mut window_cells = Vec::new();
    if !windows.is_empty() {
        headings.push(("Windows", Rect::new((left, y).into(), (avail, HEADING_H).into())));
        y += HEADING_H;
        let rows = windows.len().div_ceil(cols);
        let top = y;
        let avail_h = (geo.loc.y + geo.size.h - MARGIN - top).max(ch);
        let total_h = rows as f64 * ch + rows.saturating_sub(1) as f64 * GAP;
        // From the top while they fit, else scrolled to the focused row.
        let y0 = top + if total_h <= avail_h { 0.0 } else { row_start(rows, ch, GAP, avail_h, focus_row) };
        let used = cols.min(windows.len());
        let grid_w = used as f64 * cw + used.saturating_sub(1) as f64 * GAP;
        let x0 = left + (avail - grid_w) / 2.0;
        for (i, size) in windows.iter().enumerate() {
            let (r, c) = (i / cols, i % cols);
            let (x, cy) = (x0 + c as f64 * (cw + GAP), y0 + r as f64 * (ch + GAP));
            let visible = cy >= top - 0.5 && cy + ch <= top + avail_h + 0.5;
            window_cells.push(visible.then(|| CardRects {
                card: Rect::new((x, cy).into(), (cw, ch).into()),
                picture: fit_picture(x + PAD, cy + PAD, tw, th, *size),
                label: Rect::new((x, cy + PAD + th + 6.0).into(), (cw, LABEL_H).into()),
            }));
        }
    }
    ShareGeometry { title, headings, screens: screen_cells, windows: window_cells, cols }
}

/// `a` moved `t` (0 to 1) of the way to `b`.
fn lerp_rect(a: Rect, b: Rect, t: f64) -> Rect {
    let f = |x: f64, y: f64| x + (y - x) * t;
    Rect::new((f(a.loc.x, b.loc.x), f(a.loc.y, b.loc.y)).into(), (f(a.size.w, b.size.w), f(a.size.h, b.size.h)).into())
}

/// A card's label: `title` with the app's `icon` before it (bold when `selected`), and
/// `caption` under it, centred in `w`×`h`.
#[allow(clippy::too_many_arguments)]
fn draw_card_label(
    cr: &cairo::Context,
    fonts: &crate::ui::node::text::Fonts,
    colors: &crate::theme::Colors,
    (w, h): (f64, f64),
    title: &str,
    caption: &str,
    icon: Option<&cairo::ImageSurface>,
    selected: bool,
) {
    let font = if selected { fonts.scaled(1.0, true) } else { fonts.body.clone() };
    let icon_w = if icon.is_some() { 18.0 + 6.0 } else { 0.0 };
    let layout = text_layout(cr, &font, title, Some(w - 2.0 * PAD - icon_w));
    let (tw, th) = layout_size(&layout);
    let x = ((w - tw - icon_w) / 2.0).max(PAD);
    if let Some(icon) = icon {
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
    let small = text_layout(cr, &fonts.small, caption, Some(w - 2.0 * PAD));
    let (cw, _) = layout_size(&small);
    cr.move_to(((w - cw) / 2.0).max(PAD), (th + 3.0).min(h - 14.0));
    set_color(cr, colors.dim);
    pangocairo::functions::show_layout(cr, &small);
}

/// What the keys sheet says under its title.
const KEYS_HINT: &str = "From your config  ·  Esc or a click closes  ·  pressing a bind runs it";
/// The rules the default binds follow, for a newcomer to guess the rest by.
const KEYS_RULES: &str = "With the arrows and more: + Shift moves the window  ·  + Ctrl sizes  ·  + Alt arranges";

/// Sizes in the keys sheet at a scale `s` (smaller when it doesn't fit).
struct SheetMetrics {
    s: f64,
    heading: String,
    body: String,
    cap: String,
    cap_h: f64,
}

impl SheetMetrics {
    fn new(cr: &cairo::Context, fonts: &crate::ui::node::text::Fonts, s: f64) -> SheetMetrics {
        let cap = fonts.scaled(0.85 * s, true);
        let cap_h = layout_size(&layout_on(cr, &cap, "Ag", None, false)).1 + 4.0 * s;
        SheetMetrics { s, heading: fonts.scaled(0.95 * s, true), body: fonts.scaled(1.0 * s, false), cap, cap_h }
    }

    fn pad(&self) -> f64 {
        14.0 * self.s
    }

    fn cap_gap(&self) -> f64 {
        4.0 * self.s
    }
}

/// A line of key caps: each cap's layout and width, and the line's whole width.
type CapLine = (Vec<(pango::Layout, f64)>, f64);

fn key_caps(cr: &cairo::Context, m: &SheetMetrics, caps: &[String]) -> CapLine {
    let laid: Vec<(pango::Layout, f64)> = caps
        .iter()
        .map(|cap| {
            let layout = layout_on(cr, &m.cap, cap, None, false);
            let w = layout_size(&layout).0 + 12.0 * m.s;
            (layout, w.max(m.cap_h))
        })
        .collect();
    let width = laid.iter().map(|(_, w)| w).sum::<f64>() + m.cap_gap() * laid.len().saturating_sub(1) as f64;
    (laid, width)
}

/// One section's card `col_w` wide: measured, and drawn at `at` when given. Returns its height.
fn key_section(
    cr: &cairo::Context,
    m: &SheetMetrics,
    colors: &crate::theme::Colors,
    radius: f64,
    section: &crate::config::keysheet::Section,
    col_w: f64,
    at: Option<(f64, f64, f64)>,
) -> f64 {
    let s = m.s;
    let pad = m.pad();
    let inner = col_w - 2.0 * pad;
    let heading = layout_on(cr, &m.heading, section.title, Some(inner), false);
    let heading_h = layout_size(&heading).1;
    if let Some((x, y, h)) = at {
        rounded_rect(cr, x, y, col_w, h, [radius; 4]);
        set_color(cr, colors.bg.with_alpha(colors.bg.0[3] * 0.6));
        let _ = cr.fill_preserve();
        set_color(cr, colors.fg.with_alpha(0.08));
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        cr.move_to(x + pad, y + pad);
        set_color(cr, colors.accent);
        pangocairo::functions::show_layout(cr, &heading);
    }
    let rows: Vec<Vec<CapLine>> =
        section.rows.iter().map(|row| row.keys.iter().map(|caps| key_caps(cr, m, caps)).collect()).collect();
    // The words start past the section's widest keys (not past more than half of it).
    let keys_w = rows.iter().flatten().map(|(_, w)| *w).fold(0.0, f64::max).min(inner * 0.5);
    let line_gap = 3.0 * s;
    let mut y = pad + heading_h + 8.0 * s;
    for (row, lines) in section.rows.iter().zip(&rows) {
        let own_w = lines.iter().map(|(_, w)| *w).fold(0.0, f64::max);
        let text_x = keys_w.max(own_w) + 14.0 * s;
        let words = layout_on(cr, &m.body, &row.what, Some((inner - text_x).max(40.0)), true);
        let (_, words_h) = layout_size(&words);
        let first_line = layout_size(&layout_on(cr, &m.body, "Ag", None, false)).1;
        let keys_h = lines.len() as f64 * m.cap_h + lines.len().saturating_sub(1) as f64 * line_gap;
        let row_h = keys_h.max(words_h + (m.cap_h - first_line).max(0.0));
        if let Some((x0, y0, _)) = at {
            let mut ly = y0 + y;
            for (caps, _) in lines {
                let mut cx = x0 + pad;
                let last = caps.len().saturating_sub(1);
                for (i, (layout, w)) in caps.iter().enumerate() {
                    rounded_rect(cr, cx, ly, *w, m.cap_h, [5.0 * s; 4]);
                    set_color(cr, colors.fg.with_alpha(if i == last { 0.16 } else { 0.08 }));
                    let _ = cr.fill_preserve();
                    set_color(cr, colors.fg.with_alpha(0.18));
                    cr.set_line_width(1.0);
                    let _ = cr.stroke();
                    let (tw, th) = layout_size(layout);
                    cr.move_to(cx + (w - tw) / 2.0, ly + (m.cap_h - th) / 2.0);
                    set_color(cr, if i == last { colors.fg } else { colors.dim });
                    pangocairo::functions::show_layout(cr, layout);
                    cx += w + m.cap_gap();
                }
                ly += m.cap_h + line_gap;
            }
            cr.move_to(x0 + pad + text_x, y0 + y + (m.cap_h - first_line).max(0.0) / 2.0);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &words);
        }
        y += row_h + 7.0 * s;
    }
    y - 7.0 * s + pad
}

/// The keys sheet in `w`×`h` (logical, `cr` scaled already): the title, then the sections as
/// cards packed into columns, everything smaller until it fits.
fn draw_key_sheet(
    cr: &cairo::Context,
    fonts: &crate::ui::node::text::Fonts,
    colors: &crate::theme::Colors,
    radius: f64,
    (w, h): (f64, f64),
    sections: &[crate::config::keysheet::Section],
) {
    let title = layout_on(cr, &fonts.scaled(1.45, true), "Keys", None, false);
    let hint = layout_on(cr, &fonts.body, KEYS_HINT, Some(w - 2.0 * MARGIN), false);
    let rules = layout_on(cr, &fonts.body, KEYS_RULES, Some(w - 2.0 * MARGIN), false);
    let title_h = layout_size(&title).1 + 4.0 + layout_size(&hint).1 + 2.0 + layout_size(&rules).1;
    let avail_w = (w - 2.0 * MARGIN).max(100.0);
    let avail_h = (h - 2.0 * MARGIN - title_h - 24.0).max(100.0);

    struct Fit {
        metrics: SheetMetrics,
        col_w: f64,
        gap: f64,
        cols: usize,
        /// Each section's column, top and height.
        places: Vec<(usize, f64, f64)>,
        grid_h: f64,
    }
    let mut fit: Option<Fit> = None;
    for step in 0..=8 {
        let s = 1.0 - f64::from(step) * 0.05;
        let metrics = SheetMetrics::new(cr, fonts, s);
        let gap = 18.0 * s;
        let cols = (((avail_w + gap) / (400.0 * s + gap)).floor() as usize).clamp(1, sections.len().max(1));
        let col_w = ((avail_w - gap * (cols - 1) as f64) / cols as f64).min(600.0 * s);
        // Each section into the column that's shortest so far, in order.
        let mut tops = vec![0.0f64; cols];
        let places: Vec<(usize, f64, f64)> = sections
            .iter()
            .map(|section| {
                let height = key_section(cr, &metrics, colors, radius, section, col_w, None);
                let col = (0..cols).min_by(|a, b| tops[*a].total_cmp(&tops[*b])).unwrap_or(0);
                let top = tops[col];
                tops[col] += height + gap;
                (col, top, height)
            })
            .collect();
        let grid_h = tops.iter().copied().fold(0.0, f64::max) - gap;
        let fits = grid_h <= avail_h;
        fit = Some(Fit { metrics, col_w, gap, cols, places, grid_h });
        if fits {
            break;
        }
    }
    let Some(fit) = fit else { return };

    // The whole block in the middle of the screen, the title over the grid.
    let used_cols = fit.places.iter().map(|p| p.0 + 1).max().unwrap_or(1).min(fit.cols);
    let grid_w = used_cols as f64 * fit.col_w + (used_cols.saturating_sub(1)) as f64 * fit.gap;
    let block_h = title_h + 24.0 + fit.grid_h.min(avail_h);
    let top = MARGIN + ((h - 2.0 * MARGIN - block_h) / 2.0).max(0.0);
    let left = (w - grid_w) / 2.0;
    let (tw, _) = layout_size(&title);
    cr.move_to((w - tw) / 2.0, top);
    set_color(cr, colors.fg);
    pangocairo::functions::show_layout(cr, &title);
    let (hw, hh) = layout_size(&hint);
    let hint_top = top + layout_size(&title).1 + 4.0;
    cr.move_to((w - hw) / 2.0, hint_top);
    set_color(cr, colors.dim);
    pangocairo::functions::show_layout(cr, &hint);
    let (rw, _) = layout_size(&rules);
    cr.move_to((w - rw) / 2.0, hint_top + hh + 2.0);
    pangocairo::functions::show_layout(cr, &rules);
    let grid_top = top + title_h + 24.0;
    for (section, &(col, y, height)) in sections.iter().zip(&fit.places) {
        let x = left + col as f64 * (fit.col_w + fit.gap);
        key_section(cr, &fit.metrics, colors, radius, section, fit.col_w, Some((x, grid_top + y, height)));
    }
}

/// A choice in the share picker, global logical.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareCell {
    /// Its place among the picker's choices (screens first).
    pub index: usize,
    pub entry: ShareEntry,
    pub card: Rect,
    pub picture: Rect,
    pub label: Rect,
}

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
    Share {
        cells: Vec<ShareCell>,
        ring: Rect,
        title: Rect,
        headings: Vec<(&'static str, Rect)>,
    },
    /// The keys sheet fills the screen.
    Keys {
        area: Rect,
    },
    /// "Quit irin?": a card in the middle with its two buttons.
    Quit {
        card: Rect,
        stay: Rect,
        quit: Rect,
    },
}

/// The quit question's card and its buttons.
const QUIT_CARD: (f64, f64) = (440.0, 200.0);
const QUIT_BUTTON: (f64, f64) = (168.0, 44.0);

/// What the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq)]
enum OverlayHit {
    Window(usize),
    Board(usize, usize),
    Share(usize),
    /// The quit question's buttons: true for Quit.
    Quit(bool),
}

impl Irin {
    /// How much the overlay shows on `output` (0 when it's not there).
    pub fn overlay_shown_on(&self, output: &Output) -> f64 {
        self.overlay.as_ref().filter(|o| o.output == *output).map_or(0.0, |o| o.shown(Instant::now()))
    }

    fn overlay_layout(&self, overlay: &Overlay, now: Instant) -> OverlayLayout {
        let geo = output_geometry(&overlay.output).to_f64();
        let avail = (geo.size.w - 2.0 * MARGIN).max(1.0);
        match &overlay.kind {
            OverlayKind::Keys { .. } => OverlayLayout::Keys { area: geo },
            OverlayKind::Quit { .. } => {
                let (cw, ch) = QUIT_CARD;
                let card = Rectangle::new((geo.loc.x + (geo.size.w - cw) / 2.0, geo.loc.y + (geo.size.h - ch) / 2.0).into(), (cw, ch).into());
                let (bw, bh) = QUIT_BUTTON;
                let y = card.loc.y + ch - 24.0 - bh;
                let stay = Rectangle::new((card.loc.x + cw / 2.0 - 8.0 - bw, y).into(), (bw, bh).into());
                let quit = Rectangle::new((card.loc.x + cw / 2.0 + 8.0, y).into(), (bw, bh).into());
                OverlayLayout::Quit { card, stay, quit }
            }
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
            OverlayKind::Share { picker, prev, ring, scroll } => {
                let screens: Vec<Size<f64, Logical>> = picker
                    .screens
                    .iter()
                    .map(|name| {
                        let output = self.outputs.iter().find(|o| o.output.name() == *name);
                        output.map_or_else(|| (16.0, 9.0).into(), |o| output_geometry(&o.output).size.to_f64())
                    })
                    .collect();
                let windows: Vec<Size<f64, Logical>> = picker
                    .windows
                    .iter()
                    .map(|id| self.window(*id).map_or_else(|| (16.0, 10.0).into(), |w| w.window.geometry().size.to_f64()))
                    .collect();
                let g = share_geometry(geo, &screens, &windows, scroll.value(now));
                let mut cells: Vec<ShareCell> = g
                    .screens
                    .iter()
                    .zip(&picker.screens)
                    .enumerate()
                    .map(|(index, (r, name))| ShareCell {
                        index,
                        entry: ShareEntry::Screen(name.clone()),
                        card: r.card,
                        picture: r.picture,
                        label: r.label,
                    })
                    .collect();
                for (w, (r, id)) in g.windows.iter().zip(&picker.windows).enumerate() {
                    if let Some(r) = r {
                        let index = picker.screens.len() + w;
                        cells.push(ShareCell { index, entry: ShareEntry::Window(*id), card: r.card, picture: r.picture, label: r.label });
                    }
                }
                let at = |i: usize| cells.iter().find(|c| c.index == i).map(|c| c.card);
                let ring = match (at(*prev), at(picker.selected)) {
                    (Some(a), Some(b)) => lerp_rect(a, b, ring.value(now)),
                    (_, Some(b)) => b,
                    _ => Rect::default(),
                };
                OverlayLayout::Share { cells, ring, title: g.title, headings: g.headings }
            }
        }
    }

    /// How many windows the share picker shows in a row on `output`.
    pub fn share_cols(&self, output: &Output) -> usize {
        share_window_card(output_geometry(output).to_f64()).4
    }

    /// Takes a picture of `output` (its `elements`, as composed for it) for the share picker,
    /// when it shows that screen and the last one is old enough.
    pub(crate) fn refresh_share_screen(&mut self, renderer: &mut GlesRenderer, output: &Output, elements: &[&OutputElements]) {
        let Some(overlay) = self.overlay.as_ref() else { return };
        let OverlayKind::Share { picker, .. } = &overlay.kind else { return };
        let name = output.name();
        if !picker.screens.contains(&name) {
            return;
        }
        let now: Duration = self.clock.now().into();
        if overlay.screens.get(&name).is_some_and(|t| now.saturating_sub(t.rendered_at) < SCREEN_COPY_INTERVAL) {
            return;
        }
        let Some(mode) = output.current_mode() else { return };
        let size = output.current_transform().transform_size(mode.size);
        let scale = output.current_scale().fractional_scale();
        let clear = Color32F::from(self.config.decoration.background.premultiplied());
        let picker_output = overlay.output.clone();
        let reuse = overlay.screens.get(&name).map(|t| t.texture.clone());
        match thumbnail::render_elements_copy(renderer, elements, size, scale, clear, reuse) {
            Ok(texture) => {
                let Some(overlay) = self.overlay.as_mut() else { return };
                match overlay.screens.get_mut(&name) {
                    Some(t) => {
                        t.texture = texture;
                        t.rendered_at = now;
                        t.commit.increment();
                    }
                    None => {
                        let t = Thumbnail { texture, commits: 0, rendered_at: now, scale, commit: CommitCounter::default() };
                        overlay.screens.insert(name, t);
                    }
                }
                // The picker shows it at its next frame.
                self.queue_redraw(&picker_output);
            }
            Err(err) => tracing::debug!("couldn't take a picture of {name} for the share picker: {err:?}"),
        }
    }

    /// While the share picker is open on another output: whether it wants a picture of
    /// `output`.
    pub(crate) fn share_picker_elsewhere(&self, output: &Output) -> bool {
        self.overlay.as_ref().is_some_and(|o| matches!(o.kind, OverlayKind::Share { .. }) && o.output != *output)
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
            OverlayLayout::Share { cells, .. } => cells.iter().find(|c| c.card.contains(pos)).map(|c| OverlayHit::Share(c.index)),
            // A click anywhere closes it.
            OverlayLayout::Keys { .. } => None,
            OverlayLayout::Quit { stay, quit, .. } => {
                if quit.contains(pos) {
                    Some(OverlayHit::Quit(true))
                } else if stay.contains(pos) {
                    Some(OverlayHit::Quit(false))
                } else {
                    None
                }
            }
        }
    }

    /// The pointer moved over the overlay: a window under it in the switcher gets picked.
    pub fn overlay_hover(&mut self, pos: Point<f64, Logical>) {
        if let Some(OverlayHit::Share(index)) = self.overlay_hit(pos) {
            return self.share_select(index);
        }
        // The quit question's buttons light up under the pointer.
        let quit_hover = match self.overlay_hit(pos) {
            Some(OverlayHit::Quit(yes)) => Some(yes),
            _ => None,
        };
        if let Some(Overlay { kind: OverlayKind::Quit { hover }, output, .. }) = self.overlay.as_mut() {
            if *hover != quit_hover {
                *hover = quit_hover;
                let output = output.clone();
                self.queue_redraw(&output);
            }
            return;
        }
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
        if hit == Some(OverlayHit::Quit(true)) {
            return self.quit_now();
        }
        let Some(overlay) = self.overlay.as_mut() else { return };
        match (hit, &mut overlay.kind) {
            (Some(OverlayHit::Window(index)), OverlayKind::Switcher { switcher, .. }) => switcher.selected = index,
            (Some(OverlayHit::Board(c, r)), OverlayKind::Overview { overview, .. }) => {
                overview.col = c;
                if let Some(column) = overview.columns.get_mut(c) {
                    column.row = r;
                }
            }
            (Some(OverlayHit::Share(index)), OverlayKind::Share { picker, .. }) => picker.selected = index,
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
            OverlayLayout::Share { cells, ring, title, headings } => {
                self.share_elements(renderer, shaders, output, scale, shown, &cells, ring, title, &headings, out)
            }
            OverlayLayout::Keys { area } => self.keys_elements(renderer, output, scale, shown, area, out),
            OverlayLayout::Quit { card, stay, quit } => self.quit_elements(renderer, output, scale, shown, (card, stay, quit), out),
        }
    }

    /// The keys sheet: drawn whole into one buffer the size of the screen, again only when the
    /// binds, the size or the theme change.
    fn keys_elements(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64, shown: f64, area: Rect, out: &mut Vec<OutputElements>) {
        let Some(OverlayKind::Keys { sections }) = self.overlay.as_ref().map(|o| &o.kind) else { return };
        let sections = sections.clone();
        let fonts = crate::ui::node::text::Fonts::new(&self.config.ui);
        let colors = self.theme.colors;
        let radius = self.config.ui.radius;
        let size: Size<i32, Physical> = area.size.to_physical_precise_round(scale);
        let loc: Point<i32, Physical> = (area.loc - output_geometry(output).loc.to_f64()).to_physical_precise_round(scale);
        let key = key_of((&sections, (size.w, size.h, scale.to_bits()), self.theme.generation, style_key(&self.config.ui)));
        let (w, h) = (area.size.w, area.size.h);
        let buffer = self.renderables.overlay_labels.entry(1 << 59).or_default();
        buffer.update(renderer, key, size, |cr| {
            cr.scale(scale, scale);
            draw_key_sheet(cr, &fonts, &colors, radius, (w, h), &sections);
        });
        out.extend(buffer.element(loc, shown as f32).map(OutputElements::Ui));
    }

    /// The quit question: its card, what it asks, and its buttons (the keys that answer on
    /// them), the one under the pointer lit.
    fn quit_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scale: f64,
        shown: f64,
        (card, stay, quit): (Rect, Rect, Rect),
        out: &mut Vec<OutputElements>,
    ) {
        let Some(OverlayKind::Quit { hover }) = self.overlay.as_ref().map(|o| &o.kind) else { return };
        let hover = *hover;
        let fonts = crate::ui::node::text::Fonts::new(&self.config.ui);
        let (colors, palette) = (self.theme.colors, self.theme.palette.clone());
        let radius = self.config.ui.radius;
        let size: Size<i32, Physical> = card.size.to_physical_precise_round(scale);
        let loc: Point<i32, Physical> = (card.loc - output_geometry(output).loc.to_f64()).to_physical_precise_round(scale);
        let key = key_of((hover, (size.w, size.h, scale.to_bits()), self.theme.generation, style_key(&self.config.ui)));
        let (w, h) = (card.size.w, card.size.h);
        let local = |r: Rect| (r.loc.x - card.loc.x, r.loc.y - card.loc.y, r.size.w, r.size.h);
        let (stay, quit) = (local(stay), local(quit));
        let buffer = self.renderables.overlay_labels.entry((1 << 59) + 1).or_default();
        buffer.update(renderer, key, size, |cr| {
            cr.scale(scale, scale);
            rounded_rect(cr, 0.0, 0.0, w, h, [radius; 4]);
            set_color(cr, colors.bg.with_alpha(0.98));
            let _ = cr.fill_preserve();
            set_color(cr, colors.highlight);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            let title = layout_on(cr, &fonts.scaled(1.4, true), "Quit irin?", Some(w - 48.0), false);
            let (tw, _) = layout_size(&title);
            cr.move_to((w - tw) / 2.0, 30.0);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &title);
            let body = layout_on(cr, &fonts.small, "Every app in this session closes with it.", Some(w - 48.0), false);
            let (bw, _) = layout_size(&body);
            cr.move_to((w - bw) / 2.0, 74.0);
            set_color(cr, colors.dim);
            pangocairo::functions::show_layout(cr, &body);
            let button = |(x, y, bw, bh): (f64, f64, f64, f64), label: &str, fill: crate::config::Color, ink: crate::config::Color| {
                rounded_rect(cr, x, y, bw, bh, [bh / 2.0; 4]);
                set_color(cr, fill);
                let _ = cr.fill();
                let text = layout_on(cr, &fonts.scaled(1.0, true), label, Some(bw - 16.0), false);
                let (lw, lh) = layout_size(&text);
                cr.move_to(x + (bw - lw) / 2.0, y + (bh - lh) / 2.0);
                set_color(cr, ink);
                pangocairo::functions::show_layout(cr, &text);
            };
            let stay_fill = colors.fg.with_alpha(if hover == Some(false) { 0.16 } else { 0.08 });
            button(stay, "Stay  (N)", stay_fill, colors.fg);
            let error = palette.get(crate::theme::Role::Error);
            let quit_fill = if hover == Some(true) { error } else { error.with_alpha(0.85) };
            button(quit, "Quit  (Y)", quit_fill, palette.get(crate::theme::Role::OnError));
        });
        out.extend(buffer.element(loc, shown as f32).map(OutputElements::Ui));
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
            OverlayLayout::Share { cells, .. } => cells
                .iter()
                .filter_map(|c| {
                    let ShareEntry::Window(id) = c.entry else { return None };
                    let w = self.window(id)?.window.geometry().size.w;
                    Some((id, scale * (c.picture.size.w / f64::from(w.max(1))).min(1.0)))
                })
                .collect(),
            OverlayLayout::Keys { .. } | OverlayLayout::Quit { .. } => return,
        };
        let fps = self.config.layout.stage.thumbnail_fps.max(1);
        let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
        let now: Duration = self.clock.now().into();
        let mut retry_in: Option<Duration> = None;
        let mut made = 0;
        let Irin { overlay, windows, .. } = self;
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

    /// The window settings view's live pictures of the windows its rule picks, where the panel
    /// laid them out (over their cards).
    pub(super) fn inspect_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        output: &Output,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(shaders) = shaders else { return };
        if self.irinmenu.panel.output.as_ref() != Some(output) {
            return;
        }
        let (Some(panel), Some(inspect)) = (self.irinmenu.panel_rect_drawn(), self.irinmenu.panel.inspect.as_ref()) else { return };
        let previews: Vec<(WindowId, Rect)> =
            inspect.previews.iter().map(|(id, r)| (*id, Rectangle::new(r.loc + panel.loc, r.size))).collect();
        // Fresh copies, as the switcher keeps them.
        let fps = self.config.layout.stage.thumbnail_fps.max(1);
        let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
        let now: Duration = self.clock.now().into();
        let mut retry_in: Option<Duration> = None;
        let mut made = 0;
        {
            let Irin { irinmenu, windows, .. } = &mut *self;
            let Some(inspect) = irinmenu.panel.inspect.as_mut() else { return };
            for (id, r) in &previews {
                let Some(mapped) = windows.iter().find(|w| w.id == *id) else { continue };
                let detail = scale * (r.size.w / f64::from(mapped.window.geometry().size.w.max(1))).min(1.0);
                match thumbnail::due(inspect.thumbs.get(id), mapped.commits, detail, interval, now) {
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
                let mut slot = inspect.thumbs.remove(id);
                thumbnail::refresh(renderer, &mut slot, &mapped.window, mapped.commits, detail, now);
                if let Some(copy) = slot {
                    inspect.thumbs.insert(*id, copy);
                }
            }
        }
        self.schedule_thumbnail_retry(output, retry_in);
        let output_loc = output_geometry(output).loc.to_f64();
        let focal = self.config.layout.stage.perspective;
        let Irin { irinmenu, windows, renderables, .. } = self;
        let Some(inspect) = irinmenu.panel.inspect.as_ref() else { return };
        for (id, r) in previews {
            let Some(mapped) = windows.iter().find(|w| w.id == id) else { continue };
            let Some(copy) = inspect.thumbs.get(&id).or(mapped.thumbnail.as_ref()) else { continue };
            let params = PlaneParams {
                plane: r,
                tilt: 0.0,
                focal,
                sub: Rectangle::from_size((1.0, 1.0).into()),
                radius: 8.0,
                border_width: 0.0,
                border_color: [0.0; 4],
                alpha: 1.0,
            };
            out.push(OutputElements::Thumbnail(plane_element(
                renderables,
                shaders,
                PlaneKey::InspectWindow(id),
                Fill::Texture(copy),
                &params,
                output_loc,
                scale,
            )));
        }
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
        let Irin { overlay, windows, renderables, .. } = self;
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
                draw_card_label(cr, &fonts, &colors, (w, h), &item.title, &item.caption, icon.as_ref(), is_selected);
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

    /// The share picker's elements on `output` (front to back): the title and the headings,
    /// a card per screen and per window with its live picture and label, and the selection.
    #[allow(clippy::too_many_arguments)]
    fn share_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        output: &Output,
        scale: f64,
        shown: f64,
        cells: &[ShareCell],
        ring: Rect,
        title: Rect,
        headings: &[(&'static str, Rect)],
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
            Some(OverlayKind::Share { picker, .. }) => picker.selected,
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
        let fonts = crate::ui::node::text::Fonts::new(&self.config.ui);
        let style = style_key(&self.config.ui);
        let generation = self.theme.generation;
        let mut labels = Vec::new();

        // The title and the hint, then a heading over each group.
        let mut text_block = |renderer: &mut GlesRenderer, key_id: u64, rect: Rect, lines: &[(String, bool)]| {
            let size: Size<i32, Physical> = rect.size.to_physical_precise_round(scale);
            let loc: Point<i32, Physical> = (rect.loc - output_loc).to_physical_precise_round(scale);
            let key = key_of((lines, (size.w, size.h, scale.to_bits()), generation, style));
            let buffer: &mut UiBuffer = self.renderables.overlay_labels.entry(key_id).or_default();
            let width = rect.size.w;
            buffer.update(renderer, key, size, |cr| {
                cr.scale(scale, scale);
                let mut y = 0.0;
                for (text, big) in lines {
                    let font = if *big { fonts.scaled(1.45, true) } else { fonts.body.clone() };
                    let layout = text_layout(cr, &font, text, Some(width));
                    let (tw, th) = layout_size(&layout);
                    cr.move_to(((width - tw) / 2.0).max(0.0), y);
                    set_color(cr, if *big { colors.fg } else { colors.dim });
                    pangocairo::functions::show_layout(cr, &layout);
                    y += th + 4.0;
                }
            });
            buffer.element(loc, alpha)
        };
        let header = [("Share your screen or a window".to_string(), true), ("Enter shares · Esc cancels".to_string(), false)];
        labels.extend(text_block(renderer, 1 << 60, title, &header).map(OutputElements::Ui));
        for (i, (text, rect)) in headings.iter().enumerate() {
            labels.extend(text_block(renderer, (1 << 60) | (i as u64 + 1), *rect, &[(text.to_string(), false)]).map(OutputElements::Ui));
        }

        // What each card says, and its icon.
        let icon_px = (18.0 * scale).round().max(1.0) as u32;
        let theme = self.config.ui.icon_theme.clone();
        struct Item {
            title: String,
            caption: String,
            icon: Option<String>,
            /// The window's width, for its picture's corners.
            window_w: Option<f64>,
        }
        let here = self.overlay.as_ref().map(|o| o.output.name());
        let items: Vec<Item> = cells
            .iter()
            .map(|cell| match &cell.entry {
                ShareEntry::Screen(name) => {
                    let output = self.outputs.iter().map(|o| &o.output).find(|o| o.name() == *name);
                    let mode = output.and_then(|o| o.current_mode());
                    let mut caption = mode.map_or_else(String::new, |m| {
                        format!("{}×{} · {} Hz", m.size.w, m.size.h, (f64::from(m.refresh) / 1000.0).round())
                    });
                    if here.as_deref() == Some(name.as_str()) {
                        caption.push_str(" · this screen");
                    }
                    Item { title: name.clone(), caption, icon: None, window_w: None }
                }
                ShareEntry::Window(id) => {
                    let Some(mapped) = self.window(*id) else {
                        return Item { title: String::new(), caption: String::new(), icon: None, window_w: None };
                    };
                    let pinned = self.workspace(mapped.workspace).is_some_and(|w| w.is_pinned(*id));
                    let app_id = mapped.app_id.clone();
                    Item {
                        title: if mapped.title.is_empty() { app_id.clone() } else { mapped.title.clone() },
                        caption: self.workspace_caption(mapped.workspace, pinned),
                        icon: (!app_id.is_empty()).then(|| {
                            self.launcher.index.find(&app_id).and_then(|app| app.icon.clone()).unwrap_or_else(|| app_id.to_lowercase())
                        }),
                        window_w: Some(f64::from(mapped.window.geometry().size.w.max(1))),
                    }
                }
            })
            .collect();
        let icons: Vec<Option<cairo::ImageSurface>> =
            items.iter().map(|item| item.icon.as_ref().and_then(|n| self.icons.get(n, icon_px, &theme)).cloned()).collect();

        let mut pictures = Vec::new();
        let mut cards = Vec::new();
        let Irin { overlay, windows, renderables, .. } = self;
        for ((cell, item), icon) in cells.iter().zip(&items).zip(icons) {
            // The live picture: the picker's copy (the rail's for a window, until it has one),
            // else a plate.
            let (copy, key, picture_radius) = match &cell.entry {
                ShareEntry::Screen(name) => {
                    (overlay.as_ref().and_then(|o| o.screens.get(name)), PlaneKey::ShareScreen(cell.index), corner.min(6.0))
                }
                ShareEntry::Window(id) => {
                    let mapped = windows.iter().find(|w| w.id == *id);
                    let copy = overlay.as_ref().and_then(|o| o.thumbs.get(id)).or(mapped.and_then(|m| m.thumbnail.as_ref()));
                    let r = (corner * cell.picture.size.w / item.window_w.unwrap_or(1.0)).max(2.0);
                    (copy, PlaneKey::ShareWindow(*id), r)
                }
            };
            let fill = match copy {
                Some(copy) => Fill::Texture(copy),
                None => Fill::Plate { color: colors.bg.with_alpha(0.9).premultiplied(), plus: false },
            };
            pictures.push(OutputElements::Thumbnail(plane_element(
                renderables,
                shaders,
                key,
                fill,
                &flat(cell.picture, picture_radius),
                output_loc,
                scale,
            )));
            let card = Fill::Plate { color: colors.bg.with_alpha(colors.bg.0[3] * 0.55).premultiplied(), plus: false };
            cards.push(OutputElements::Thumbnail(plane_element(
                renderables,
                shaders,
                PlaneKey::ShareCard(cell.index),
                card,
                &flat(cell.card, radius),
                output_loc,
                scale,
            )));

            let size: Size<i32, Physical> = cell.label.size.to_physical_precise_round(scale);
            let loc: Point<i32, Physical> = (cell.label.loc - output_loc).to_physical_precise_round(scale);
            let is_selected = cell.index == selected;
            let key = key_of((&item.title, &item.caption, is_selected, icon.is_some(), (size.w, size.h, scale.to_bits()), generation, style));
            let (w, h) = (cell.label.size.w, cell.label.size.h);
            let label_id = match &cell.entry {
                ShareEntry::Screen(_) => (1 << 62) | cell.index as u64,
                ShareEntry::Window(id) => (1 << 61) | id.0,
            };
            let buffer = renderables.overlay_labels.entry(label_id).or_default();
            buffer.update(renderer, key, size, |cr| {
                cr.scale(scale, scale);
                draw_card_label(cr, &fonts, &colors, (w, h), &item.title, &item.caption, icon.as_ref(), is_selected);
            });
            if let Some(element) = buffer.element(loc, alpha) {
                labels.push(OutputElements::Ui(element));
            }
        }

        let ring_params = PlaneParams { border_width: 2.5, border_color: colors.accent.with_alpha(alpha).premultiplied(), ..flat(ring, radius) };
        let ring_element = plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::ShareRing,
            Fill::Plate { color: [0.0; 4], plus: false },
            &ring_params,
            output_loc,
            scale,
        );
        let highlight = plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::ShareHighlight,
            Fill::Plate { color: colors.accent.with_alpha(0.2).premultiplied(), plus: false },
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(w: f64, h: f64) -> Size<f64, Logical> {
        Size::from((w, h))
    }

    #[test]
    fn the_share_picker_fits_screens_and_windows() {
        let geo = Rect::new((0.0, 0.0).into(), (1728.0, 1080.0).into());
        let g = share_geometry(geo, &[screen(2752.0, 1152.0), screen(1728.0, 1080.0)], &[screen(800.0, 600.0); 3], 0.0);
        assert_eq!(g.headings.iter().map(|(t, _)| *t).collect::<Vec<_>>(), ["Screens", "Windows"]);
        assert_eq!(g.screens.len(), 2);
        // The screens keep their shapes, side by side, centred.
        let (a, b) = (g.screens[0].picture, g.screens[1].picture);
        assert!((a.size.w / a.size.h - 2752.0 / 1152.0).abs() < 1e-6 && (b.size.w / b.size.h - 1.6).abs() < 1e-6);
        let left = g.screens[0].card.loc.x - geo.loc.x;
        let right = geo.size.w - (g.screens[1].card.loc.x + g.screens[1].card.size.w);
        assert!((left - right).abs() < 1e-6, "centred: {left} vs {right}");
        // All three windows show, in one row under the screens.
        assert!(g.windows.iter().all(Option::is_some));
        let first = g.windows[0].unwrap();
        assert!(first.card.loc.y > g.screens[0].card.loc.y + g.screens[0].card.size.h);
        assert_eq!(g.windows[2].unwrap().card.loc.y, first.card.loc.y);
        assert!(g.cols >= 3);
    }

    #[test]
    fn many_windows_scroll_to_the_selected_row() {
        let geo = Rect::new((0.0, 0.0).into(), (1000.0, 700.0).into());
        let windows = vec![screen(800.0, 600.0); 40];
        let top = share_geometry(geo, &[screen(1000.0, 700.0)], &windows, 0.0);
        assert!(top.windows[0].is_some(), "the first row shows");
        assert!(top.windows.last().unwrap().is_none(), "the last row doesn't fit");
        let rows = windows.len().div_ceil(top.cols);
        let bottom = share_geometry(geo, &[screen(1000.0, 700.0)], &windows, (rows - 1) as f64);
        assert!(bottom.windows.last().unwrap().is_some(), "scrolled down to it");
        assert!(bottom.windows[0].is_none());
    }

    #[test]
    fn a_picker_without_windows_or_screens() {
        let geo = Rect::new((0.0, 0.0).into(), (800.0, 600.0).into());
        let g = share_geometry(geo, &[screen(800.0, 600.0)], &[], 0.0);
        assert_eq!((g.headings.len(), g.windows.len()), (1, 0));
        let g = share_geometry(geo, &[], &[screen(400.0, 300.0)], 0.0);
        assert_eq!(g.headings.iter().map(|(t, _)| *t).collect::<Vec<_>>(), ["Windows"]);
    }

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
