//! Draws a laid-out tree with cairo in the theme's colors, Material style: tonal surfaces,
//! pill buttons, state layers for hover and press.

use std::f64::consts::{FRAC_PI_2, TAU};

use super::layout::{Bounds, Laid, TABLE_GAP, TABLE_RULE};
use super::text::{Fonts, layout_on};
use super::{Node, TextStyle, Variant};
use crate::config::Color;
use crate::theme::{ColorRef, Colors, Palette, Role};
use crate::ui::{layout_size, rounded_rect, set_color};

/// How far right of a scroll area its indicator is (in the padding beside it).
const SCROLLBAR_GAP: f64 = 6.0;

/// Colors and fonts a tree is drawn with.
pub struct Look<'a> {
    pub palette: &'a Palette,
    pub colors: &'a Colors,
    pub fonts: &'a Fonts,
    /// Corner radius of cards and tiles.
    pub radius: f64,
}

impl Look<'_> {
    fn role(&self, role: Role) -> Color {
        self.palette.get(role)
    }

    /// A node's color spec (`"primary"`, `"#ff0000"`, `"on_surface/0.5"`), or `default`.
    fn paint(&self, spec: Option<&String>, default: Color) -> Color {
        spec.and_then(|s| ColorRef::try_from(s.clone()).ok()).map_or(default, |c| c.resolve(self.palette))
    }
}

/// What an input shows.
pub enum InputView<'a> {
    Text(&'a str),
    /// A secret: only its length.
    Hidden(usize),
}

/// What an input shows, by input id.
pub type InputLookup<'a> = dyn Fn(&str) -> Option<InputView<'a>> + 'a;
/// Images by source, at a size in logical pixels.
pub type ImageLookup<'a> = dyn Fn(&str, f64) -> Option<cairo::ImageSurface> + 'a;

/// The interaction state the drawing reflects. Keys are [`super::hit::Target::key`]s.
#[derive(Default)]
pub struct Interaction<'a> {
    pub hover: Option<&'a str>,
    pub pressed: Option<&'a str>,
    /// The id of the focused input.
    pub focus: Option<&'a str>,
    pub input: Option<&'a InputLookup<'a>>,
    /// Images for `Image` nodes by source, at a size in logical pixels.
    pub image: Option<&'a ImageLookup<'a>>,
}

impl Interaction<'_> {
    fn layer(&self, key: &str) -> f64 {
        if self.pressed == Some(key) {
            0.12
        } else if self.hover == Some(key) {
            0.08
        } else {
            0.0
        }
    }
}

/// Draws `laid` on `cr` (already scaled to logical pixels).
pub fn draw(cr: &cairo::Context, laid: &Laid<'_>, look: &Look<'_>, ia: &Interaction<'_>) {
    let b = laid.bounds;
    match laid.node {
        Node::Column { .. } | Node::Row { .. } | Node::Grid { .. } => {}
        Node::Strip { .. } => {
            let content = laid.parts.first().copied().unwrap_or(b);
            cr.save().ok();
            cr.rectangle(b.x, b.y, b.w, content.h);
            cr.clip();
            for child in &laid.children {
                draw(cr, child, look, ia);
            }
            cr.restore().ok();
            // A thin indicator under the cells when there are more than fit.
            if content.w > b.w + 0.5 {
                let offset = b.x - content.x;
                let thumb_w = (b.w * b.w / content.w).max(24.0);
                let thumb_x = b.x + (b.w - thumb_w) * (offset / (content.w - b.w)).clamp(0.0, 1.0);
                rounded_rect(cr, b.x, b.y + b.h - 3.0, b.w, 3.0, [1.5; 4]);
                set_color(cr, look.role(Role::OnSurface).with_alpha(0.08));
                let _ = cr.fill();
                rounded_rect(cr, thumb_x, b.y + b.h - 3.0, thumb_w, 3.0, [1.5; 4]);
                set_color(cr, look.role(Role::OnSurface).with_alpha(0.3));
                let _ = cr.fill();
            }
            return;
        }
        Node::Card { fill, .. } => {
            rounded_rect(cr, b.x, b.y, b.w, b.h, [look.radius; 4]);
            set_color(cr, look.paint(fill.as_ref(), look.role(Role::SurfaceContainerHigh)));
            let _ = cr.fill();
        }
        Node::Scroll { .. } => {
            cr.save().ok();
            cr.rectangle(b.x, b.y, b.w, b.h);
            cr.clip();
            for child in &laid.children {
                draw(cr, child, look, ia);
            }
            cr.restore().ok();
            // A thin indicator when there is more than fits.
            let content = laid.parts.first().map_or(b.h, |p| p.h);
            if content > b.h + 0.5 {
                let offset = laid.children.first().map_or(0.0, |c| b.y - c.bounds.y);
                let thumb_h = (b.h * b.h / content).max(24.0);
                let thumb_y = b.y + (b.h - thumb_h) * (offset / (content - b.h)).clamp(0.0, 1.0);
                // Out in the padding to the right, clear of what scrolls.
                rounded_rect(cr, b.x + b.w + SCROLLBAR_GAP, thumb_y, 3.0, thumb_h, [1.5; 4]);
                set_color(cr, look.role(Role::OnSurface).with_alpha(0.25));
                let _ = cr.fill();
            }
            return;
        }
        Node::Label { text, style, color, wrap } => {
            let default = match style {
                TextStyle::Dim | TextStyle::Small => look.colors.dim,
                _ => look.colors.fg,
            };
            let layout = layout_on(cr, look.fonts.text(*style), text, Some(b.w), *wrap);
            cr.move_to(b.x, b.y);
            set_color(cr, look.paint(color.as_ref(), default));
            pangocairo::functions::show_layout(cr, &layout);
        }
        Node::Glyph { glyph, size, color } => {
            let layout = layout_on(cr, &look.fonts.icon(size.map(|s| s.get())), glyph, None, false);
            cr.move_to(b.x, b.y);
            set_color(cr, look.paint(color.as_ref(), look.colors.fg));
            pangocairo::functions::show_layout(cr, &layout);
        }
        Node::Image { src, round, .. } => draw_image(cr, b, src, *round, look, ia),
        Node::Button { id, label, glyph, variant, vertical, enabled, countdown, color, text_color, .. } => {
            let key = format!("button:{id}");
            let (fill, ink) = match variant {
                Variant::Normal => (Some(look.role(Role::SurfaceContainerHighest)), look.colors.fg),
                Variant::Primary => (Some(look.role(Role::Primary)), look.role(Role::OnPrimary)),
                Variant::Danger => (Some(look.role(Role::ErrorContainer)), look.role(Role::OnErrorContainer)),
                Variant::Ghost => (None, look.colors.fg),
            };
            // A colour of its own, over the variant's; its text suits it unless said.
            let (fill, ink) = match color.as_ref().and_then(|c| ColorRef::try_from(c.clone()).ok()) {
                Some(spec) => (Some(spec.resolve(look.palette)), look.paint(text_color.as_ref(), crate::theme::ink_on(spec, look.palette))),
                None => (fill, look.paint(text_color.as_ref(), ink)),
            };
            let radius = if *vertical { look.radius } else { b.h / 2.0 };
            dimmed(cr, !enabled, |cr| {
                if let Some(fill) = fill {
                    rounded_rect(cr, b.x, b.y, b.w, b.h, [radius; 4]);
                    set_color(cr, fill);
                    let _ = cr.fill();
                }
                if *enabled {
                    state_layer(cr, b, radius, ink, ia.layer(&key));
                }
                draw_button_content(cr, b, label.as_deref(), glyph.as_deref(), *vertical, ink, countdown.map(|c| c.get()), look);
            });
        }
        Node::Tile { id, glyph, label, detail, active } => {
            let key = format!("tile:{id}");
            let (bg, ink, badge, badge_ink) = if *active {
                (look.role(Role::PrimaryContainer), look.role(Role::OnPrimaryContainer), look.role(Role::Primary), look.role(Role::OnPrimary))
            } else {
                (look.role(Role::SurfaceContainerHigh), look.colors.fg, look.role(Role::SurfaceContainerHighest), look.colors.fg)
            };
            rounded_rect(cr, b.x, b.y, b.w, b.h, [look.radius; 4]);
            set_color(cr, bg);
            let _ = cr.fill();
            state_layer(cr, b, look.radius, ink, ia.layer(&key));
            let d = 36.0;
            let (cx, cy) = (b.x + 11.0 + d / 2.0, b.y + b.h / 2.0);
            cr.arc(cx, cy, d / 2.0, 0.0, TAU);
            set_color(cr, badge);
            let _ = cr.fill();
            centered_text(cr, &look.fonts.icon(None), glyph, cx, cy, badge_ink);
            let tx = b.x + 11.0 + d + 10.0;
            let tw = (b.x + b.w - 10.0 - tx).max(1.0);
            let title = layout_on(cr, &look.fonts.title, label, Some(tw), false);
            let (_, th) = layout_size(&title);
            let sub = detail.as_ref().map(|d| layout_on(cr, &look.fonts.small, d, Some(tw), false));
            let sh = sub.as_ref().map_or(0.0, |s| layout_size(s).1);
            let top = b.y + (b.h - th - sh) / 2.0;
            cr.move_to(tx, top);
            set_color(cr, ink);
            pangocairo::functions::show_layout(cr, &title);
            if let Some(sub) = sub {
                cr.move_to(tx, top + th);
                set_color(cr, ink.with_alpha(0.75));
                pangocairo::functions::show_layout(cr, &sub);
            }
        }
        Node::Toggle { id, label, value, enabled } => {
            let key = format!("toggle:{id}");
            dimmed(cr, !enabled, |cr| {
                if let Some(label) = label {
                    let switch_x = laid.parts.first().map_or(b.x + b.w, |s| s.x);
                    let layout = layout_on(cr, &look.fonts.body, label, Some((switch_x - b.x - 12.0).max(1.0)), false);
                    let (_, th) = layout_size(&layout);
                    cr.move_to(b.x, b.y + (b.h - th) / 2.0);
                    set_color(cr, look.colors.fg);
                    pangocairo::functions::show_layout(cr, &layout);
                }
                if let Some(s) = laid.parts.first() {
                    draw_switch(cr, *s, *value, look, ia.layer(&key));
                }
            });
        }
        Node::Segmented { id, options, selected } => {
            let r = b.h / 2.0;
            rounded_rect(cr, b.x + 0.5, b.y + 0.5, b.w - 1.0, b.h - 1.0, [r; 4]);
            set_color(cr, look.role(Role::OutlineVariant));
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            let last = options.len().saturating_sub(1);
            for (i, (option, part)) in options.iter().zip(&laid.parts).enumerate() {
                let radii = [
                    if i == 0 { r } else { 0.0 },
                    if i == last { r } else { 0.0 },
                    if i == last { r } else { 0.0 },
                    if i == 0 { r } else { 0.0 },
                ];
                let chosen = *selected == Some(i);
                if chosen {
                    rounded_rect(cr, part.x + 1.0, part.y + 1.0, part.w - 2.0, part.h - 2.0, radii);
                    set_color(cr, look.role(Role::SecondaryContainer));
                    let _ = cr.fill();
                } else if i > 0 && *selected != Some(i - 1) {
                    cr.rectangle(part.x - 0.5, part.y + 1.0, 1.0, part.h - 2.0);
                    set_color(cr, look.role(Role::OutlineVariant));
                    let _ = cr.fill();
                }
                let ink = if chosen { look.role(Role::OnSecondaryContainer) } else { look.colors.fg };
                let layer = ia.layer(&format!("segment:{id}:{i}"));
                if layer > 0.0 {
                    rounded_rect(cr, part.x + 1.0, part.y + 1.0, part.w - 2.0, part.h - 2.0, radii);
                    set_color(cr, ink.with_alpha(layer as f32));
                    let _ = cr.fill();
                }
                let layout = layout_on(cr, &look.fonts.body, option, Some((part.w - 12.0).max(1.0)), false);
                let (tw, th) = layout_size(&layout);
                cr.move_to(part.x + (part.w - tw) / 2.0, part.y + (part.h - th) / 2.0);
                set_color(cr, ink);
                pangocairo::functions::show_layout(cr, &layout);
            }
        }
        Node::Slider { id, value, glyph, label } => {
            let track = laid.parts.first().copied().unwrap_or(b);
            let cy = b.y + b.h / 2.0;
            if let Some(glyph) = glyph {
                let layout = layout_on(cr, &look.fonts.icon(None), glyph, None, false);
                let (_, gh) = layout_size(&layout);
                cr.move_to(b.x, cy - gh / 2.0);
                set_color(cr, look.colors.dim);
                pangocairo::functions::show_layout(cr, &layout);
            }
            if let Some(label) = label {
                let layout = layout_on(cr, &look.fonts.small, label, None, false);
                let (lw, lh) = layout_size(&layout);
                cr.move_to(b.x + b.w - lw, cy - lh / 2.0);
                set_color(cr, look.colors.dim);
                pangocairo::functions::show_layout(cr, &layout);
            }
            let v = value.get().clamp(0.0, 1.0);
            let (x0, w) = (track.x + 8.0, (track.w - 16.0).max(1.0));
            let h = 6.0;
            rounded_rect(cr, x0, cy - h / 2.0, w, h, [h / 2.0; 4]);
            set_color(cr, look.role(Role::SurfaceContainerHighest));
            let _ = cr.fill();
            if v > 0.0 {
                rounded_rect(cr, x0, cy - h / 2.0, (w * v).max(h), h, [h / 2.0; 4]);
                set_color(cr, look.colors.accent);
                let _ = cr.fill();
            }
            let knob_x = x0 + w * v;
            let layer = ia.layer(&format!("slider:{id}"));
            if layer > 0.0 {
                cr.arc(knob_x, cy, 14.0, 0.0, TAU);
                set_color(cr, look.colors.accent.with_alpha((layer * 1.6) as f32));
                let _ = cr.fill();
            }
            cr.arc(knob_x, cy, 8.0, 0.0, TAU);
            set_color(cr, look.colors.accent);
            let _ = cr.fill();
        }
        Node::Stepper { id, label, value } => {
            let layout = layout_on(cr, &look.fonts.body, label, Some((b.w * 0.55).max(1.0)), false);
            let (_, th) = layout_size(&layout);
            cr.move_to(b.x, b.y + (b.h - th) / 2.0);
            set_color(cr, look.colors.fg);
            pangocairo::functions::show_layout(cr, &layout);
            if let [minus, plus] = laid.parts[..] {
                for (part, glyph, delta) in [(minus, "\u{f0374}", -1), (plus, "\u{f0415}", 1)] {
                    let r = part.w / 2.0;
                    cr.arc(part.x + r, part.y + r, r, 0.0, TAU);
                    set_color(cr, look.role(Role::SurfaceContainerHighest));
                    let _ = cr.fill();
                    let layer = ia.layer(&format!("step:{id}:{delta}"));
                    if layer > 0.0 {
                        cr.arc(part.x + r, part.y + r, r, 0.0, TAU);
                        set_color(cr, look.colors.fg.with_alpha(layer as f32));
                        let _ = cr.fill();
                    }
                    centered_text(cr, &look.fonts.icon(None), glyph, part.x + r, part.y + r, look.colors.fg);
                }
                let mid = (minus.x + minus.w + plus.x) / 2.0;
                centered_text(cr, &look.fonts.body, value, mid, b.y + b.h / 2.0, look.colors.fg);
            }
        }
        Node::Progress { value, color } => {
            let r = b.h / 2.0;
            rounded_rect(cr, b.x, b.y, b.w, b.h, [r; 4]);
            set_color(cr, look.role(Role::SurfaceContainerHighest));
            let _ = cr.fill();
            let v = value.get().clamp(0.0, 1.0);
            if v > 0.0 {
                rounded_rect(cr, b.x, b.y, (b.w * v).max(b.h), b.h, [r; 4]);
                set_color(cr, look.paint(color.as_ref(), look.colors.accent));
                let _ = cr.fill();
            }
        }
        Node::Graph { values, color, span, id, active, .. } => {
            let r = look.radius.min(b.h / 4.0);
            rounded_rect(cr, b.x, b.y, b.w, b.h, [r; 4]);
            set_color(cr, look.role(Role::SurfaceContainerHighest));
            let _ = cr.fill();
            // Clickable: the state layer under the line, and a ring while what it opened shows.
            if let Some(id) = id {
                state_layer(cr, b, r, look.colors.fg, ia.layer(&format!("button:{id}")));
            }
            if *active {
                rounded_rect(cr, b.x + 0.75, b.y + 0.75, b.w - 1.5, b.h - 1.5, [(r - 0.75).max(0.0); 4]);
                set_color(cr, look.paint(color.as_ref(), look.colors.accent));
                cr.set_line_width(1.5);
                let _ = cr.stroke();
            }
            // Quarter lines.
            set_color(cr, look.colors.fg.with_alpha(0.08));
            cr.set_line_width(1.0);
            for q in 1..4 {
                let y = (b.y + b.h * f64::from(q) / 4.0).round() + 0.5;
                cr.move_to(b.x + r, y);
                cr.line_to(b.x + b.w - r, y);
            }
            let _ = cr.stroke();
            let n = span.map_or(values.len(), |s| s as usize).max(values.len()).max(2);
            if values.len() >= 2 {
                let line = look.paint(color.as_ref(), look.colors.accent);
                let step = b.w / (n - 1) as f64;
                let x0 = b.x + b.w - step * (values.len() - 1) as f64;
                let y_of = |v: &super::Num| b.y + 2.0 + (b.h - 4.0) * (1.0 - f64::from(v.get()).clamp(0.0, 1.0));
                let _ = cr.save();
                rounded_rect(cr, b.x, b.y, b.w, b.h, [r; 4]);
                cr.clip();
                cr.move_to(x0, b.y + b.h);
                for (i, v) in values.iter().enumerate() {
                    cr.line_to(x0 + step * i as f64, y_of(v));
                }
                cr.line_to(b.x + b.w, b.y + b.h);
                cr.close_path();
                set_color(cr, line.with_alpha(0.22));
                let _ = cr.fill();
                for (i, v) in values.iter().enumerate() {
                    let (x, y) = (x0 + step * i as f64, y_of(v));
                    if i == 0 { cr.move_to(x, y) } else { cr.line_to(x, y) }
                }
                set_color(cr, line);
                cr.set_line_width(1.5);
                cr.set_line_join(cairo::LineJoin::Round);
                let _ = cr.stroke();
                let _ = cr.restore();
            }
        }
        Node::Table { columns, rows, color } => draw_table(cr, laid, columns, rows, color.as_ref(), look),
        Node::List { id, items } => {
            for (item, row) in items.iter().zip(&laid.parts) {
                let key = format!("item:{id}:{}", item.key);
                let r = 10.0;
                if item.active {
                    rounded_rect(cr, row.x, row.y + 1.0, row.w, row.h - 2.0, [r; 4]);
                    set_color(cr, look.role(Role::SecondaryContainer));
                    let _ = cr.fill();
                }
                state_layer(cr, Bounds { y: row.y + 1.0, h: row.h - 2.0, ..*row }, r, look.colors.fg, ia.layer(&key));
                let ink = if item.active { look.role(Role::OnSecondaryContainer) } else { look.colors.fg };
                let mut tx = row.x + 12.0;
                if let Some(glyph) = &item.glyph {
                    let layout = layout_on(cr, &look.fonts.icon(None), glyph, None, false);
                    let (gw, gh) = layout_size(&layout);
                    cr.move_to(tx, row.y + (row.h - gh) / 2.0);
                    set_color(cr, if item.active { look.colors.accent } else { look.colors.dim });
                    pangocairo::functions::show_layout(cr, &layout);
                    tx += gw.max(18.0) + 12.0;
                }
                let mut right = row.x + row.w - 12.0;
                if let Some(trailing) = &item.trailing {
                    let layout = layout_on(cr, &look.fonts.small, trailing, None, false);
                    let (lw, lh) = layout_size(&layout);
                    right -= lw;
                    cr.move_to(right, row.y + (row.h - lh) / 2.0);
                    set_color(cr, if item.active { ink } else { look.colors.dim });
                    pangocairo::functions::show_layout(cr, &layout);
                    right -= 10.0;
                }
                let tw = (right - tx).max(1.0);
                let title = layout_on(cr, &look.fonts.body, &item.title, Some(tw), false);
                let (_, th) = layout_size(&title);
                let sub = item.subtitle.as_ref().map(|s| layout_on(cr, &look.fonts.small, s, Some(tw), false));
                let sh = sub.as_ref().map_or(0.0, |s| layout_size(s).1);
                let top = row.y + (row.h - th - sh) / 2.0;
                cr.move_to(tx, top);
                set_color(cr, ink);
                pangocairo::functions::show_layout(cr, &title);
                if let Some(sub) = sub {
                    cr.move_to(tx, top + th);
                    set_color(cr, if item.active { ink.with_alpha(0.75) } else { look.colors.dim });
                    pangocairo::functions::show_layout(cr, &sub);
                }
            }
        }
        Node::Input { id, placeholder, .. } => {
            let focused = ia.focus == Some(id.as_str());
            rounded_rect(cr, b.x, b.y, b.w, b.h, [8.0; 4]);
            set_color(cr, look.role(Role::SurfaceContainerHighest));
            let _ = cr.fill();
            if focused {
                rounded_rect(cr, b.x + 1.0, b.y + 1.0, b.w - 2.0, b.h - 2.0, [7.0; 4]);
                set_color(cr, look.colors.accent);
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            }
            let view = ia.input.and_then(|f| f(id));
            let (text, empty) = match &view {
                Some(InputView::Text(t)) if !t.is_empty() => (t.to_string(), false),
                Some(InputView::Hidden(n)) if *n > 0 => ("•".repeat(*n), false),
                _ => (placeholder.clone(), true),
            };
            let layout = layout_on(cr, &look.fonts.body, &text, Some((b.w - 24.0).max(1.0)), false);
            let (tw, th) = layout_size(&layout);
            let ty = b.y + (b.h - th) / 2.0;
            cr.move_to(b.x + 12.0, ty);
            set_color(cr, if empty { look.colors.dim } else { look.colors.fg });
            pangocairo::functions::show_layout(cr, &layout);
            if focused {
                let caret_x = b.x + 12.0 + if empty { 0.0 } else { tw + 1.0 };
                cr.rectangle(caret_x.min(b.x + b.w - 10.0), ty + 1.0, 1.5, th - 2.0);
                set_color(cr, look.colors.fg);
                let _ = cr.fill();
            }
        }
        Node::Separator => {
            cr.rectangle(b.x, b.y + (b.h / 2.0).floor(), b.w, 1.0);
            set_color(cr, look.role(Role::OutlineVariant));
            let _ = cr.fill();
        }
        Node::Spacer { .. } | Node::Unknown => {}
    }
    for child in &laid.children {
        draw(cr, child, look, ia);
    }
}

/// A table: the header in small dim text, each row over its bar, figures (end-aligned columns)
/// in a monospace font so they line up; a line above the first dim row.
fn draw_table(cr: &cairo::Context, laid: &Laid<'_>, columns: &[super::TableColumn], rows: &[super::TableRow], color: Option<&String>, look: &Look<'_>) {
    let n = columns.len();
    let (heads, boxes) = laid.parts.split_at(n.min(laid.parts.len()));
    let bar = look.paint(color, look.colors.accent);
    let mono = look.fonts.mono(0.85);
    let cell = |cr: &cairo::Context, text: &str, font: &str, column: &Bounds, end: bool, y: f64, h: f64, ink: Color| {
        let layout = layout_on(cr, font, text, Some(column.w.max(1.0)), false);
        let (tw, th) = layout_size(&layout);
        let x = if end { column.x + column.w - tw } else { column.x };
        cr.move_to(x, y + (h - th) / 2.0);
        set_color(cr, ink);
        pangocairo::functions::show_layout(cr, &layout);
    };
    for (column, head) in columns.iter().zip(heads) {
        cell(cr, &column.title, &look.fonts.small, head, column.align == super::Align::End, head.y, head.h, look.colors.dim);
    }
    for (i, (row, b)) in rows.iter().zip(boxes).enumerate() {
        if row.dim && i > 0 && !rows[i - 1].dim {
            cr.rectangle(b.x + TABLE_GAP, (b.y - TABLE_RULE / 2.0).floor(), b.w - 2.0 * TABLE_GAP, 1.0);
            set_color(cr, look.role(Role::OutlineVariant));
            let _ = cr.fill();
        }
        if let Some(share) = row.bar.map(|v| v.get().clamp(0.0, 1.0)).filter(|v| *v > 0.0) {
            rounded_rect(cr, b.x, b.y + 2.0, (b.w * share).max(4.0), b.h - 4.0, [6.0; 4]);
            set_color(cr, bar.with_alpha(0.18));
            let _ = cr.fill();
        }
        let ink = if row.dim { look.colors.dim } else { look.colors.fg };
        for ((column, head), text) in columns.iter().zip(heads).zip(&row.cells) {
            let end = column.align == super::Align::End;
            cell(cr, text, if end { &mono } else { &look.fonts.body }, head, end, b.y, b.h, ink);
        }
    }
}

/// Hover/press feedback: `ink` at a low alpha over the shape.
fn state_layer(cr: &cairo::Context, b: Bounds, radius: f64, ink: Color, alpha: f64) {
    if alpha > 0.0 {
        rounded_rect(cr, b.x, b.y, b.w, b.h, [radius; 4]);
        set_color(cr, ink.with_alpha(alpha as f32));
        let _ = cr.fill();
    }
}

/// Draws through `paint` at 38% opacity when `dim`, as disabled controls are.
fn dimmed(cr: &cairo::Context, dim: bool, paint: impl FnOnce(&cairo::Context)) {
    if dim {
        cr.push_group();
        paint(cr);
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(0.38);
    } else {
        paint(cr);
    }
}

fn centered_text(cr: &cairo::Context, font: &str, text: &str, cx: f64, cy: f64, color: Color) {
    let layout = layout_on(cr, font, text, None, false);
    let (w, h) = layout_size(&layout);
    cr.move_to(cx - w / 2.0, cy - h / 2.0);
    set_color(cr, color);
    pangocairo::functions::show_layout(cr, &layout);
}

#[allow(clippy::too_many_arguments)]
fn draw_button_content(
    cr: &cairo::Context,
    b: Bounds,
    label: Option<&str>,
    glyph: Option<&str>,
    vertical: bool,
    ink: Color,
    countdown: Option<f64>,
    look: &Look<'_>,
) {
    if vertical {
        let glyph_font = look.fonts.icon(Some(f64::from(look.fonts.icon_size()) * 1.6));
        let g = glyph.map(|g| layout_on(cr, &glyph_font, g, None, false));
        let l = label.map(|l| layout_on(cr, &look.fonts.small, l, Some((b.w - 8.0).max(1.0)), false));
        let gs = g.as_ref().map_or((0.0, 0.0), layout_size);
        let ls = l.as_ref().map_or((0.0, 0.0), layout_size);
        let top = b.y + (b.h - gs.1 - ls.1 - 2.0) / 2.0;
        let gcx = b.x + b.w / 2.0;
        if let Some(g) = &g {
            cr.move_to(gcx - gs.0 / 2.0, top);
            set_color(cr, ink);
            pangocairo::functions::show_layout(cr, g);
        }
        if let (Some(progress), Some(g)) = (countdown, &g) {
            // A ring around the glyph (its ink, not its line box) fills up as the countdown runs.
            let (ink_rect, _) = g.pixel_extents();
            let (iw, ih) = (f64::from(ink_rect.width()), f64::from(ink_rect.height()));
            let cy = top + f64::from(ink_rect.y()) + ih / 2.0;
            let r = iw.max(ih) / 2.0 + 6.0;
            cr.arc(gcx, cy, r, 0.0, TAU);
            set_color(cr, ink.with_alpha(0.2));
            cr.set_line_width(2.5);
            let _ = cr.stroke();
            cr.arc(gcx, cy, r, -FRAC_PI_2, -FRAC_PI_2 + TAU * progress.clamp(0.0, 1.0));
            set_color(cr, look.colors.warning);
            let _ = cr.stroke();
        }
        if let Some(l) = &l {
            cr.move_to(b.x + (b.w - ls.0) / 2.0, top + gs.1 + 2.0);
            set_color(cr, ink);
            pangocairo::functions::show_layout(cr, l);
        }
        return;
    }
    let g = glyph.map(|g| layout_on(cr, &look.fonts.icon(None), g, None, false));
    let gs = g.as_ref().map_or((0.0, 0.0), layout_size);
    let gap = if g.is_some() && label.is_some() { 6.0 } else { 0.0 };
    let l = label.map(|l| layout_on(cr, &look.fonts.body, l, Some((b.w - gs.0 - gap - 20.0).max(1.0)), false));
    let ls = l.as_ref().map_or((0.0, 0.0), layout_size);
    let mut x = b.x + (b.w - gs.0 - gap - ls.0) / 2.0;
    set_color(cr, ink);
    if let Some(g) = &g {
        cr.move_to(x, b.y + (b.h - gs.1) / 2.0);
        pangocairo::functions::show_layout(cr, g);
        x += gs.0 + gap;
    }
    if let Some(l) = &l {
        cr.move_to(x, b.y + (b.h - ls.1) / 2.0);
        pangocairo::functions::show_layout(cr, l);
    }
    if let Some(progress) = countdown {
        let w = (b.w - b.h) * progress.clamp(0.0, 1.0);
        rounded_rect(cr, b.x + b.h / 2.0, b.y + b.h - 4.0, w, 2.5, [1.25; 4]);
        set_color(cr, look.colors.warning);
        let _ = cr.fill();
    }
}

fn draw_switch(cr: &cairo::Context, s: Bounds, on: bool, look: &Look<'_>, layer: f64) {
    let r = s.h / 2.0;
    rounded_rect(cr, s.x, s.y, s.w, s.h, [r; 4]);
    if on {
        set_color(cr, look.colors.accent);
        let _ = cr.fill();
    } else {
        set_color(cr, look.role(Role::SurfaceContainerHighest));
        let _ = cr.fill_preserve();
        set_color(cr, look.role(Role::Outline));
        cr.set_line_width(1.5);
        let _ = cr.stroke();
    }
    let knob_r = if on { r - 4.0 } else { r - 6.0 };
    let knob_x = if on { s.x + s.w - r } else { s.x + r };
    if layer > 0.0 {
        cr.arc(knob_x, s.y + r, r + 4.0, 0.0, TAU);
        set_color(cr, look.colors.fg.with_alpha(layer as f32));
        let _ = cr.fill();
    }
    cr.arc(knob_x, s.y + r, knob_r, 0.0, TAU);
    set_color(cr, if on { look.colors.on_accent } else { look.role(Role::Outline) });
    let _ = cr.fill();
}

fn draw_image(cr: &cairo::Context, b: Bounds, src: &str, round: bool, look: &Look<'_>, ia: &Interaction<'_>) {
    let surface = ia.image.and_then(|f| f(src, b.w));
    cr.save().ok();
    if round {
        cr.arc(b.x + b.w / 2.0, b.y + b.h / 2.0, b.w.min(b.h) / 2.0, 0.0, TAU);
    } else {
        rounded_rect(cr, b.x, b.y, b.w, b.h, [look.radius.min(b.w / 4.0); 4]);
    }
    cr.clip();
    match surface {
        Some(surface) => {
            let (iw, ih) = (f64::from(surface.width()).max(1.0), f64::from(surface.height()).max(1.0));
            // Cover the box, cropping the longer side.
            let scale = (b.w / iw).max(b.h / ih);
            cr.translate(b.x + (b.w - iw * scale) / 2.0, b.y + (b.h - ih * scale) / 2.0);
            cr.scale(scale, scale);
            if cr.set_source_surface(&surface, 0.0, 0.0).is_ok() {
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
            }
        }
        None => {
            cr.rectangle(b.x, b.y, b.w, b.h);
            set_color(cr, look.role(Role::SurfaceContainerHighest));
            let _ = cr.fill();
        }
    }
    cr.restore().ok();
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::hit::regions;
    use super::super::layout::{LayoutCx, layout};
    use super::super::text::PangoMeasure;
    use super::super::{Item, Num};
    use super::*;
    use crate::config::UiConfig;

    /// Renders a sample page to `target/node-sample.png` for a look at the widgets.
    #[test]
    #[ignore = "writes a PNG for visual checks"]
    fn render_sample() {
        let page = Node::column(vec![
            Node::row(vec![
                Node::Image { src: "none".into(), size: Num(44.0), round: true },
                Node::column(vec![Node::styled("t44k", TextStyle::Title), Node::styled("up 3 h 12 min", TextStyle::Small)]),
                Node::Button { id: "settings".into(), label: None, glyph: Some("\u{f0493}".into()), variant: Variant::Ghost, vertical: false, enabled: true, countdown: None, submit: None, color: None, text_color: None },
            ]),
            Node::Grid {
                columns: 5,
                gap: Some(Num(6.0)),
                children: [("lock", "\u{f033e}", "Lock"), ("logout", "\u{f0343}", "Log out"), ("suspend", "\u{f04b2}", "Suspend"), ("reboot", "\u{f0709}", "Reboot"), ("poweroff", "\u{f0425}", "Shut down")]
                    .iter()
                    .enumerate()
                    .map(|(i, (id, glyph, label))| Node::Button {
                        id: id.to_string(),
                        label: Some(label.to_string()),
                        glyph: Some(glyph.to_string()),
                        variant: if i == 4 { Variant::Danger } else { Variant::Normal },
                        vertical: true,
                        enabled: true,
                        countdown: (i == 3).then_some(Num(0.6)),
                        submit: None,
                        color: None,
                        text_color: None,
                    })
                    .collect(),
            },
            Node::Grid {
                columns: 2,
                gap: None,
                children: vec![
                    Node::Tile { id: "wifi".into(), glyph: "\u{f0928}".into(), label: "Wi-Fi".into(), detail: Some("kotyo".into()), active: true },
                    Node::Tile { id: "bt".into(), glyph: "\u{f00af}".into(), label: "Bluetooth".into(), detail: Some("Off".into()), active: false },
                ],
            },
            Node::card(Node::column(vec![
                Node::Slider { id: "volume".into(), value: Num(0.45), glyph: Some("\u{f057e}".into()), label: Some("45%".into()) },
                Node::Slider { id: "brightness".into(), value: Num(0.3), glyph: Some("\u{f00e0}".into()), label: Some("30%".into()) },
            ])),
            Node::Segmented { id: "profile".into(), options: vec!["Saver".into(), "Balanced".into(), "Performance".into()], selected: Some(1) },
            Node::Toggle { id: "wifi-on".into(), label: Some("Wi-Fi".into()), value: true, enabled: true },
            Node::Stepper { id: "lock".into(), label: "Lock after".into(), value: "10 min".into() },
            Node::Progress { value: Num(0.73), color: None },
            Node::List {
                id: "nets".into(),
                items: vec![
                    Item { key: "kotyo".into(), title: "kotyo".into(), subtitle: Some("Connected · WPA2".into()), glyph: Some("\u{f0928}".into()), trailing: Some("81%".into()), active: true, expanded: None },
                    Item { key: "KoSza".into(), title: "KoSza".into(), subtitle: Some("Saved".into()), glyph: Some("\u{f0925}".into()), trailing: Some("54%".into()), active: false, expanded: Some(Box::new(Node::column(vec![Node::Input { id: "pw".into(), placeholder: "Password".into(), secret: true }, Node::row(vec![Node::spacer(), Node::button("connect", "Connect")])]))) },
                ],
            },
            Node::Separator,
            Node::styled("Wrapped text that is long enough to need a second line in this narrow panel.", TextStyle::Dim),
        ]);
        let (w, h, scale) = (420.0, 980.0, 1.6667);
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, (w * scale) as i32, (h * scale) as i32).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.scale(scale, scale);
        let palette = crate::theme::extract::palette_from_seed(Color::from_rgb(0xef4538), crate::theme::SchemeKind::TonalSpot, true, 0.0);
        let mut config = crate::config::Config::default();
        config.theme.opacity = 1.0;
        let colors = crate::theme::resolve(&palette, &config);
        rounded_rect(&cr, 0.0, 0.0, w, h, [16.0; 4]);
        set_color(&cr, colors.bg);
        let _ = cr.fill();
        let fonts = Fonts::new(&UiConfig::default());
        let mut measure = PangoMeasure::new();
        let scroll = HashMap::new();
        let laid = layout(&page, 16.0, 16.0, w - 32.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        let look = Look { palette: &palette, colors: &colors, fonts: &fonts, radius: 14.0 };
        let input = |id: &str| (id == "pw").then_some(InputView::Hidden(5));
        let ia = Interaction { hover: Some("tile:bt"), pressed: None, focus: Some("pw"), input: Some(&input), image: None };
        draw(&cr, &laid, &look, &ia);
        assert!(!regions(&laid).regions.is_empty());
        drop(cr);
        let mut file = std::fs::File::create(concat!(env!("CARGO_MANIFEST_DIR"), "/target/node-sample.png")).unwrap();
        surface.write_to_png(&mut file).unwrap();
    }
}
