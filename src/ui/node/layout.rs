//! Lays a [`Node`] tree out into boxes, in logical pixels.
//!
//! Columns stack their children at full width; rows give their children their natural width
//! and share what's left among the ones that grow (spacers, sliders, progress bars, inputs,
//! nested columns), shrinking labels with an ellipsis when it doesn't fit.

use std::collections::HashMap;

use super::text::{Fonts, Measure};
use super::{Align, Node};

pub const GAP: f64 = 8.0;
/// The space under a `Strip`'s cells for its scroll indicator.
pub const STRIP_BAR: f64 = 9.0;
pub const CARD_PADDING: f64 = 12.0;
pub const BUTTON_H: f64 = 34.0;
pub const BUTTON_VERTICAL_H: f64 = 66.0;
pub const TILE_H: f64 = 58.0;
pub const TOGGLE_H: f64 = 32.0;
pub const SWITCH: (f64, f64) = (38.0, 22.0);
pub const SEGMENTED_H: f64 = 34.0;
pub const SLIDER_H: f64 = 28.0;
pub const STEPPER_H: f64 = 32.0;
pub const STEP_BUTTON: f64 = 28.0;
pub const PROGRESS_H: f64 = 8.0;
pub const GRAPH_H: f64 = 64.0;
pub const ITEM_H: f64 = 40.0;
pub const ITEM_SUB_H: f64 = 50.0;
pub const INPUT_H: f64 = 36.0;
pub const SEPARATOR_H: f64 = 9.0;
pub const INDENT: f64 = 16.0;
/// Space between a table's columns, and inside its rows' ends.
pub const TABLE_GAP: f64 = 8.0;
/// Above a table's first dim row (its line goes there).
pub const TABLE_RULE: f64 = 7.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Bounds {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Bounds {
        Bounds { x, y, w, h }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn intersect(&self, other: &Bounds) -> Option<Bounds> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.w).min(other.x + other.w);
        let bottom = (self.y + self.h).min(other.y + other.h);
        (right > x && bottom > y).then(|| Bounds::new(x, y, right - x, bottom - y))
    }

    fn shifted(self, dx: f64, dy: f64) -> Bounds {
        Bounds { x: self.x + dx, y: self.y + dy, ..self }
    }
}

/// A node with its box. `parts` are node-specific sub-boxes: list rows, segments, a slider's
/// track, a stepper's buttons, a toggle's switch, a scroll's whole content.
#[derive(Debug, Clone)]
pub struct Laid<'a> {
    pub node: &'a Node,
    pub bounds: Bounds,
    pub children: Vec<Laid<'a>>,
    pub parts: Vec<Bounds>,
}

impl Laid<'_> {
    fn shift(&mut self, dx: f64, dy: f64) {
        self.bounds = self.bounds.shifted(dx, dy);
        for part in &mut self.parts {
            *part = part.shifted(dx, dy);
        }
        for child in &mut self.children {
            child.shift(dx, dy);
        }
    }
}

pub struct LayoutCx<'a> {
    pub measure: &'a mut dyn Measure,
    pub fonts: &'a Fonts,
    /// Scroll offsets by scroll id.
    pub scroll: &'a HashMap<String, f64>,
}

/// Lays `node` out at (`x`, `y`) in `width` logical pixels.
pub fn layout<'a>(node: &'a Node, x: f64, y: f64, width: f64, cx: &mut LayoutCx<'_>) -> Laid<'a> {
    lay(node, x, y, width.max(1.0), false, cx)
}

fn leaf(node: &Node, x: f64, y: f64, w: f64, h: f64) -> Laid<'_> {
    Laid { node, bounds: Bounds::new(x, y, w, h), children: Vec::new(), parts: Vec::new() }
}

/// Grows in a row: takes a share of the leftover width.
fn grows(node: &Node) -> bool {
    matches!(
        node,
        Node::Spacer { size: None }
            | Node::Slider { .. }
            | Node::Progress { .. }
            | Node::Graph { .. }
            | Node::Table { .. }
            | Node::Input { .. }
            | Node::Column { .. }
            | Node::List { .. }
            | Node::Segmented { .. }
            | Node::Stepper { .. }
            | Node::Toggle { label: Some(_), .. }
    )
}

/// The smallest width a growing node gets.
fn min_width(node: &Node) -> f64 {
    match node {
        Node::Slider { .. } => 80.0,
        Node::Progress { .. } => 40.0,
        Node::Graph { .. } => 80.0,
        Node::Table { .. } => 200.0,
        Node::Input { .. } => 120.0,
        _ => 0.0,
    }
}

/// A table: its columns' boxes (over the header) in `parts` first, then each row's.
fn lay_table<'a>(node: &'a Node, columns: &[super::TableColumn], rows: &[super::TableRow], x: f64, y: f64, w: f64, cx: &mut LayoutCx<'_>) -> Laid<'a> {
    let fonts = cx.fonts;
    let line = |cx: &mut LayoutCx<'_>, font: &str| text_size(cx, font, "Xg", None, false).1;
    let head_h = line(cx, &fonts.small).ceil() + 8.0;
    let row_h = line(cx, &fonts.body).max(line(cx, &fonts.mono(0.85))).ceil() + 8.0;
    // Fixed columns take their width; the others share what's left.
    let inner = (w - 2.0 * TABLE_GAP - TABLE_GAP * columns.len().saturating_sub(1) as f64).max(1.0);
    let fixed: f64 = columns.iter().filter_map(|c| c.width.map(|w| w.get().max(0.0))).sum();
    let flexible = columns.iter().filter(|c| c.width.is_none()).count();
    let share = if flexible > 0 { ((inner - fixed) / flexible as f64).max(24.0) } else { 0.0 };
    let mut parts = Vec::with_capacity(columns.len() + rows.len());
    let mut col_x = x + TABLE_GAP;
    for column in columns {
        let cw = column.width.map_or(share, |w| w.get().max(0.0));
        parts.push(Bounds::new(col_x, y, cw, head_h));
        col_x += cw + TABLE_GAP;
    }
    let mut cy = y + head_h;
    for (i, row) in rows.iter().enumerate() {
        if row.dim && i > 0 && !rows[i - 1].dim {
            cy += TABLE_RULE;
        }
        parts.push(Bounds::new(x, cy, w, row_h));
        cy += row_h;
    }
    Laid { node, bounds: Bounds::new(x, y, w, cy - y), children: Vec::new(), parts }
}

fn text_size(cx: &mut LayoutCx<'_>, font: &str, text: &str, max: Option<f64>, wrap: bool) -> (f64, f64) {
    cx.measure.text(font, text, max, wrap)
}

/// `fit`: the node may be narrower than `w` (its natural width); otherwise it fills `w`.
fn lay<'a>(node: &'a Node, x: f64, y: f64, w: f64, fit: bool, cx: &mut LayoutCx<'_>) -> Laid<'a> {
    let fonts = cx.fonts;
    match node {
        Node::Column { gap, align, children } => {
            let gap = gap.map_or(GAP, |g| g.get());
            let fit_children = fit || *align != Align::Default;
            let mut laid = Vec::with_capacity(children.len());
            let mut cy = y;
            let mut widest: f64 = 0.0;
            for child in children {
                let child = lay(child, x, cy, w, fit_children, cx);
                cy += child.bounds.h + gap;
                widest = widest.max(child.bounds.w);
                laid.push(child);
            }
            let width = if fit { widest.min(w) } else { w };
            for child in &mut laid {
                let dx = match align {
                    Align::Center => (width - child.bounds.w) / 2.0,
                    Align::End => width - child.bounds.w,
                    Align::Default | Align::Start => 0.0,
                };
                child.shift(dx.max(0.0), 0.0);
            }
            let height = if laid.is_empty() { 0.0 } else { cy - gap - y };
            Laid { node, bounds: Bounds::new(x, y, width, height), children: laid, parts: Vec::new() }
        }
        Node::Row { gap, align, children } => lay_row(node, children, gap.map_or(GAP, |g| g.get()), *align, x, y, w, fit, cx),
        Node::Grid { columns, gap, children } => {
            let gap = gap.map_or(GAP, |g| g.get());
            let columns = usize::from((*columns).max(1));
            let cell = ((w - gap * (columns - 1) as f64) / columns as f64).max(1.0);
            let mut laid = Vec::with_capacity(children.len());
            let mut cy = y;
            for row in children.chunks(columns) {
                let mut row_h: f64 = 0.0;
                for (i, child) in row.iter().enumerate() {
                    let child = lay(child, x + i as f64 * (cell + gap), cy, cell, false, cx);
                    row_h = row_h.max(child.bounds.h);
                    laid.push(child);
                }
                cy += row_h + gap;
            }
            let height = if laid.is_empty() { 0.0 } else { cy - gap - y };
            Laid { node, bounds: Bounds::new(x, y, w, height), children: laid, parts: Vec::new() }
        }
        Node::Strip { id, cell, gap, children } => {
            let gap = gap.map_or(GAP, |g| g.get());
            let cell = cell.get().max(1.0);
            let pitch = cell + gap;
            let n = children.len();
            let content_w = if n == 0 { 0.0 } else { n as f64 * pitch - gap };
            let overflow = content_w > w + 0.5;
            let offset = if overflow { cx.scroll.get(id).copied().unwrap_or(0.0).clamp(0.0, content_w - w) } else { 0.0 };
            // Only the cells in view are laid out.
            let first = ((offset / pitch).floor() as usize).min(n);
            let last = (((offset + w) / pitch).ceil() as usize).min(n);
            let laid: Vec<Laid> = (first..last).map(|i| lay(&children[i], x + i as f64 * pitch - offset, y, cell, false, cx)).collect();
            let cells_h = laid.iter().map(|c| c.bounds.h).fold(0.0, f64::max);
            // Room under the cells for the scroll indicator.
            let height = cells_h + if overflow { STRIP_BAR } else { 0.0 };
            let width = if fit && !overflow { content_w } else { w };
            Laid { node, bounds: Bounds::new(x, y, width, height), children: laid, parts: vec![Bounds::new(x - offset, y, content_w, cells_h)] }
        }
        Node::Card { padding, child, .. } => {
            let p = padding.map_or(CARD_PADDING, |p| p.get());
            let inner = lay(child, x + p, y + p, (w - 2.0 * p).max(1.0), fit, cx);
            let width = if fit { inner.bounds.w + 2.0 * p } else { w };
            let height = inner.bounds.h + 2.0 * p;
            Laid { node, bounds: Bounds::new(x, y, width, height), children: vec![inner], parts: Vec::new() }
        }
        Node::Scroll { id, max_height, child } => {
            let probe = lay(child, x, y, w, fit, cx);
            let content_h = probe.bounds.h;
            let viewport = content_h.min(max_height.get().max(1.0));
            let offset = cx.scroll.get(id).copied().unwrap_or(0.0).clamp(0.0, (content_h - viewport).max(0.0));
            let mut inner = probe;
            inner.shift(0.0, -offset);
            let width = inner.bounds.w;
            Laid {
                node,
                bounds: Bounds::new(x, y, width, viewport),
                children: vec![inner],
                parts: vec![Bounds::new(x, y, width, content_h)],
            }
        }
        Node::Label { text, style, wrap, .. } => {
            let font = fonts.text(*style);
            let (tw, th) = if fit && !wrap {
                let (tw, th) = text_size(cx, font, text, None, false);
                (tw.min(w), th)
            } else {
                let (_, th) = text_size(cx, font, text, Some(w), *wrap);
                (w, th)
            };
            // Keep empty labels a line high, so layouts don't jump.
            let th = if text.is_empty() { text_size(cx, font, "X", None, false).1 } else { th };
            leaf(node, x, y, tw, th)
        }
        Node::Glyph { glyph, size, .. } => {
            let font = fonts.icon(size.map(|s| s.get()));
            let (gw, gh) = text_size(cx, &font, glyph, None, false);
            leaf(node, x, y, gw.min(w), gh)
        }
        Node::Image { size, .. } => {
            let s = size.get().min(w);
            leaf(node, x, y, s, s)
        }
        Node::Button { label, glyph, vertical, .. } => {
            let glyph_font = fonts.icon(vertical.then(|| f64::from(cx.fonts.icon_size()) * 1.6));
            let g = glyph.as_ref().map(|g| text_size(cx, &glyph_font, g, None, false)).unwrap_or_default();
            let l = label.as_ref().map(|l| text_size(cx, &fonts.body, l, None, false)).unwrap_or_default();
            let (natural, h) = if *vertical {
                (g.0.max(l.0) + 20.0, BUTTON_VERTICAL_H)
            } else {
                let both = if glyph.is_some() && label.is_some() { 6.0 } else { 0.0 };
                let pad = if label.is_some() { 28.0 } else { (BUTTON_H - g.0).max(16.0) };
                (g.0 + both + l.0 + pad, BUTTON_H)
            };
            leaf(node, x, y, if fit { natural.min(w) } else { w }, h)
        }
        Node::Tile { .. } => leaf(node, x, y, if fit { w.min(180.0) } else { w }, TILE_H),
        Node::Toggle { label, .. } => {
            let switch_w = SWITCH.0;
            let width = match label {
                Some(label) if fit => (text_size(cx, &fonts.body, label, None, false).0 + 12.0 + switch_w).min(w),
                Some(_) => w,
                None => switch_w,
            };
            let mut laid = leaf(node, x, y, width, TOGGLE_H);
            laid.parts.push(Bounds::new(x + width - switch_w, y + (TOGGLE_H - SWITCH.1) / 2.0, switch_w, SWITCH.1));
            laid
        }
        Node::Segmented { options, .. } => {
            let natural: f64 = options.iter().map(|o| text_size(cx, &fonts.body, o, None, false).0 + 24.0).sum();
            let width = if fit { natural.min(w) } else { w };
            let n = options.len().max(1) as f64;
            let seg = width / n;
            let mut laid = leaf(node, x, y, width, SEGMENTED_H);
            laid.parts = (0..options.len()).map(|i| Bounds::new(x + i as f64 * seg, y, seg, SEGMENTED_H)).collect();
            laid
        }
        Node::Slider { glyph, label, .. } => {
            let width = if fit { w.min(200.0) } else { w };
            let glyph_w = glyph.as_ref().map_or(0.0, |g| text_size(cx, &fonts.icon(None), g, None, false).0 + 10.0);
            // Room for the widest likely value, so the track doesn't jump as it changes.
            let label_w = label.as_ref().map_or(0.0, |l| {
                text_size(cx, &fonts.small, l, None, false).0.max(text_size(cx, &fonts.small, "100%", None, false).0) + 10.0
            });
            let mut laid = leaf(node, x, y, width, SLIDER_H);
            laid.parts.push(Bounds::new(x + glyph_w, y, (width - glyph_w - label_w).max(10.0), SLIDER_H));
            laid
        }
        Node::Stepper { label, value, .. } => {
            let natural = text_size(cx, &fonts.body, label, None, false).0
                + text_size(cx, &fonts.body, value, None, false).0
                + 2.0 * STEP_BUTTON
                + 24.0;
            let width = if fit { natural.min(w) } else { w };
            let value_w = text_size(cx, &fonts.body, value, None, false).0.max(64.0);
            let plus_x = x + width - STEP_BUTTON;
            let minus_x = plus_x - value_w - 8.0 - STEP_BUTTON;
            let by = y + (STEPPER_H - STEP_BUTTON) / 2.0;
            let mut laid = leaf(node, x, y, width, STEPPER_H);
            laid.parts.push(Bounds::new(minus_x, by, STEP_BUTTON, STEP_BUTTON));
            laid.parts.push(Bounds::new(plus_x, by, STEP_BUTTON, STEP_BUTTON));
            laid
        }
        Node::Progress { .. } => leaf(node, x, y, if fit { w.min(120.0) } else { w }, PROGRESS_H),
        Node::List { items, .. } => {
            let mut cy = y;
            let mut parts = Vec::with_capacity(items.len());
            let mut children = Vec::new();
            for item in items {
                let h = if item.subtitle.is_some() { ITEM_SUB_H } else { ITEM_H };
                parts.push(Bounds::new(x, cy, w, h));
                cy += h;
                if let Some(expanded) = &item.expanded {
                    let child = lay(expanded, x + INDENT, cy + 4.0, (w - 2.0 * INDENT).max(1.0), false, cx);
                    cy += child.bounds.h + 12.0;
                    children.push(child);
                }
            }
            Laid { node, bounds: Bounds::new(x, y, w, cy - y), children, parts }
        }
        Node::Input { .. } => leaf(node, x, y, if fit { w.min(200.0) } else { w }, INPUT_H),
        Node::Separator => leaf(node, x, y, w, SEPARATOR_H),
        Node::Graph { height, .. } => leaf(node, x, y, w, height.map_or(GRAPH_H, |h| f64::from(h.get()).max(8.0))),
        Node::Table { columns, rows, .. } => lay_table(node, columns, rows, x, y, w, cx),
        Node::Spacer { size } => {
            let s = size.map_or(0.0, |s| s.get());
            leaf(node, x, y, if fit { s } else { w }, s)
        }
        Node::Unknown => leaf(node, x, y, 0.0, 0.0),
    }
}

#[allow(clippy::too_many_arguments)]
fn lay_row<'a>(
    node: &'a Node,
    children: &'a [Node],
    gap: f64,
    align: Align,
    x: f64,
    y: f64,
    w: f64,
    fit: bool,
    cx: &mut LayoutCx<'_>,
) -> Laid<'a> {
    if children.is_empty() {
        return leaf(node, x, y, 0.0, 0.0);
    }
    let gaps = gap * (children.len() - 1) as f64;
    // Natural widths; growing children start at their minimum.
    let mut widths: Vec<f64> = children
        .iter()
        .map(|child| if grows(child) { min_width(child) } else { lay(child, x, y, w, true, cx).bounds.w })
        .collect();
    let used: f64 = widths.iter().sum::<f64>() + gaps;
    let mut left = w - used;
    if left < 0.0 {
        // Too wide: labels give up width in proportion to theirs.
        let label_total: f64 = children.iter().zip(&widths).filter(|(c, _)| matches!(c, Node::Label { .. })).map(|(_, w)| *w).sum();
        if label_total > 0.0 {
            let ratio = ((label_total + left) / label_total).max(0.0);
            for (child, width) in children.iter().zip(widths.iter_mut()) {
                if matches!(child, Node::Label { .. }) {
                    *width = (*width * ratio).max(16.0);
                }
            }
        }
        left = 0.0;
    }
    let growing = children.iter().filter(|c| grows(c)).count();
    let total_w = if fit && growing == 0 { (w - left).min(w) } else { w };
    if !fit && growing > 0 {
        let share = left / growing as f64;
        for (child, width) in children.iter().zip(widths.iter_mut()) {
            if grows(child) {
                *width += share;
            }
        }
        left = 0.0;
    }
    let start = match align {
        _ if fit => 0.0,
        Align::Center => left / 2.0,
        Align::End => left,
        Align::Default | Align::Start => 0.0,
    };
    let mut laid = Vec::with_capacity(children.len());
    let mut cx_x = x + start;
    for (child, width) in children.iter().zip(&widths) {
        let child_fit = !grows(child) && !matches!(child, Node::Label { .. });
        let mut child = lay(child, cx_x, y, width.max(0.0), child_fit, cx);
        child.bounds.w = child.bounds.w.min(width.max(0.0));
        cx_x += width + gap;
        laid.push(child);
    }
    let height = laid.iter().map(|c| c.bounds.h).fold(0.0, f64::max);
    for child in &mut laid {
        let dy = match align {
            Align::Start => 0.0,
            Align::End => height - child.bounds.h,
            Align::Default | Align::Center => (height - child.bounds.h) / 2.0,
        };
        child.shift(0.0, dy);
    }
    Laid { node, bounds: Bounds::new(x, y, total_w, height), children: laid, parts: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::super::text::FixedMeasure;
    use super::super::{Item, Num};
    use super::*;
    use crate::config::UiConfig;

    fn run(node: &Node, width: f64) -> Laid<'_> {
        let fonts = Fonts::new(&UiConfig::default());
        let scroll = HashMap::new();
        let mut measure = FixedMeasure;
        let mut cx = LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll };
        layout(node, 0.0, 0.0, width, &mut cx)
    }

    #[test]
    fn columns_stack_and_rows_share_the_rest() {
        let node = Node::column(vec![
            Node::label("Wi-Fi"),
            Node::row(vec![Node::label("abc"), Node::spacer(), Node::Toggle { id: "t".into(), label: None, value: true, enabled: true }]),
        ]);
        let laid = run(&node, 300.0);
        assert_eq!(laid.children[0].bounds, Bounds::new(0.0, 0.0, 300.0, 14.0));
        let row = &laid.children[1];
        assert_eq!(row.bounds.y, 14.0 + GAP);
        // label 21 px, toggle switch at the right edge, the spacer takes the rest.
        assert_eq!(row.children[0].bounds.w, 21.0);
        let toggle = &row.children[2];
        assert_eq!(toggle.bounds.x + toggle.bounds.w, 300.0);
        assert_eq!(row.children[1].bounds.w, 300.0 - 21.0 - SWITCH.0 - 2.0 * GAP);
        assert_eq!(laid.bounds.h, 14.0 + GAP + TOGGLE_H);
    }

    #[test]
    fn long_labels_shrink_in_rows() {
        let node = Node::row(vec![Node::label("x".repeat(100)), Node::button("b", "OK")]);
        let laid = run(&node, 200.0);
        let (label, button) = (&laid.children[0], &laid.children[1]);
        assert!(label.bounds.w < 200.0 - button.bounds.w);
        assert!(button.bounds.x + button.bounds.w <= 200.0 + 0.001);
    }

    #[test]
    fn a_strip_lays_out_only_the_cells_in_view() {
        let cells: Vec<Node> = (0..100).map(|i| Node::label(format!("{i}"))).collect();
        let strip = Node::Strip { id: "h".into(), cell: Num(40.0), gap: Some(Num(10.0)), children: cells };
        let fonts = Fonts::new(&UiConfig::default());
        let mut measure = FixedMeasure;
        let mut scroll = HashMap::new();
        scroll.insert("h".to_string(), 125.0);
        let laid = layout(&strip, 0.0, 0.0, 200.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        // 100 cells of 40 with gaps of 10; the view is 125..325, cells 2..=6.
        assert_eq!(laid.parts[0].w, 4990.0);
        assert_eq!(laid.children.len(), 5);
        assert_eq!(laid.children[0].bounds.x, 2.0 * 50.0 - 125.0);
        assert_eq!(laid.bounds.w, 200.0);
        // Scrolled past the end, it stops at the last cell.
        scroll.insert("h".to_string(), 1e9);
        let laid = layout(&strip, 0.0, 0.0, 200.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        assert_eq!(laid.parts[0].x, 200.0 - 4990.0);
    }

    #[test]
    fn lists_grids_and_scrolls() {
        let items = vec![
            Item { key: "a".into(), title: "A".into(), ..Default::default() },
            Item { key: "b".into(), title: "B".into(), subtitle: Some("sub".into()), expanded: Some(Box::new(Node::label("more"))), ..Default::default() },
        ];
        let list = Node::List { id: "l".into(), items };
        let laid = run(&list, 300.0);
        assert_eq!(laid.parts.len(), 2);
        assert_eq!(laid.parts[1].y, ITEM_H);
        assert_eq!(laid.children[0].bounds.x, INDENT);
        // Rows, then the expanded node (14 px) with its margins.
        assert_eq!(laid.bounds.h, ITEM_H + ITEM_SUB_H + 14.0 + 12.0);

        let tiles = (0..3).map(|i| Node::Tile { id: i.to_string(), glyph: "g".into(), label: "t".into(), detail: None, active: false });
        let grid = Node::Grid { columns: 2, gap: None, children: tiles.collect() };
        let laid = run(&grid, 308.0);
        assert_eq!(laid.children[1].bounds.x, 150.0 + GAP);
        assert_eq!(laid.children[2].bounds.y, TILE_H + GAP);

        let tall = Node::column((0..20).map(|_| Node::label("row")).collect());
        let scroll = Node::Scroll { id: "s".into(), max_height: Num(100.0), child: Box::new(tall) };
        let laid = run(&scroll, 300.0);
        assert_eq!(laid.bounds.h, 100.0);
        assert!(laid.parts[0].h > 100.0);
    }

    #[test]
    fn tables_share_the_width_and_rule_off_their_totals() {
        use super::super::{TableColumn, TableRow};
        let col = |title: &str, width: Option<f32>| TableColumn { title: title.into(), width: width.map(Num), align: Align::Default };
        let row = |name: &str, dim: bool| TableRow { cells: vec![name.into(), "1".into(), "2".into()], bar: None, dim };
        let table = Node::Table {
            columns: vec![col("Name", None), col("A", Some(40.0)), col("B", Some(60.0))],
            rows: vec![row("x", false), row("y", false), row("other", true), row("all", true)],
            color: None,
        };
        let laid = run(&table, 300.0);
        // Three columns, then four rows.
        assert_eq!(laid.parts.len(), 7);
        // The name takes what the fixed columns and the gaps leave.
        assert_eq!(laid.parts[0].x, TABLE_GAP);
        assert_eq!(laid.parts[0].w, 300.0 - 4.0 * TABLE_GAP - 100.0);
        assert_eq!(laid.parts[2].x + laid.parts[2].w, 300.0 - TABLE_GAP);
        // FixedMeasure's lines are 14 px: rows of 22 under a 22 px header, a rule before "other".
        let rows = &laid.parts[3..];
        assert_eq!(rows[0].y, 22.0);
        assert_eq!(rows[1].y, 44.0);
        assert_eq!(rows[2].y, 66.0 + TABLE_RULE);
        assert_eq!(rows[3].y, 88.0 + TABLE_RULE);
        assert_eq!(laid.bounds.h, 22.0 * 5.0 + TABLE_RULE);
    }
}
