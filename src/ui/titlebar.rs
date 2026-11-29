//! Tab bars of grouped tiles: rounded top corners that continue the window below, one tab per
//! window with its title, and the active tab highlighted.

use super::{layout_size, rounded_rect, set_color, text_layout};
use crate::config::{Color, UiConfig};
use crate::theme::Colors;

pub struct Tab<'a> {
    pub title: &'a str,
    pub app_id: &'a str,
}

/// Draws a tab bar of `width`×`height` logical pixels into `cr` (physical pixels at `scale`).
pub fn draw(
    cr: &cairo::Context,
    scale: f64,
    (width, height): (f64, f64),
    tabs: &[Tab<'_>],
    active: usize,
    focused: bool,
    radius: f64,
    c: &Colors,
    ui: &UiConfig,
) {
    cr.scale(scale, scale);
    rounded_rect(cr, 0.0, 0.0, width, height, [radius, radius, 0.0, 0.0]);
    set_color(cr, c.titlebar);
    let _ = cr.fill();

    let n = tabs.len().max(1);
    let pad = 3.0;
    let tab_w = (width - pad) / n as f64;
    for (i, tab) in tabs.iter().enumerate() {
        let x = pad + tab_w * i as f64;
        let w = tab_w - pad;
        let is_active = i == active;
        if is_active {
            let highlight = if focused { Color([c.accent.0[0], c.accent.0[1], c.accent.0[2], 0.28]) } else { c.highlight };
            rounded_rect(cr, x, pad, w, height - 2.0 * pad, [radius.min(7.0); 4]);
            set_color(cr, highlight);
            let _ = cr.fill();
        } else if i > 0 && i != active + 1 {
            // A faint separator between two inactive tabs.
            cr.rectangle(x - pad / 2.0 - 0.5, height * 0.3, 1.0, height * 0.4);
            set_color(cr, c.highlight);
            let _ = cr.fill();
        }
        let text = if tab.title.is_empty() { tab.app_id } else { tab.title };
        let layout = text_layout(cr, &ui.font, text, Some(w - 20.0));
        let (tw, th) = layout_size(&layout);
        // Centred when it fits, left-aligned and ellipsized when it doesn't.
        let tx = x + ((w - tw) / 2.0).max(10.0);
        cr.move_to(tx, (height - th) / 2.0);
        set_color(cr, if is_active { c.fg } else { c.dim });
        pangocairo::functions::show_layout(cr, &layout);
    }
}
