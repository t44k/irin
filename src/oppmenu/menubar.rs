//! The menubar card: the clock with the date under it on the left, and two right-aligned lanes
//! of compact widgets beside them, the workspace widget in the middle of what's free in its row;
//! a temporary widget takes the whole row under the clock for a moment, and so does a hovered
//! button's name or tray icon's tooltip too long for the clock's column.
//! Notification pop-ups stack under it, then the latest copies for a moment after something's
//! copied, and while the pointer is on it a row of toolbar buttons folds out along its bottom.

use crate::config::{Color, UiConfig};
use crate::oppmenu::TOOLBAR_H;
use crate::oppmenu::popups::{self, ACTIONS_H, EDGE, GAP, ICON, MARGIN, MORE_H, MORE_IN_H, PAD as POP_PAD};
use crate::oppmenu::plugin::{Ink, ToolView, WidgetView};
use crate::services::state::NotifyMode;
use crate::theme::{Colors, Palette, Role};
use crate::ui::node::layout::Bounds;
use crate::ui::node::text::{Fonts, layout_on};
use crate::ui::{layout_size, rounded_rect, set_color};

const PAD: f64 = 14.0;
const WIDGET_GAP: f64 = 10.0;
/// Between what's on the left of a row and its lane.
const LEFT_GAP: f64 = 16.0;
/// At least this much free on both sides of the centred widget.
const CENTER_GAP: f64 = 10.0;
/// The widget centred in the free space of its row rather than packed into the lane.
const CENTERED: &str = "workspace";
/// The longest a flash's bar gets, however wide the row under the clock.
const FLASH_BAR: f64 = 240.0;

/// Everything one output's menubar shows; equal contents draw the same pixels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct BarContent {
    pub clock: Option<String>,
    /// The workspace shown, as the compact island draws it under the clock.
    pub workspace: Option<WidgetView>,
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
    /// Notification pop-ups, newest first, and how many more wait.
    pub popups: Vec<PopupView>,
    pub more: usize,
    pub hover_popup: Option<PopupTarget>,
    /// The latest copies, newest first (shown after a copy).
    pub clips: Vec<ClipView>,
    pub hover_clip: Option<ClipTarget>,
    /// The copies have the keyboard: the chosen one's position (from 1) and how many there are.
    pub picking: Option<(usize, usize)>,
    /// A look at the chosen copy.
    pub peek: Option<PeekView>,
    /// Tray icons (a row of the fold-out under the toolbar), and the hovered one.
    pub tray: Vec<TrayView>,
    pub hover_tray: Option<String>,
    /// For the icons-only island: the bell (with the unread count, or crossed out while not
    /// disturbing), and the notifications staying on screen, by their app's icon.
    pub bell: Option<WidgetView>,
    pub stationary: Vec<StationaryView>,
}

/// A notification staying on screen, as the icons-only island shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StationaryView {
    pub id: u32,
    /// Its app's icon (`icon:<name>`, `file:<path>`, `notif:<id>`).
    pub image: Option<String>,
    /// Shown without a picture.
    pub initial: Option<char>,
    pub critical: bool,
}

/// The icons-only island's rows under the clock and workspace: the bell's, and one per
/// notification staying on screen (the last of them "+N" when more stay than fit).
pub const COMPACT_BELL_H: f64 = 26.0;
pub const COMPACT_ICON: f64 = 26.0;
pub const COMPACT_ICON_ROW: f64 = 32.0;
pub const COMPACT_MAX_ICONS: usize = 4;

/// How much taller the icons-only island gets for the bell and `icons` stationary ones.
pub fn compact_extra(bell: bool, icons: usize) -> f64 {
    let rows = icons.min(COMPACT_MAX_ICONS) as f64 * COMPACT_ICON_ROW;
    let extra = if bell { COMPACT_BELL_H } else { 0.0 } + rows;
    if extra > 0.0 { extra + 4.0 } else { 0.0 }
}

/// A copy as drawn under the menubar.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClipView {
    pub id: u64,
    /// One line of its text ("A picture" for a picture alone).
    pub text: Option<String>,
    /// `clip:<id>`: its picture's preview.
    pub image: Option<String>,
    /// "Alacritty · 2 min · → Firefox".
    pub detail: String,
    /// It's on the clipboard now.
    pub current: bool,
    /// Chosen in the list that has the keyboard (Mod+B).
    pub selected: bool,
    pub height: u32,
}

/// A tray icon in the fold-out.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrayView {
    pub key: String,
    /// `tray:<key>` (its pixels) or `icon:<name>`.
    pub image: Option<String>,
    /// Shown without a picture.
    pub initial: Option<char>,
    pub attention: bool,
}

/// The tray row's height.
pub const TRAY_H: f64 = 40.0;

/// A look at the copy chosen with the keys (Mod+B), under the list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PeekView {
    /// Its first lines, formatted (markup indented, JSON pretty-printed).
    pub lines: Vec<String>,
    /// They read best in a monospace font.
    pub mono: bool,
    /// `clip:<id>`: its picture instead.
    pub image: Option<String>,
}

/// What a click on the copies does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClipTarget {
    /// The copy: pasted (right click: put on the clipboard).
    Item(u64),
    /// "All": the clipboard page.
    More,
}

/// An action button on a pop-up, with the colours its sender picked (specs, resolved when
/// drawn).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PopupAction {
    pub key: String,
    pub label: String,
    pub color: Option<crate::services::state::ButtonColor>,
}

/// A notification pop-up as drawn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PopupView {
    pub id: u32,
    /// Its app's key: the stack it belongs to.
    pub key: String,
    pub app: String,
    /// Where in the app it came from ("github.com").
    pub origin: Option<String>,
    /// "now", "5 min".
    pub age: String,
    pub summary: String,
    pub body: String,
    /// `notif:<id>`, `icon:<name>` or `file:<path>`.
    pub image: Option<String>,
    pub actions: Vec<PopupAction>,
    /// A glyph in place of a missing picture (its plugin's; a bell without one).
    pub glyph: Option<String>,
    pub critical: bool,
    /// Stays until dismissed (a pin by its age).
    pub stationary: bool,
    /// A progress bar, 0..=100 (the `value` hint).
    pub progress: Option<u8>,
    /// Others of its app hidden behind it ("+2 more from Slack").
    pub more: usize,
    /// Its stack is opened out: the line opens the notifications page instead.
    pub expanded: bool,
    /// The gear's choice is open on it: the app's mode, and whether a rule decides instead.
    pub chooser: Option<(NotifyMode, bool)>,
    /// Logical pixels, as measured.
    pub height: u32,
    pub body_lines: u8,
}

/// What a click on a pop-up does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PopupTarget {
    /// The notification itself: its default action.
    Open(u32),
    Close(u32),
    Action(u32, String),
    /// "+2 more": the notifications page.
    More,
    /// "+2 more from Slack": that app's stack opened out.
    Expand(String),
    /// The gear: how its app's notifications show.
    Gear(u32),
    /// A mode picked for its app.
    SetMode(u32, NotifyMode),
    /// "More…": the rules, at its app.
    Rules(u32),
}

impl PopupTarget {
    /// The notification it belongs to.
    pub fn id(&self) -> Option<u32> {
        match self {
            PopupTarget::Open(id) | PopupTarget::Close(id) | PopupTarget::Action(id, _) | PopupTarget::Gear(id) | PopupTarget::SetMode(id, _) | PopupTarget::Rules(id) => Some(*id),
            PopupTarget::More | PopupTarget::Expand(_) => None,
        }
    }
}

/// The card's shape: `base` logical pixels of menubar, then `popups` of pop-ups and `clips` of
/// copies, then the toolbar in what's left of `height`.
pub struct Card<'a> {
    pub width: f64,
    pub height: f64,
    pub base: f64,
    pub popups: f64,
    pub clips: f64,
    /// Pictures by source.
    pub images: &'a dyn Fn(&str) -> Option<cairo::ImageSurface>,
}

/// Where each widget, toolbar button and pop-up part ended up (card-local logical pixels).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarLayout {
    pub widgets: Vec<(Bounds, String)>,
    pub tools: Vec<(Bounds, String)>,
    /// Later entries lie on top of earlier ones (a pop-up's buttons on the pop-up).
    pub popups: Vec<(Bounds, PopupTarget)>,
    pub clips: Vec<(Bounds, ClipTarget)>,
    pub tray: Vec<(Bounds, String)>,
}

impl BarLayout {
    pub fn popup_at(&self, x: f64, y: f64) -> Option<&PopupTarget> {
        self.popups.iter().rev().find(|(b, _)| b.contains(x, y)).map(|(_, t)| t)
    }

    pub fn clip_at(&self, x: f64, y: f64) -> Option<&ClipTarget> {
        self.clips.iter().rev().find(|(b, _)| b.contains(x, y)).map(|(_, t)| t)
    }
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
        view.color.map_or(default, |c| c.resolve(self.palette))
    }
}

/// The compact island, `width` × `height` logical: the clock as hour over minute and the
/// workspace in its box in the top `base`, then the bell and the notifications staying on screen
/// (the bell's box is the "notifications" widget's; an icon's opens its notification).
#[allow(clippy::too_many_arguments)]
pub fn draw_compact(
    cr: &cairo::Context,
    scale: f64,
    (width, height, base): (f64, f64, f64),
    content: &BarContent,
    images: &dyn Fn(&str) -> Option<cairo::ImageSurface>,
    ui: &UiConfig,
    colors: &Colors,
    palette: &Palette,
) -> BarLayout {
    cr.scale(scale, scale);
    rounded_rect(cr, 0.0, 0.0, width, height, [ui.radius.min(width / 3.0); 4]);
    set_color(cr, colors.bg);
    let _ = cr.fill_preserve();
    set_color(cr, colors.highlight);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    let fonts = Fonts::new(ui);
    let workspace = content.workspace.as_ref();
    let parts: Vec<&str> =
        content.clock.as_deref().map(|c| c.split(|ch: char| !ch.is_alphanumeric()).filter(|p| !p.is_empty()).take(2).collect()).unwrap_or_default();
    let font = fonts.scaled(if parts.len() > 1 { 1.35 } else { 0.9 }, true);
    let layouts: Vec<_> = parts.iter().map(|p| layout_on(cr, &font, p, Some(width), false)).collect();
    let label = workspace.and_then(|w| w.text.as_deref()).map(|t| layout_on(cr, &fonts.scaled(0.9, true), t, Some(width), false));
    // Stacked by their ink, not their lines, so the three fit the island's height.
    let ink = |layout: &pango::Layout| {
        let (ink, _) = layout.pixel_extents();
        (f64::from(ink.y()), f64::from(ink.height()))
    };
    const LINE_GAP: f64 = 5.0;
    const BOX_GAP: f64 = 7.0;
    let box_h = label.as_ref().map(|l| layout_size(l).1 + 2.0);
    let clock_h: f64 = layouts.iter().map(|l| ink(l).1).sum::<f64>() + LINE_GAP * layouts.len().saturating_sub(1) as f64;
    let total = clock_h + box_h.map_or(0.0, |h| h + if layouts.is_empty() { 0.0 } else { BOX_GAP });
    let mut y = ((base.min(height) - total) / 2.0).round();
    let mut workspace_box = None;
    for (i, layout) in layouts.iter().enumerate() {
        let (w, _) = layout_size(layout);
        let (top, h) = ink(layout);
        cr.move_to((width - w) / 2.0, y - top);
        // The minutes a shade quieter than the hour.
        set_color(cr, if i == 0 { colors.fg } else { colors.dim });
        pangocairo::functions::show_layout(cr, layout);
        y += h + LINE_GAP;
    }
    if let (Some(label), Some(box_h), Some(view)) = (&label, box_h, workspace) {
        if !layouts.is_empty() {
            y += BOX_GAP - LINE_GAP;
        }
        let (tw, th) = layout_size(label);
        let box_w = (tw + 12.0).max(box_h).min(width - 8.0);
        let x = (width - box_w) / 2.0;
        rounded_rect(cr, x + 0.75, y + 0.75, box_w - 1.5, box_h - 1.5, [5.0; 4]);
        set_color(cr, view.color.map_or(colors.fg, |c| c.resolve(palette)));
        cr.set_line_width(1.5);
        let _ = cr.stroke();
        cr.move_to((width - tw) / 2.0, y + (box_h - th) / 2.0);
        pangocairo::functions::show_layout(cr, label);
        workspace_box = Some(Bounds::new(x - 2.0, y, box_w + 4.0, box_h));
    }

    // Under them, the bell and the notifications staying on screen.
    let mut out = BarLayout::default();
    // The workspace's box opens the workspace list, as in the full card.
    out.widgets.extend(workspace_box.map(|b| (b, "workspace".to_string())));
    let mut y = base;
    if content.bell.is_some() || !content.stationary.is_empty() {
        cr.rectangle(8.0, y, width - 16.0, 1.0);
        set_color(cr, colors.highlight);
        let _ = cr.fill();
        y += 4.0;
    }
    if let Some(bell) = &content.bell {
        let style = Style {
            clock_font: String::new(),
            small_font: fonts.scaled(0.8, false),
            bold_small: fonts.scaled(0.8, true),
            bold_tiny: fonts.scaled(0.72, true),
            fonts: fonts.clone(),
            colors,
            palette,
        };
        let w = widget_width(cr, bell, width, &style);
        draw_widget(cr, (width - w) / 2.0, y + COMPACT_BELL_H / 2.0, bell, width, &style);
        out.widgets.push((Bounds::new(0.0, y, width, COMPACT_BELL_H), "notifications".into()));
        y += COMPACT_BELL_H;
    }
    let overflow = content.stationary.len() > COMPACT_MAX_ICONS;
    for (i, n) in content.stationary.iter().take(COMPACT_MAX_ICONS).enumerate() {
        let (cx, cy) = (width / 2.0, y + COMPACT_ICON_ROW / 2.0);
        let (x0, y0) = (cx - COMPACT_ICON / 2.0, cy - COMPACT_ICON / 2.0);
        let row = Bounds::new(0.0, y, width, COMPACT_ICON_ROW);
        if overflow && i + 1 == COMPACT_MAX_ICONS {
            // The rest: how many more stay.
            let more = layout_on(cr, &fonts.scaled(0.8, true), &format!("+{}", content.stationary.len() - i), None, false);
            let (tw, th) = layout_size(&more);
            cr.move_to(cx - tw / 2.0, cy - th / 2.0);
            set_color(cr, colors.dim);
            pangocairo::functions::show_layout(cr, &more);
            out.widgets.push((row, "notifications".into()));
            break;
        }
        match n.image.as_deref().and_then(images) {
            Some(image) => {
                let k = COMPACT_ICON / f64::from(image.width().max(image.height()).max(1));
                let _ = cr.save();
                rounded_rect(cr, x0, y0, COMPACT_ICON, COMPACT_ICON, [6.0; 4]);
                cr.clip();
                cr.translate(x0, y0);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&image, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            }
            None => {
                rounded_rect(cr, x0, y0, COMPACT_ICON, COMPACT_ICON, [COMPACT_ICON / 2.0; 4]);
                set_color(cr, palette.get(Role::SecondaryContainer));
                let _ = cr.fill();
                let text = n.initial.map_or_else(|| "\u{f009a}".to_string(), |c| c.to_string());
                let font = if n.initial.is_some() { fonts.scaled(0.9, true) } else { fonts.icon(None) };
                let layout = layout_on(cr, &font, &text, None, false);
                let (tw, th) = layout_size(&layout);
                cr.move_to(cx - tw / 2.0, cy - th / 2.0);
                set_color(cr, palette.get(Role::OnSecondaryContainer));
                pangocairo::functions::show_layout(cr, &layout);
            }
        }
        if n.critical {
            rounded_rect(cr, x0 - 2.0, y0 - 2.0, COMPACT_ICON + 4.0, COMPACT_ICON + 4.0, [8.0; 4]);
            set_color(cr, colors.warning);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
        out.popups.push((row, PopupTarget::Open(n.id)));
        y += COMPACT_ICON_ROW;
    }
    out
}

/// Draws the card into `cr` (physical pixels at `scale`).
pub fn draw(cr: &cairo::Context, scale: f64, card: &Card<'_>, content: &BarContent, ui: &UiConfig, colors: &Colors, palette: &Palette) -> BarLayout {
    let (width, height, base) = (card.width, card.height, card.base);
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
    let right = width - PAD;
    // A flash (volume, brightness) takes the whole row under the clock, and so does a hint (a
    // tray icon's tooltip, say) too long for the column, read whole; the widgets on that row
    // make room for it.
    let mut row_w = None;
    let mut second_w: f64 = 0.0;
    if let Some(hint) = &content.hint {
        let layout = layout_on(cr, &style.small_font, hint, Some(right - PAD), false);
        cr.move_to(PAD, line2);
        set_color(cr, colors.accent);
        pangocairo::functions::show_layout(cr, &layout);
        second_w = layout_size(&layout).0;
        // A short one stays in the column, so hovering the buttons doesn't move the lanes.
        if second_w > column {
            row_w = Some(second_w);
        }
    } else if let Some(flash) = &content.flash {
        let w = draw_flash(cr, PAD, line2, line_h, right - PAD, flash, &style);
        row_w = Some(w);
        second_w = w;
    } else if let Some(date) = &date {
        cr.move_to(PAD, line2);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, date);
        second_w = layout_size(date).0;
    }

    // Right: a lane per row, right-aligned beside what's on the left of that row (the clock on
    // the top one, the date's column or a flash or a long hint on the bottom one), the workspace
    // widget in the middle of what's left free. A single lane sits in the middle of the card, or
    // on the top row while a flash or a long hint has the bottom one.
    let (top_left, bottom_left) = match clock {
        Some(_) => (PAD + left_w, PAD + column),
        // Without the clock the second line sits in the middle, beside both rows.
        None => (PAD + second_w, PAD + second_w),
    };
    let row_left = row_w.map(|w| PAD + w);
    let mut out = BarLayout::default();
    let single = if row_w.is_some() { (height * 0.34, top_left) } else { (height * 0.5, bottom_left.max(top_left)) };
    let lanes: [(&[(String, WidgetView)], f64, f64, Option<f64>); 2] = if content.bottom.is_empty() {
        [(&content.top, single.0, single.1, None), (&[], 0.0, 0.0, None)]
    } else if content.top.is_empty() {
        [(&content.bottom, single.0, single.1, None), (&[], 0.0, 0.0, None)]
    } else {
        [(&content.top, height * 0.34, top_left, None), (&content.bottom, height * 0.68, bottom_left, row_left)]
    };
    let lane_h = height * 0.34;
    for (widgets, cy, left, beside) in lanes {
        let mut sized: Vec<(&String, &WidgetView, f64)> =
            widgets.iter().map(|(id, view)| (id, view, widget_width(cr, view, width, &style))).collect();
        let center = sized.iter().position(|(id, ..)| id.as_str() == CENTERED).map(|i| sized.remove(i));
        let widths: Vec<f64> = sized.iter().map(|s| s.2).collect();
        let row = row_layout(left, beside, right, center.map(|c| c.2), &widths);
        let placed = row.kept.clone().zip(row.xs.iter().copied()).map(|(i, x)| (sized[i], x));
        let centered = center.zip(row.center_x);
        for ((id, view, w), x) in placed.chain(centered) {
            draw_widget(cr, x, cy, view, width, &style);
            out.widgets.push((Bounds::new(x - WIDGET_GAP / 2.0, cy - lane_h / 2.0, w + WIDGET_GAP, lane_h), id.clone()));
        }
    }

    if card.popups > 0.5 && !content.popups.is_empty() {
        let _ = cr.save();
        cr.rectangle(0.0, base, width, card.popups);
        cr.clip();
        out.popups = draw_popups(cr, width, base, content, card.images, &style);
        let _ = cr.restore();
    }
    let clips_top = base + card.popups;
    if card.clips > 0.5 && !content.clips.is_empty() {
        let _ = cr.save();
        cr.rectangle(0.0, clips_top, width, card.clips);
        cr.clip();
        out.clips = draw_clips(cr, width, clips_top, content, card.images, &style);
        let _ = cr.restore();
    }
    let toolbar_top = clips_top + card.clips;
    let fold_h = if content.tools.is_empty() { 0.0 } else { TOOLBAR_H } + if content.tray.is_empty() { 0.0 } else { TRAY_H };
    if fold_h > 0.0 && card_h > toolbar_top + 0.5 {
        let reveal = ((card_h - toolbar_top) / fold_h).clamp(0.0, 1.0);
        let _ = cr.save();
        rounded_rect(cr, 0.0, 0.0, width, card_h, [ui.radius; 4]);
        cr.clip();
        cr.push_group();
        if !content.tools.is_empty() {
            out.tools = draw_toolbar(cr, width, toolbar_top, content, &style);
        }
        if !content.tray.is_empty() {
            let top = toolbar_top + if content.tools.is_empty() { 0.0 } else { TOOLBAR_H };
            out.tray = draw_tray(cr, width, top, content, card.images, &style);
        }
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(reveal);
        let _ = cr.restore();
    }
    out
}

/// The tray icons' row at `top`, centred. Returns their boxes.
fn draw_tray(
    cr: &cairo::Context,
    width: f64,
    top: f64,
    content: &BarContent,
    images: &dyn Fn(&str) -> Option<cairo::ImageSurface>,
    style: &Style<'_>,
) -> Vec<(Bounds, String)> {
    let colors = style.colors;
    cr.rectangle(PAD, top, width - 2.0 * PAD, 1.0);
    set_color(cr, colors.highlight);
    let _ = cr.fill();
    let n = content.tray.len() as f64;
    let step = ((width - 2.0 * PAD) / n).min(38.0);
    let icon = (step - 12.0).clamp(14.0, 22.0);
    let x0 = (width - step * n) / 2.0;
    let cy = top + TRAY_H / 2.0;
    let mut boxes = Vec::new();
    for (i, item) in content.tray.iter().enumerate() {
        let cx = x0 + step * (i as f64 + 0.5);
        if content.hover_tray.as_deref() == Some(item.key.as_str()) {
            let size = icon + 10.0;
            rounded_rect(cr, cx - size / 2.0, cy - size / 2.0, size, size, [size / 2.0; 4]);
            set_color(cr, colors.fg.with_alpha(0.08));
            let _ = cr.fill();
        }
        match item.image.as_deref().and_then(images) {
            Some(image) => {
                let k = icon / f64::from(image.width().max(image.height()).max(1));
                let _ = cr.save();
                cr.translate(cx - icon / 2.0, cy - icon / 2.0);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&image, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            }
            None => {
                let layout = layout_on(cr, &style.bold_small, &item.initial.unwrap_or('?').to_string(), None, false);
                let (tw, th) = layout_size(&layout);
                cr.move_to(cx - tw / 2.0, cy - th / 2.0);
                set_color(cr, colors.fg);
                pangocairo::functions::show_layout(cr, &layout);
            }
        }
        // It wants attention: a dot in the corner.
        if item.attention {
            cr.arc(cx + icon / 2.0, cy - icon / 2.0, 3.5, 0.0, std::f64::consts::TAU);
            set_color(cr, colors.accent);
            let _ = cr.fill();
        }
        boxes.push((Bounds::new(cx - step / 2.0, top, step, TRAY_H), item.key.clone()));
    }
    boxes
}

/// The latest copies, from `top`: a "Clipboard" heading with an "All" link, then a row each.
/// Returns their boxes.
fn draw_clips(
    cr: &cairo::Context,
    width: f64,
    top: f64,
    content: &BarContent,
    images: &dyn Fn(&str) -> Option<cairo::ImageSurface>,
    style: &Style<'_>,
) -> Vec<(Bounds, ClipTarget)> {
    use crate::clipboard::{GAP, HEADER_H};
    let colors = style.colors;
    let hover = content.hover_clip.as_ref();
    let mut boxes = Vec::new();
    cr.rectangle(PAD, top, width - 2.0 * PAD, 1.0);
    set_color(cr, colors.highlight);
    let _ = cr.fill();
    let (heading_font, text_font, detail_font) = (style.fonts.scaled(0.8, true), style.fonts.scaled(0.92, false), style.fonts.scaled(0.78, false));
    // While the list has the keyboard: which copy of how many, and the keys.
    let title = match content.picking {
        Some((at, of)) => format!("Clipboard  {at}/{of}"),
        None => "Clipboard".to_string(),
    };
    let heading = layout_on(cr, &heading_font, &title, None, false);
    let (_, hh) = layout_size(&heading);
    cr.move_to(PAD, top + (HEADER_H - hh) / 2.0);
    set_color(cr, colors.dim);
    pangocairo::functions::show_layout(cr, &heading);
    if content.picking.is_some() {
        let keys = layout_on(cr, &heading_font, "↑↓  ⏎ paste  ⌫ remove", None, false);
        let (kw, kh) = layout_size(&keys);
        cr.move_to(width - PAD - kw, top + (HEADER_H - kh) / 2.0);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, &keys);
    } else {
        let all = layout_on(cr, &heading_font, "All", None, false);
        let (aw, ah) = layout_size(&all);
        let link = Bounds::new(width - PAD - aw - 12.0, top + 2.0, aw + 12.0, HEADER_H - 4.0);
        if hover == Some(&ClipTarget::More) {
            rounded_rect(cr, link.x, link.y, link.w, link.h, [link.h / 2.0; 4]);
            set_color(cr, colors.fg.with_alpha(0.08));
            let _ = cr.fill();
        }
        cr.move_to(link.x + 6.0, top + (HEADER_H - ah) / 2.0);
        set_color(cr, colors.accent);
        pangocairo::functions::show_layout(cr, &all);
        boxes.push((link, ClipTarget::More));
    }

    let mut y = top + HEADER_H;
    for clip in &content.clips {
        let (x, w, h) = (MARGIN, width - 2.0 * MARGIN, f64::from(clip.height));
        let target = ClipTarget::Item(clip.id);
        rounded_rect(cr, x, y, w, h, [10.0; 4]);
        if clip.selected {
            set_color(cr, colors.accent.with_alpha(0.22));
            let _ = cr.fill_preserve();
            set_color(cr, colors.accent);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        } else {
            set_color(cr, colors.fg.with_alpha(if hover == Some(&target) { 0.10 } else { 0.05 }));
            let _ = cr.fill();
        }
        // What's on the clipboard now has a mark.
        if clip.current {
            rounded_rect(cr, x + 4.0, y + 8.0, 3.0, h - 16.0, [1.5; 4]);
            set_color(cr, colors.accent);
            let _ = cr.fill();
        }
        let mut tx = x + 14.0;
        if let Some(image) = clip.image.as_deref().and_then(images) {
            let side = h - 12.0;
            let (iw, ih) = (f64::from(image.width().max(1)), f64::from(image.height().max(1)));
            let k = side / iw.max(ih);
            let _ = cr.save();
            rounded_rect(cr, tx, y + 6.0, side, side, [6.0; 4]);
            cr.clip();
            cr.translate(tx + (side - iw * k) / 2.0, y + 6.0 + (side - ih * k) / 2.0);
            cr.scale(k, k);
            let _ = cr.set_source_surface(&image, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Good);
            let _ = cr.paint();
            let _ = cr.restore();
            tx += side + 10.0;
        }
        let room = (x + w - 10.0 - tx).max(20.0);
        let text = layout_on(cr, &text_font, clip.text.as_deref().unwrap_or(""), Some(room), false);
        let detail = layout_on(cr, &detail_font, &clip.detail, Some(room), false);
        let ((_, th), (_, dh)) = (layout_size(&text), layout_size(&detail));
        let ty = y + (h - th - dh) / 2.0;
        cr.move_to(tx, ty);
        set_color(cr, colors.fg);
        pangocairo::functions::show_layout(cr, &text);
        cr.move_to(tx, ty + th);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, &detail);
        boxes.push((Bounds::new(x, y, w, h), target));
        y += h + GAP;
    }
    if let Some(peek) = &content.peek {
        draw_peek(cr, width, y, peek, images, style);
    }
    boxes
}

/// The chosen copy's peek at `top`: its picture, or its first lines.
fn draw_peek(
    cr: &cairo::Context,
    width: f64,
    top: f64,
    peek: &PeekView,
    images: &dyn Fn(&str) -> Option<cairo::ImageSurface>,
    style: &Style<'_>,
) {
    use crate::clipboard::{PEEK_IMAGE_H, PEEK_LINE_H, PEEK_PAD};
    let colors = style.colors;
    let (x, w) = (MARGIN, width - 2.0 * MARGIN);
    let h = crate::clipboard::peek_height(Some(peek)) - crate::clipboard::GAP;
    // Solid, so what's under the card doesn't show through the text.
    rounded_rect(cr, x, top, w, h, [10.0; 4]);
    set_color(cr, colors.bg.with_alpha(1.0));
    let _ = cr.fill_preserve();
    set_color(cr, colors.fg.with_alpha(0.03));
    let _ = cr.fill_preserve();
    set_color(cr, colors.highlight);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    if let Some(image) = peek.image.as_deref().and_then(images) {
        let (iw, ih) = (f64::from(image.width().max(1)), f64::from(image.height().max(1)));
        let k = (PEEK_IMAGE_H / ih).min((w - 2.0 * PEEK_PAD) / iw);
        let _ = cr.save();
        cr.translate(x + (w - iw * k) / 2.0, top + PEEK_PAD + (PEEK_IMAGE_H - ih * k) / 2.0);
        cr.scale(k, k);
        let _ = cr.set_source_surface(&image, 0.0, 0.0);
        cr.source().set_filter(cairo::Filter::Good);
        let _ = cr.paint();
        let _ = cr.restore();
        return;
    }
    let font = if peek.mono { style.fonts.mono(0.78) } else { style.fonts.scaled(0.82, false) };
    let _ = cr.save();
    cr.rectangle(x, top, w, h);
    cr.clip();
    set_color(cr, colors.fg.with_alpha(0.85));
    for (i, line) in peek.lines.iter().enumerate() {
        let layout = layout_on(cr, &font, line, Some(w - 2.0 * PEEK_PAD), false);
        let (_, lh) = layout_size(&layout);
        cr.move_to(x + PEEK_PAD, top + PEEK_PAD + i as f64 * PEEK_LINE_H + (PEEK_LINE_H - lh) / 2.0);
        pangocairo::functions::show_layout(cr, &layout);
    }
    let _ = cr.restore();
}

/// The notification pop-ups under the menubar part, from `top`. Returns their parts' boxes.
fn draw_popups(
    cr: &cairo::Context,
    width: f64,
    top: f64,
    content: &BarContent,
    images: &dyn Fn(&str) -> Option<cairo::ImageSurface>,
    style: &Style<'_>,
) -> Vec<(Bounds, PopupTarget)> {
    let colors = style.colors;
    let (app_font, summary_font, body_font) = popups::popup_fonts(&style.fonts);
    let text_w = popups::text_width(width);
    let hover = content.hover_popup.as_ref();
    let mut boxes = Vec::new();
    cr.rectangle(PAD, top, width - 2.0 * PAD, 1.0);
    set_color(cr, colors.highlight);
    let _ = cr.fill();
    let mut y = top + EDGE;
    for popup in &content.popups {
        let (x, w, h) = (MARGIN, width - 2.0 * MARGIN, f64::from(popup.height));
        let id = popup.id;
        let hovered = hover.and_then(PopupTarget::id) == Some(id);
        rounded_rect(cr, x, y, w, h, [12.0; 4]);
        let lift = if hovered { 0.10 } else { 0.06 };
        set_color(cr, colors.fg.with_alpha(lift));
        let _ = cr.fill();
        if popup.critical {
            rounded_rect(cr, x + 0.75, y + 0.75, w - 1.5, h - 1.5, [11.5; 4]);
            set_color(cr, colors.warning);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
        boxes.push((Bounds::new(x, y, w, h), PopupTarget::Open(id)));

        // The picture, or a bell.
        let (ix, iy) = (x + POP_PAD, y + POP_PAD);
        match popup.image.as_deref().and_then(images) {
            Some(image) => {
                let (iw, ih) = (f64::from(image.width().max(1)), f64::from(image.height().max(1)));
                let k = ICON / iw.max(ih);
                let _ = cr.save();
                rounded_rect(cr, ix, iy, ICON, ICON, [8.0; 4]);
                cr.clip();
                cr.translate(ix + (ICON - iw * k) / 2.0, iy + (ICON - ih * k) / 2.0);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&image, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            }
            None => {
                rounded_rect(cr, ix, iy, ICON, ICON, [ICON / 2.0; 4]);
                set_color(cr, style.palette.get(Role::SecondaryContainer));
                let _ = cr.fill();
                let glyph = popup.glyph.as_deref().unwrap_or("\u{f009a}");
                let layout = layout_on(cr, &style.fonts.icon(Some(f64::from(style.fonts.icon_size()) * 1.2)), glyph, None, false);
                let (gw, gh) = layout_size(&layout);
                cr.move_to(ix + (ICON - gw) / 2.0, iy + (ICON - gh) / 2.0);
                set_color(cr, style.palette.get(Role::OnSecondaryContainer));
                pangocairo::functions::show_layout(cr, &layout);
            }
        }

        // The close button and the gear (on the card under the pointer) on the app line, then
        // the summary and the body.
        let tx = ix + ICON + 10.0;
        let small_icon = style.fonts.icon(Some(f64::from(style.fonts.icon_size()) * 0.9));
        let close = Bounds::new(x + w - POP_PAD - 20.0, y + POP_PAD - 4.0, 22.0, 22.0);
        let gear = Bounds::new(close.x - 26.0, close.y, 22.0, 22.0);
        let mut buttons = vec![(close, "\u{f0156}", PopupTarget::Close(id))];
        if hovered || popup.chooser.is_some() {
            buttons.push((gear, "\u{f0493}", PopupTarget::Gear(id)));
        }
        for (b, glyph, target) in buttons {
            if hover == Some(&target) || (popup.chooser.is_some() && matches!(target, PopupTarget::Gear(_))) {
                rounded_rect(cr, b.x, b.y, b.w, b.h, [11.0; 4]);
                set_color(cr, colors.fg.with_alpha(0.12));
                let _ = cr.fill();
            }
            let glyph = layout_on(cr, &small_icon, glyph, None, false);
            let (gw, gh) = layout_size(&glyph);
            cr.move_to(b.x + (b.w - gw) / 2.0, b.y + (b.h - gh) / 2.0);
            set_color(cr, colors.dim);
            pangocairo::functions::show_layout(cr, &glyph);
            boxes.push((b, target));
        }

        // "Firefox · github.com  5 min", and a pin when it stays.
        let age = layout_on(cr, &app_font, &popup.age, None, false);
        let (age_w, _) = layout_size(&age);
        let pin = popup.stationary.then(|| layout_on(cr, &style.fonts.icon(Some(f64::from(style.fonts.icon_size()) * 0.75)), "\u{f0403}", None, false));
        let pin_w = pin.as_ref().map_or(0.0, |p| layout_size(p).0 + 4.0);
        let app_w = (gear.x - 6.0 - age_w - pin_w - 8.0 - tx).max(20.0);
        let app_text = match &popup.origin {
            Some(origin) => format!("{} · {origin}", popup.app),
            None => popup.app.clone(),
        };
        let app = layout_on(cr, &app_font, &app_text, Some(app_w), false);
        let (aw, ah) = layout_size(&app);
        cr.move_to(tx, y + POP_PAD);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, &app);
        cr.move_to(tx + aw + 8.0, y + POP_PAD);
        pangocairo::functions::show_layout(cr, &age);
        if let Some(pin) = &pin {
            let (_, ph) = layout_size(pin);
            cr.move_to(tx + aw + 8.0 + age_w + 4.0, y + POP_PAD + (ah - ph) / 2.0);
            set_color(cr, style.palette.get(Role::Primary));
            pangocairo::functions::show_layout(cr, pin);
        }
        let mut ty = y + POP_PAD + ah;

        // The gear's choice instead of the text: the four modes, and the rules.
        if let Some((mode, ruled)) = popup.chooser {
            let title = if ruled { format!("A rule decides for {}", popup.app) } else { format!("How {} notifications show", popup.app) };
            let title = layout_on(cr, &body_font, &title, Some(x + w - POP_PAD - tx), false);
            cr.move_to(tx, ty + 2.0);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &title);
            ty += layout_size(&title).1 + 8.0;
            let (pw, ph) = (((x + w - POP_PAD - tx) - 6.0) / 2.0, ACTIONS_H);
            for (i, choice) in NotifyMode::ALL.into_iter().enumerate() {
                let pill = Bounds::new(tx + (i % 2) as f64 * (pw + 6.0), ty + (i / 2) as f64 * (ph + 6.0), pw, ph);
                let target = PopupTarget::SetMode(id, choice);
                rounded_rect(cr, pill.x, pill.y, pill.w, pill.h, [ph / 2.0; 4]);
                set_color(cr, if choice == mode { style.palette.get(Role::SecondaryContainer) } else { colors.fg.with_alpha(0.06) });
                let _ = cr.fill();
                if hover == Some(&target) {
                    rounded_rect(cr, pill.x, pill.y, pill.w, pill.h, [ph / 2.0; 4]);
                    set_color(cr, colors.fg.with_alpha(0.08));
                    let _ = cr.fill();
                }
                let label = layout_on(cr, &app_font, choice.label(), Some(pw - 8.0), false);
                let (lw, lh) = layout_size(&label);
                cr.move_to(pill.x + (pill.w - lw) / 2.0, pill.y + (pill.h - lh) / 2.0);
                set_color(cr, if choice == mode { style.palette.get(Role::OnSecondaryContainer) } else { colors.fg });
                pangocairo::functions::show_layout(cr, &label);
                boxes.push((pill, target));
            }
            let more = layout_on(cr, &app_font, "More…", None, false);
            let (mw, mh) = layout_size(&more);
            let link = Bounds::new(x + w - POP_PAD - mw - 12.0, y + h - POP_PAD - mh - 4.0, mw + 12.0, mh + 4.0);
            if hover == Some(&PopupTarget::Rules(id)) {
                rounded_rect(cr, link.x, link.y, link.w, link.h, [link.h / 2.0; 4]);
                set_color(cr, colors.fg.with_alpha(0.08));
                let _ = cr.fill();
            }
            cr.move_to(link.x + 6.0, link.y + 2.0);
            set_color(cr, colors.accent);
            pangocairo::functions::show_layout(cr, &more);
            boxes.push((link, PopupTarget::Rules(id)));
            y += h + GAP;
            continue;
        }
        if !popup.summary.is_empty() {
            let summary = layout_on(cr, &summary_font, &popup.summary, Some(text_w), false);
            cr.move_to(tx, ty);
            set_color(cr, colors.fg);
            pangocairo::functions::show_layout(cr, &summary);
            ty += layout_size(&summary).1;
        }
        if popup.body_lines > 0 {
            let body = layout_on(cr, &body_font, &popup.body, Some(text_w), true);
            body.set_height(-i32::from(popup.body_lines));
            body.set_ellipsize(pango::EllipsizeMode::End);
            cr.move_to(tx, ty);
            set_color(cr, colors.dim);
            pangocairo::functions::show_layout(cr, &body);
            ty += layout_size(&body).1;
        }
        if let Some(value) = popup.progress {
            draw_bar(cr, tx, ty + popups::PROGRESS_H / 2.0, text_w, 4.0, f64::from(value) / 100.0, colors.highlight, colors.accent);
        }

        // "+2 more from Slack" at the bottom: its app's stack opened out (or, opened out
        // already, the notifications page).
        let more_h = if popup.more > 0 { MORE_IN_H } else { 0.0 };
        if popup.more > 0 {
            let (text, target) = if popup.expanded {
                (format!("+{} more", popup.more), PopupTarget::More)
            } else {
                (format!("+{} more from {}", popup.more, popup.app), PopupTarget::Expand(popup.key.clone()))
            };
            let layout = layout_on(cr, &app_font, &text, Some(text_w), false);
            let (lw, lh) = layout_size(&layout);
            let line = Bounds::new(tx - 6.0, y + h - POP_PAD - MORE_IN_H + 4.0, lw + 12.0, MORE_IN_H - 4.0);
            if hover == Some(&target) {
                rounded_rect(cr, line.x, line.y, line.w, line.h, [line.h / 2.0; 4]);
                set_color(cr, colors.fg.with_alpha(0.08));
                let _ = cr.fill();
            }
            cr.move_to(tx, line.y + (line.h - lh) / 2.0);
            set_color(cr, colors.accent);
            pangocairo::functions::show_layout(cr, &layout);
            boxes.push((line, target));
        }

        // Actions along the bottom (above the stack's line), in as many rows as they need.
        let room = x + w - POP_PAD - tx;
        let layouts: Vec<_> = popup.actions.iter().map(|a| layout_on(cr, &app_font, &a.label, Some(120.0), false)).collect();
        let widths: Vec<f64> = layouts.iter().map(|l| layout_size(l).0 + 20.0).collect();
        let rows = popups::action_rows(&widths, room);
        let mut ay = y + h - POP_PAD - more_h - popups::actions_height(rows.len());
        for row in &rows {
            let mut ax = tx;
            for &i in row {
                let (action, layout) = (&popup.actions[i], &layouts[i]);
                let lh = layout_size(layout).1;
                let bw = widths[i].min(room);
                let target = PopupTarget::Action(id, action.key.clone());
                // Its sender's colours, else the usual ones.
                let resolve = |spec: &str| crate::theme::ColorRef::try_from(spec.to_string()).ok();
                let (fill, ink) = match action.color.as_ref().and_then(|c| resolve(&c.fill).map(|fill| (fill, c))) {
                    Some((fill, c)) => (
                        fill.resolve(style.palette),
                        c.text.as_deref().and_then(resolve).map_or_else(|| crate::theme::ink_on(fill, style.palette), |t| t.resolve(style.palette)),
                    ),
                    None => (style.palette.get(Role::SecondaryContainer), style.palette.get(Role::OnSecondaryContainer)),
                };
                rounded_rect(cr, ax, ay, bw, ACTIONS_H, [ACTIONS_H / 2.0; 4]);
                set_color(cr, fill);
                let _ = cr.fill();
                if hover == Some(&target) {
                    rounded_rect(cr, ax, ay, bw, ACTIONS_H, [ACTIONS_H / 2.0; 4]);
                    set_color(cr, ink.with_alpha(0.1));
                    let _ = cr.fill();
                }
                cr.move_to(ax + 10.0, ay + (ACTIONS_H - lh) / 2.0);
                set_color(cr, ink);
                pangocairo::functions::show_layout(cr, layout);
                boxes.push((Bounds::new(ax, ay, bw, ACTIONS_H), target));
                ax += bw + popups::ACTION_GAP;
            }
            ay += ACTIONS_H + popups::ACTION_GAP;
        }
        y += h + GAP;
    }
    if content.more > 0 {
        let text = format!("+{} more", content.more);
        let layout = layout_on(cr, &app_font, &text, None, false);
        let (lw, lh) = layout_size(&layout);
        let line = Bounds::new(MARGIN, y - GAP + 2.0, width - 2.0 * MARGIN, MORE_H);
        if hover == Some(&PopupTarget::More) {
            rounded_rect(cr, line.x, line.y, line.w, line.h, [line.h / 2.0; 4]);
            set_color(cr, colors.fg.with_alpha(0.08));
            let _ = cr.fill();
        }
        cr.move_to((width - lw) / 2.0, line.y + (line.h - lh) / 2.0);
        set_color(cr, colors.dim);
        pangocairo::functions::show_layout(cr, &layout);
        boxes.push((line, PopupTarget::More));
    }
    boxes
}

/// The toolbar row under the menubar part, starting at `top`. Returns the buttons' boxes.
fn draw_toolbar(cr: &cairo::Context, width: f64, top: f64, content: &BarContent, style: &Style<'_>) -> Vec<(Bounds, String)> {
    let colors = style.colors;
    cr.rectangle(PAD, top, width - 2.0 * PAD, 1.0);
    set_color(cr, colors.highlight);
    let _ = cr.fill();
    let n = content.tools.len() as f64;
    let step = ((width - 2.0 * PAD) / n).min(46.0);
    // Many buttons on a narrow card get a little smaller rather than overlap.
    let size = (step - 4.0).clamp(22.0, 32.0);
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

/// Where one row's widgets go.
#[derive(Debug, PartialEq)]
struct RowLayout {
    /// The lane's widgets that fit.
    kept: std::ops::Range<usize>,
    /// Their x.
    xs: Vec<f64>,
    /// The centred widget's x, if it fits.
    center_x: Option<f64>,
}

/// Lays out a row whose left part ends at `left` (or at `beside`, a flash or a long hint taking
/// more of it):
/// the lane's `widths` right-aligned at `right`, left out from the end while they don't fit
/// beside `left` and from the front while they don't fit beside the flash; the `center` widget
/// keeps its room first and sits in the middle of the space between the left part and the lane.
fn row_layout(left: f64, beside: Option<f64>, right: f64, center: Option<f64>, widths: &[f64]) -> RowLayout {
    let span = |r: &std::ops::Range<usize>| widths[r.clone()].iter().sum::<f64>() + WIDGET_GAP * r.len().saturating_sub(1) as f64;
    let row_left = beside.unwrap_or(left);
    let center = center.filter(|w| right - row_left >= w + 2.0 * CENTER_GAP);
    let reserve = center.map_or(LEFT_GAP, |w| w + 2.0 * CENTER_GAP);
    let mut kept = 0..widths.len();
    while !kept.is_empty() && span(&kept) > right - left - reserve {
        kept.end -= 1;
    }
    // Beside a flash, the ones nearest it go first.
    if beside.is_some() {
        while !kept.is_empty() && span(&kept) > right - row_left - reserve {
            kept.start += 1;
        }
    }
    let start = right - span(&kept);
    let mut xs = Vec::with_capacity(kept.len());
    let mut x = start;
    for i in kept.clone() {
        xs.push(x);
        x += widths[i] + WIDGET_GAP;
    }
    let lane_left = if kept.is_empty() { right } else { start };
    let center_x =
        center.map(|w| ((row_left + lane_left - w) / 2.0).max(row_left + CENTER_GAP).min(lane_left - CENTER_GAP - w));
    RowLayout { kept, xs, center_x }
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
    if view.progress.is_some() || !view.segments.is_empty() {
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
    if view.progress.is_some() || !view.segments.is_empty() {
        let w = bar_width(card_width);
        let fill = view.bar.map_or(colors.accent, |c| c.resolve(style.palette));
        // With segments too, two thinner bars one over the other.
        let (h, cy_bar, cy_segments) = match (view.progress, view.segments.is_empty()) {
            (Some(_), false) => (3.5, cy - 2.5, cy + 2.5),
            _ => (5.0, cy, cy),
        };
        if let Some(percent) = view.progress {
            draw_bar(cr, x, cy_bar, w, h, f64::from(percent) / 100.0, colors.highlight, fill);
        }
        if !view.segments.is_empty() {
            let segments: Vec<(f64, Color)> = view
                .segments
                .iter()
                .map(|&(weight, ink)| {
                    let color = match ink {
                        Ink::Bar => fill,
                        Ink::Track => colors.highlight,
                        Ink::Role(role) => style.palette.get(role),
                        Ink::Strong(role) => crate::theme::extract::strong(style.palette.get(role), style.palette.dark),
                    };
                    (f64::from(weight), color)
                })
                .collect();
            draw_segments(cr, x, cy_segments, w, h, &segments, colors.highlight);
        }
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
    let bar_w = view.progress.map(|_| (max_w - glyph_w - value_w - 6.0).clamp(24.0, FLASH_BAR));
    let mut cx = x;
    if let Some(glyph) = &glyph {
        let (_, gh) = layout_size(glyph);
        cr.move_to(cx, cy - gh / 2.0);
        set_color(cr, style.color(view, colors.accent));
        pangocairo::functions::show_layout(cr, glyph);
        cx += glyph_w;
    }
    if let (Some(percent), Some(w)) = (view.progress, bar_w) {
        let fill = view.bar.map_or(colors.accent, |c| c.resolve(style.palette));
        draw_bar(cr, cx, cy, w, 5.0, f64::from(percent) / 100.0, colors.highlight, fill);
        cx += w + 6.0;
    }
    if let Some(text) = &view.text {
        let layout = layout_on(cr, &style.small_font, text, Some((x + max_w - cx).max(20.0)), false);
        let (tw, th) = layout_size(&layout);
        // A number lines up on the right of the room kept for it, as in the lanes.
        cr.move_to(cx + (value_w - tw).max(0.0), cy - th / 2.0);
        set_color(cr, style.color(view, colors.fg));
        pangocairo::functions::show_layout(cr, &layout);
        cx += tw.max(value_w);
    }
    cx - x
}

/// A small rounded progress bar `h` high, centred on `cy`.
#[allow(clippy::too_many_arguments)]
fn draw_bar(cr: &cairo::Context, x: f64, cy: f64, w: f64, h: f64, fill: f64, track: Color, color: Color) {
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

/// A rounded bar `h` high, centred on `cy`, made of segments each as long as its share of the
/// weights; the track shows when they weigh nothing.
fn draw_segments(cr: &cairo::Context, x: f64, cy: f64, w: f64, h: f64, segments: &[(f64, Color)], track: Color) {
    let total: f64 = segments.iter().map(|(weight, _)| weight.max(0.0)).sum();
    let _ = cr.save();
    rounded_rect(cr, x, cy - h / 2.0, w, h, [h / 2.0; 4]);
    cr.clip();
    set_color(cr, track);
    let _ = cr.paint();
    let mut sx = x;
    for &(weight, color) in segments.iter().filter(|_| total > 0.0) {
        let sw = w * weight.max(0.0) / total;
        cr.rectangle(sx, cy - h / 2.0, sw, h);
        set_color(cr, color);
        let _ = cr.fill();
        sx += sw;
    }
    let _ = cr.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compact_islands_rows_add_up() {
        assert_eq!(compact_extra(false, 0), 0.0, "nothing to show: no room taken");
        assert_eq!(compact_extra(true, 0), COMPACT_BELL_H + 4.0);
        assert_eq!(compact_extra(true, 2), COMPACT_BELL_H + 2.0 * COMPACT_ICON_ROW + 4.0);
        assert_eq!(compact_extra(false, 9), COMPACT_MAX_ICONS as f64 * COMPACT_ICON_ROW + 4.0, "the last row says +N");
    }

    #[test]
    fn the_compact_island_has_boxes_for_the_bell_and_each_icon() {
        let config = crate::config::Config::default();
        let palette = Palette::builtin();
        let colors = crate::theme::resolve(&palette, &config);
        let stationary = |id: u32| StationaryView { id, image: None, initial: Some('M'), critical: id == 2 };
        let content = BarContent {
            clock: Some("10:20".into()),
            workspace: Some(WidgetView { text: Some("~".into()), boxed: true, ..Default::default() }),
            bell: Some(WidgetView::glyph("\u{f116b}").with_text("3")),
            stationary: (1..=6).map(stationary).collect(),
            ..Default::default()
        };
        let base = config.menu.height;
        let height = base + compact_extra(true, 6);
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 48, height as i32).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let none = |_: &str| None;
        let layout = draw_compact(&cr, 1.0, (48.0, height, base), &content, &none, &config.ui, &colors, &palette);
        let widgets: Vec<&str> = layout.widgets.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(widgets, ["workspace", "notifications", "notifications"], "the workspace's box, the bell, and the +N row");
        let ids: Vec<Option<u32>> = layout.popups.iter().map(|(_, t)| t.id()).collect();
        assert_eq!(ids, [Some(1), Some(2), Some(3)], "three icons, then +3");
        let (workspace, _) = &layout.widgets[0];
        assert!(workspace.y >= 0.0 && workspace.y + workspace.h <= base, "the workspace's box with the clock: {workspace:?}, base {base}");
        let boxes = layout.popups.iter().map(|(b, _)| b).chain(layout.widgets[1..].iter().map(|(b, _)| b));
        assert!(boxes.into_iter().all(|b| b.y >= base && b.y + b.h <= height + 0.5), "the rest under the clock, inside the island");
    }

    #[test]
    fn the_workspace_sits_between_the_clock_and_the_lane() {
        // The laptop's card: clock ends at 64, lane ends at 266; cpu 98, weather 42, workspace 21.
        let row = row_layout(64.0, None, 266.0, Some(21.0), &[98.0, 42.0]);
        assert_eq!(row.kept, 0..2);
        assert_eq!(row.xs, vec![116.0, 224.0]);
        let x = row.center_x.unwrap();
        assert_eq!(x - 64.0, 116.0 - (x + 21.0), "centred: {x}");
        // No lane: centred in the whole row.
        let row = row_layout(64.0, None, 266.0, Some(21.0), &[]);
        assert_eq!(row.center_x, Some((64.0 + 266.0 - 21.0) / 2.0));
    }

    #[test]
    fn the_lane_gives_way_from_its_end_and_beside_a_flash_from_its_front() {
        // Too wide: the last one goes, the centred one stays.
        let row = row_layout(64.0, None, 266.0, Some(21.0), &[98.0, 42.0, 60.0]);
        assert_eq!(row.kept, 0..2);
        assert!(row.center_x.is_some());
        // Without a centred widget the lane may come closer.
        let row = row_layout(64.0, None, 266.0, None, &[98.0, 42.0, 20.0]);
        assert_eq!(row.kept, 0..3);
        assert_eq!(row.center_x, None);
        // A flash reaching to 150: the ones nearest it go.
        let row = row_layout(50.0, Some(150.0), 266.0, None, &[30.0, 30.0, 30.0]);
        assert_eq!(row.kept, 1..3);
        assert_eq!(row.xs, vec![196.0, 236.0]);
        // A flash over the whole row: nothing fits.
        let row = row_layout(50.0, Some(252.0), 266.0, Some(21.0), &[30.0]);
        assert!(row.kept.is_empty());
        assert_eq!(row.center_x, None);
    }
}
