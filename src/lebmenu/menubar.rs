//! The menubar card: the clock with the date (or a temporary widget) under it on the left, and
//! two right-aligned lanes of compact widgets.

use crate::config::{Color, UiConfig};
use crate::lebmenu::plugin::WidgetView;
use crate::theme::Colors;
use crate::theme::Palette;
use crate::ui::node::layout::Bounds;
use crate::ui::node::text::{Fonts, layout_on};
use crate::ui::{layout_size, rounded_rect, set_color};

const PAD: f64 = 14.0;
const WIDGET_GAP: f64 = 10.0;

/// Everything one output's menubar shows; equal contents draw the same pixels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct BarContent {
    pub clock: Option<String>,
    /// The date, or another widget's text under the clock.
    pub date: Option<String>,
    /// A temporary widget shown instead of the date.
    pub flash: Option<WidgetView>,
    pub top: Vec<(String, WidgetView)>,
    pub bottom: Vec<(String, WidgetView)>,
}

/// Where each widget ended up (card-local logical pixels), for clicks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarLayout {
    pub widgets: Vec<(Bounds, String)>,
}

struct Style<'a> {
    fonts: Fonts,
    clock_font: String,
    small_font: String,
    bold_small: String,
    colors: &'a Colors,
    palette: &'a Palette,
}

impl Style<'_> {
    fn color(&self, view: &WidgetView, default: Color) -> Color {
        view.color.map_or(default, |role| self.palette.get(role))
    }
}

/// Draws the card into `cr` (physical pixels at `scale`), `width`×`height` logical pixels.
pub fn draw(
    cr: &cairo::Context,
    scale: f64,
    (width, height): (f64, f64),
    content: &BarContent,
    ui: &UiConfig,
    colors: &Colors,
    palette: &Palette,
) -> BarLayout {
    cr.scale(scale, scale);
    rounded_rect(cr, 0.0, 0.0, width, height, [ui.radius; 4]);
    set_color(cr, colors.bg);
    let _ = cr.fill_preserve();
    set_color(cr, colors.highlight);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let fonts = Fonts::new(ui);
    let style = Style {
        clock_font: fonts.scaled(1.8, true),
        small_font: fonts.scaled(0.9, false),
        bold_small: fonts.scaled(0.9, true),
        fonts,
        colors,
        palette,
    };

    // Left: the clock over the date or a temporary widget.
    let mut left_w: f64 = 0.0;
    let clock = content.clock.as_ref().map(|c| layout_on(cr, &style.clock_font, c, None, false));
    let (clock_w, clock_h) = clock.as_ref().map_or((0.0, 0.0), layout_size);
    let line_h = layout_size(&layout_on(cr, &style.small_font, "Ag", None, false)).1;
    let block_h = clock_h + if content.date.is_some() || content.flash.is_some() { line_h } else { 0.0 };
    let top = (height - block_h) / 2.0;
    if let Some(clock) = &clock {
        cr.move_to(PAD, top);
        set_color(cr, colors.fg);
        pangocairo::functions::show_layout(cr, clock);
        left_w = clock_w;
    }
    let line2 = top + clock_h;
    if let Some(flash) = &content.flash {
        left_w = left_w.max(draw_flash(cr, PAD, line2, line_h, width, flash, &style));
    } else if let Some(date) = &content.date {
        let layout = layout_on(cr, &style.small_font, date, Some(width * 0.45), false);
        cr.move_to(PAD, line2);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, &layout);
        left_w = left_w.max(layout_size(&layout).0);
    }

    // Right: the lanes, right-aligned; widgets that don't fit are left out from the end.
    let right = width - PAD;
    let room = (right - PAD - left_w - 16.0).max(0.0);
    let mut out = BarLayout::default();
    let lanes: [(&[(String, WidgetView)], f64); 2] = if content.bottom.is_empty() {
        [(&content.top, height * 0.5), (&[], 0.0)]
    } else if content.top.is_empty() {
        [(&content.bottom, height * 0.5), (&[], 0.0)]
    } else {
        [(&content.top, height * 0.34), (&content.bottom, height * 0.68)]
    };
    let lane_h = height * 0.34;
    for (widgets, cy) in lanes {
        let mut sized: Vec<(&String, &WidgetView, f64)> =
            widgets.iter().map(|(id, view)| (id, view, widget_width(cr, view, width, &style))).collect();
        while !sized.is_empty() && lane_width(&sized) > room {
            sized.pop();
        }
        let mut x = right - lane_width(&sized);
        for (id, view, w) in sized {
            draw_widget(cr, x, cy, view, width, &style);
            out.widgets.push((Bounds::new(x - WIDGET_GAP / 2.0, cy - lane_h / 2.0, w + WIDGET_GAP, lane_h), id.clone()));
            x += w + WIDGET_GAP;
        }
    }
    out
}

fn lane_width(sized: &[(&String, &WidgetView, f64)]) -> f64 {
    let n = sized.len();
    sized.iter().map(|s| s.2).sum::<f64>() + WIDGET_GAP * n.saturating_sub(1) as f64
}

fn bar_width(card_width: f64) -> f64 {
    (card_width * 0.16).clamp(30.0, 70.0)
}

/// A widget's text laid out, and the width kept for it (at least its `reserve`'s).
fn text_slot(cr: &cairo::Context, view: &WidgetView, style: &Style<'_>) -> Option<(pango::Layout, f64)> {
    let text = view.text.as_ref()?;
    let font = if view.boxed { &style.bold_small } else { &style.small_font };
    let layout = layout_on(cr, font, text, None, false);
    let reserved = view.reserve.as_ref().map_or(0.0, |r| layout_size(&layout_on(cr, font, r, None, false)).0);
    let width = layout_size(&layout).0.max(reserved);
    Some((layout, width))
}

/// The width a compact widget takes.
fn widget_width(cr: &cairo::Context, view: &WidgetView, card_width: f64, style: &Style<'_>) -> f64 {
    let mut w = 0.0;
    let mut parts = 0;
    if let Some(glyph) = &view.glyph {
        w += layout_size(&layout_on(cr, &style.fonts.icon(None), glyph, None, false)).0;
        parts += 1;
    }
    if view.progress.is_some() {
        w += bar_width(card_width);
        parts += 1;
    }
    if let Some((_, slot)) = text_slot(cr, view, style) {
        w += slot;
        parts += 1;
    }
    w += 5.0 * f64::from(parts - 1).max(0.0);
    if view.boxed {
        w += 14.0;
    }
    w
}

/// Draws a compact widget starting at `x`, centred on `cy`.
fn draw_widget(cr: &cairo::Context, x: f64, cy: f64, view: &WidgetView, card_width: f64, style: &Style<'_>) {
    let colors = style.colors;
    let mut x = x;
    let ink = style.color(view, colors.fg);
    if view.boxed {
        let w = widget_width(cr, view, card_width, style);
        let h = layout_size(&layout_on(cr, &style.bold_small, "8", None, false)).1 + 4.0;
        rounded_rect(cr, x + 0.75, cy - h / 2.0, w - 1.5, h, [5.0; 4]);
        set_color(cr, ink);
        cr.set_line_width(1.5);
        let _ = cr.stroke();
        x += 7.0;
    }
    if let Some(glyph) = &view.glyph {
        let layout = layout_on(cr, &style.fonts.icon(None), glyph, None, false);
        let (gw, gh) = layout_size(&layout);
        cr.move_to(x, cy - gh / 2.0);
        // Icon-only widgets are drawn in the text color, others keep the glyph quieter.
        let default = if view.text.is_some() { colors.dim } else { colors.fg };
        set_color(cr, style.color(view, default));
        pangocairo::functions::show_layout(cr, &layout);
        x += gw + 5.0;
    }
    if let Some(percent) = view.progress {
        let w = bar_width(card_width);
        let fill = view.bar.map_or(colors.accent, |role| style.palette.get(role));
        draw_bar(cr, x, cy, w, f64::from(percent) / 100.0, colors.highlight, fill);
        x += w + 5.0;
    }
    if let Some((layout, slot)) = text_slot(cr, view, style) {
        let (tw, th) = layout_size(&layout);
        // Numbers line up on the right of their room; a boxed label sits in the middle.
        let dx = if view.boxed { (slot - tw) / 2.0 } else { slot - tw };
        cr.move_to(x + dx, cy - th / 2.0);
        set_color(cr, ink);
        pangocairo::functions::show_layout(cr, &layout);
    }
}

/// A temporary widget under the clock: accent glyph, a wider bar and the value. Returns its width.
fn draw_flash(cr: &cairo::Context, x: f64, top: f64, line_h: f64, card_width: f64, view: &WidgetView, style: &Style<'_>) -> f64 {
    let colors = style.colors;
    let cy = top + line_h / 2.0;
    if view.boxed {
        draw_widget(cr, x, cy, view, card_width, style);
        return widget_width(cr, view, card_width, style);
    }
    let mut cx = x;
    if let Some(glyph) = &view.glyph {
        let layout = layout_on(cr, &style.fonts.icon(None), glyph, None, false);
        let (gw, gh) = layout_size(&layout);
        cr.move_to(cx, cy - gh / 2.0);
        set_color(cr, style.color(view, colors.accent));
        pangocairo::functions::show_layout(cr, &layout);
        cx += gw + 6.0;
    }
    if let Some(percent) = view.progress {
        let w = (card_width * 0.22).clamp(36.0, 90.0);
        let fill = view.bar.map_or(colors.accent, |role| style.palette.get(role));
        draw_bar(cr, cx, cy, w, f64::from(percent) / 100.0, colors.highlight, fill);
        cx += w + 6.0;
    }
    if let Some(text) = &view.text {
        let layout = layout_on(cr, &style.small_font, text, Some((card_width * 0.5 - (cx - x)).max(20.0)), false);
        let (tw, th) = layout_size(&layout);
        cr.move_to(cx, cy - th / 2.0);
        set_color(cr, style.color(view, colors.fg));
        pangocairo::functions::show_layout(cr, &layout);
        cx += tw;
    }
    cx - x
}

/// A small rounded progress bar centred on `cy`.
fn draw_bar(cr: &cairo::Context, x: f64, cy: f64, w: f64, fill: f64, track: Color, color: Color) {
    let h = 5.0;
    rounded_rect(cr, x, cy - h / 2.0, w, h, [h / 2.0; 4]);
    set_color(cr, track);
    let _ = cr.fill();
    let fw = (w * fill.clamp(0.0, 1.0)).max(if fill > 0.0 { h } else { 0.0 });
    if fw > 0.0 {
        rounded_rect(cr, x, cy - h / 2.0, fw, h, [h / 2.0; 4]);
        set_color(cr, color);
        let _ = cr.fill();
    }
}
