//! The menubar card: the clock with the date (or a temporary widget) under it on the left, and
//! two right-aligned lanes of compact widgets. While the pointer is on it, a row of toolbar
//! buttons folds out along its bottom.

use crate::config::{Color, UiConfig};
use crate::lebmenu::TOOLBAR_H;
use crate::lebmenu::plugin::{ToolView, WidgetView};
use crate::theme::{Colors, Palette, Role};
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
    /// The toolbar's buttons (drawn while it's folded out).
    pub tools: Vec<(String, ToolView)>,
    pub hover_tool: Option<String>,
    /// Shown instead of the date: the hovered button's name.
    pub hint: Option<String>,
}

/// Where each widget and toolbar button ended up (card-local logical pixels), for clicks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarLayout {
    pub widgets: Vec<(Bounds, String)>,
    pub tools: Vec<(Bounds, String)>,
}

struct Style<'a> {
    fonts: Fonts,
    clock_font: String,
    small_font: String,
    bold_small: String,
    bold_tiny: String,
    colors: &'a Colors,
    palette: &'a Palette,
}

impl Style<'_> {
    fn color(&self, view: &WidgetView, default: Color) -> Color {
        view.color.map_or(default, |role| self.palette.get(role))
    }
}

/// Draws the card into `cr` (physical pixels at `scale`), `width`×`height` logical pixels, of
/// which the top `base` are the menubar and the rest the toolbar folding out.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    cr: &cairo::Context,
    scale: f64,
    (width, height): (f64, f64),
    base: f64,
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
        bold_tiny: fonts.scaled(0.72, true),
        fonts,
        colors,
        palette,
    };

    let card_h = height;
    let height = base.min(card_h);
    // Left: the clock over the date or a temporary widget.
    let mut left_w: f64 = 0.0;
    let clock = content.clock.as_ref().map(|c| layout_on(cr, &style.clock_font, c, None, false));
    let (clock_w, clock_h) = clock.as_ref().map_or((0.0, 0.0), layout_size);
    let line_h = layout_size(&layout_on(cr, &style.small_font, "Ag", None, false)).1;
    let block_h = clock_h + if content.date.is_some() || content.flash.is_some() || content.hint.is_some() { line_h } else { 0.0 };
    let top = (height - block_h) / 2.0;
    if let Some(clock) = &clock {
        cr.move_to(PAD, top);
        set_color(cr, colors.fg);
        pangocairo::functions::show_layout(cr, clock);
        left_w = clock_w;
    }
    let line2 = top + clock_h;
    let date = content.date.as_ref().map(|d| layout_on(cr, &style.small_font, d, Some(width * 0.45), false));
    // The column under the clock is as wide as the clock or the date, whatever shows on its
    // second line, so the lanes beside it never move; a flash or a hint fits itself in.
    let column = match &clock {
        Some(_) => left_w.max(date.as_ref().map_or(0.0, |d| layout_size(d).0)),
        None => width * 0.45,
    };
    if let Some(hint) = &content.hint {
        let layout = layout_on(cr, &style.small_font, hint, Some(column), false);
        cr.move_to(PAD, line2);
        set_color(cr, colors.accent);
        pangocairo::functions::show_layout(cr, &layout);
        left_w = left_w.max(layout_size(&layout).0);
    } else if let Some(flash) = &content.flash {
        left_w = left_w.max(draw_flash(cr, PAD, line2, line_h, column, flash, &style));
    } else if let Some(date) = &date {
        cr.move_to(PAD, line2);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, date);
        left_w = left_w.max(layout_size(date).0);
    }
    if clock.is_some() {
        left_w = column;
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

    if !content.tools.is_empty() && card_h > base + 0.5 {
        let reveal = ((card_h - base) / TOOLBAR_H).clamp(0.0, 1.0);
        cr.save();
        rounded_rect(cr, 0.0, 0.0, width, card_h, [ui.radius; 4]);
        cr.clip();
        cr.push_group();
        out.tools = draw_toolbar(cr, width, base, content, &style);
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(reveal);
        cr.restore();
    }
    out
}

/// The toolbar row under the menubar part, starting at `top`. Returns the buttons' boxes.
fn draw_toolbar(cr: &cairo::Context, width: f64, top: f64, content: &BarContent, style: &Style<'_>) -> Vec<(Bounds, String)> {
    let colors = style.colors;
    cr.rectangle(PAD, top, width - 2.0 * PAD, 1.0);
    set_color(cr, colors.highlight);
    let _ = cr.fill();
    let size = 32.0;
    let n = content.tools.len() as f64;
    let step = ((width - 2.0 * PAD) / n).min(size + 14.0);
    let x0 = (width - step * n) / 2.0;
    let cy = top + TOOLBAR_H / 2.0;
    let icon_font = style.fonts.icon(Some(f64::from(style.fonts.icon_size()) * 1.15));
    let mut boxes = Vec::new();
    for (i, (id, view)) in content.tools.iter().enumerate() {
        let cx = x0 + step * (i as f64 + 0.5);
        let hovered = content.hover_tool.as_deref() == Some(id.as_str());
        if view.active || hovered {
            rounded_rect(cr, cx - size / 2.0, cy - size / 2.0, size, size, [size / 2.0; 4]);
            let fill = if view.active { style.palette.get(Role::SecondaryContainer) } else { colors.fg.with_alpha(0.08) };
            set_color(cr, fill);
            let _ = cr.fill();
            if view.active && hovered {
                rounded_rect(cr, cx - size / 2.0, cy - size / 2.0, size, size, [size / 2.0; 4]);
                set_color(cr, colors.fg.with_alpha(0.08));
                let _ = cr.fill();
            }
        }
        let layout = layout_on(cr, &icon_font, &view.glyph, None, false);
        let (gw, gh) = layout_size(&layout);
        cr.move_to(cx - gw / 2.0, cy - gh / 2.0);
        set_color(cr, if view.active { style.palette.get(Role::OnSecondaryContainer) } else { colors.fg });
        pangocairo::functions::show_layout(cr, &layout);
        if let Some(badge) = &view.badge {
            let layout = layout_on(cr, &style.bold_tiny, badge, None, false);
            let (bw, bh) = layout_size(&layout);
            let pill_w = (bw + 8.0).max(bh + 2.0);
            let (px, py) = (cx + size / 2.0 - pill_w * 0.6, cy - size / 2.0 - 3.0);
            rounded_rect(cr, px, py, pill_w, bh + 2.0, [(bh + 2.0) / 2.0; 4]);
            set_color(cr, style.palette.get(Role::Primary));
            let _ = cr.fill();
            cr.move_to(px + (pill_w - bw) / 2.0, py + 1.0);
            set_color(cr, style.palette.get(Role::OnPrimary));
            pangocairo::functions::show_layout(cr, &layout);
        }
        boxes.push((Bounds::new(cx - step / 2.0, top, step, TOOLBAR_H), id.clone()));
    }
    boxes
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

/// A temporary widget under the clock, within `max_w`: accent glyph, a bar taking the room the
/// glyph and the value leave, and the value. Returns its width.
fn draw_flash(cr: &cairo::Context, x: f64, top: f64, line_h: f64, max_w: f64, view: &WidgetView, style: &Style<'_>) -> f64 {
    let colors = style.colors;
    let cy = top + line_h / 2.0;
    if view.boxed {
        draw_widget(cr, x, cy, view, max_w, style);
        return widget_width(cr, view, max_w, style);
    }
    let glyph = view.glyph.as_ref().map(|g| layout_on(cr, &style.fonts.icon(None), g, None, false));
    let glyph_w = glyph.as_ref().map_or(0.0, |g| layout_size(g).0 + 6.0);
    // The value keeps its widest width, so the bar doesn't change length with it.
    let text_w = |t: &str| layout_size(&layout_on(cr, &style.small_font, t, None, false)).0;
    let value_w = view.text.as_deref().map_or(0.0, |t| text_w(t).max(view.reserve.as_deref().map_or(0.0, text_w)));
    let bar_w = view.progress.map(|_| (max_w - glyph_w - value_w - 6.0).clamp(24.0, 90.0));
    let mut cx = x;
    if let Some(glyph) = &glyph {
        let (_, gh) = layout_size(glyph);
        cr.move_to(cx, cy - gh / 2.0);
        set_color(cr, style.color(view, colors.accent));
        pangocairo::functions::show_layout(cr, glyph);
        cx += glyph_w;
    }
    if let (Some(percent), Some(w)) = (view.progress, bar_w) {
        let fill = view.bar.map_or(colors.accent, |role| style.palette.get(role));
        draw_bar(cr, cx, cy, w, f64::from(percent) / 100.0, colors.highlight, fill);
        cx += w + 6.0;
    }
    if let Some(text) = &view.text {
        let layout = layout_on(cr, &style.small_font, text, Some((x + max_w - cx).max(20.0)), false);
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
