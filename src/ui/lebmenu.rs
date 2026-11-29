//! lebmenu: the card above the strip with the clock, CPU load, wifi and battery, and for a
//! moment after a change, the volume or brightness in place of the date.

use super::sysinfo::Battery;
use super::{layout_size, rounded_rect, set_color, text_layout};
use crate::config::{Color, UiConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsdKind {
    Volume,
    Mic,
    Brightness,
}

/// A value that changed a moment ago (volume, mic, brightness).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Osd {
    pub kind: OsdKind,
    pub percent: u8,
    pub muted: bool,
}

/// Everything the card shows; equal contents draw the same pixels.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MenuContent {
    pub clock: String,
    pub date: String,
    pub cpu: Option<u8>,
    pub battery: Option<Battery>,
    /// `None` without a wireless interface, 0 when disconnected, else 1..=4 bars.
    pub wifi_bars: Option<u8>,
    pub osd: Option<Osd>,
}

const ICON_CPU: &str = "\u{f4bc}";
const ICON_BOLT: &str = "\u{f140b}";
const WIFI: [&str; 5] = ["\u{f092e}", "\u{f091f}", "\u{f0922}", "\u{f0925}", "\u{f0928}"];
const BATTERY: [&str; 11] = [
    "\u{f008e}", "\u{f007a}", "\u{f007b}", "\u{f007c}", "\u{f007d}", "\u{f007e}", "\u{f007f}", "\u{f0080}",
    "\u{f0081}", "\u{f0082}", "\u{f0079}",
];
const WARNING: Color = Color([0.92, 0.44, 0.57, 1.0]);

fn osd_icon(osd: &Osd) -> &'static str {
    let level = |icons: [&'static str; 3]| match osd.percent {
        0..=33 => icons[0],
        34..=66 => icons[1],
        _ => icons[2],
    };
    match osd.kind {
        OsdKind::Volume if osd.muted => "\u{f0581}",
        OsdKind::Volume => level(["\u{f057f}", "\u{f0580}", "\u{f057e}"]),
        OsdKind::Mic if osd.muted => "\u{f036d}",
        OsdKind::Mic => "\u{f036c}",
        OsdKind::Brightness => level(["\u{f00de}", "\u{f00df}", "\u{f00e0}"]),
    }
}

/// Draws the card into `cr` (physical pixels at `scale`), `width`×`height` logical pixels.
pub fn draw(
    cr: &cairo::Context,
    scale: f64,
    (width, height): (f64, f64),
    content: &MenuContent,
    ui: &UiConfig,
    accent: Color,
) {
    cr.scale(scale, scale);
    rounded_rect(cr, 0.0, 0.0, width, height, [ui.radius; 4]);
    set_color(cr, ui.bg);
    let _ = cr.fill_preserve();
    set_color(cr, ui.highlight);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let pad = 14.0;
    let font = pango::FontDescription::from_string(&ui.font);
    let base = f64::from(font.size()) / f64::from(pango::SCALE);
    let family = font.family().map(|f| f.to_string()).unwrap_or_else(|| "Sans".into());
    let clock_font = format!("{family} Bold {}", (base * 1.8).round());
    let small_font = format!("{family} {}", (base * 0.9).round());

    // Left: the clock over the date (or a value that just changed).
    let clock = text_layout(cr, &clock_font, &content.clock, None);
    let (_, clock_h) = layout_size(&clock);
    let date = text_layout(cr, &small_font, &content.date, Some(width * 0.45));
    let (_, date_h) = layout_size(&date);
    let top = (height - clock_h - date_h) / 2.0;
    cr.move_to(pad, top);
    set_color(cr, ui.fg);
    pangocairo::functions::show_layout(cr, &clock);
    let line2 = top + clock_h;
    match &content.osd {
        Some(osd) => {
            let icon = text_layout(cr, &ui.icon_font, osd_icon(osd), None);
            let (iw, ih) = layout_size(&icon);
            cr.move_to(pad, line2 + (date_h - ih) / 2.0);
            set_color(cr, accent);
            pangocairo::functions::show_layout(cr, &icon);
            let bar_x = pad + iw + 6.0;
            let bar_w = (width * 0.22).clamp(36.0, 90.0);
            let fill = if osd.muted { 0.0 } else { f64::from(osd.percent) / 100.0 };
            draw_bar(cr, bar_x, line2 + date_h / 2.0, bar_w, fill, ui.highlight, accent);
            let value = text_layout(cr, &small_font, &format!("{}%", osd.percent), None);
            let (_, vh) = layout_size(&value);
            cr.move_to(bar_x + bar_w + 6.0, line2 + (date_h - vh) / 2.0);
            set_color(cr, ui.fg);
            pangocairo::functions::show_layout(cr, &value);
        }
        None => {
            cr.move_to(pad, line2);
            set_color(cr, ui.dim);
            pangocairo::functions::show_layout(cr, &date);
        }
    }

    // Right, top row: CPU icon, load bar, percentage.
    let right = width - pad;
    let row1 = height * 0.34;
    let row2 = height * 0.68;
    let mut x = right;
    if let Some(cpu) = content.cpu {
        let text = text_layout(cr, &small_font, "100%", None);
        let (slot_w, _) = layout_size(&text);
        let text = text_layout(cr, &small_font, &format!("{cpu}%"), None);
        let (tw, th) = layout_size(&text);
        x -= slot_w;
        cr.move_to(x + slot_w - tw, row1 - th / 2.0);
        set_color(cr, ui.fg);
        pangocairo::functions::show_layout(cr, &text);
        let bar_w = (width * 0.16).clamp(30.0, 70.0);
        x -= bar_w + 6.0;
        let load = f64::from(cpu) / 100.0;
        let color = if cpu >= 90 { WARNING } else { accent };
        draw_bar(cr, x, row1, bar_w, load, ui.highlight, color);
        let icon = text_layout(cr, &ui.icon_font, ICON_CPU, None);
        let (iw, ih) = layout_size(&icon);
        x -= iw + 5.0;
        cr.move_to(x, row1 - ih / 2.0);
        set_color(cr, ui.dim);
        pangocairo::functions::show_layout(cr, &icon);
    }

    // Right, bottom row: wifi, then battery with its percentage.
    let mut x = right;
    if let Some(battery) = content.battery {
        let low = battery.percent <= 15 && !battery.charging;
        let text = text_layout(cr, &small_font, &format!("{}%", battery.percent), None);
        let (tw, th) = layout_size(&text);
        x -= tw;
        cr.move_to(x, row2 - th / 2.0);
        set_color(cr, if low { WARNING } else { ui.fg });
        pangocairo::functions::show_layout(cr, &text);
        if battery.charging {
            let bolt = text_layout(cr, &ui.icon_font, ICON_BOLT, None);
            let (bw, bh) = layout_size(&bolt);
            x -= bw + 2.0;
            cr.move_to(x, row2 - bh / 2.0);
            set_color(cr, accent);
            pangocairo::functions::show_layout(cr, &bolt);
        }
        let level = (usize::from(battery.percent) + 5) / 10;
        let icon = text_layout(cr, &ui.icon_font, BATTERY[level.min(10)], None);
        let (iw, ih) = layout_size(&icon);
        x -= iw + 3.0;
        cr.move_to(x, row2 - ih / 2.0);
        set_color(cr, if low { WARNING } else { ui.dim });
        pangocairo::functions::show_layout(cr, &icon);
        x -= 10.0;
    }
    if let Some(bars) = content.wifi_bars {
        let icon = text_layout(cr, &ui.icon_font, WIFI[usize::from(bars.min(4))], None);
        let (iw, ih) = layout_size(&icon);
        x -= iw;
        cr.move_to(x, row2 - ih / 2.0);
        set_color(cr, if bars == 0 { ui.dim } else { ui.fg });
        pangocairo::functions::show_layout(cr, &icon);
    }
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

impl crate::state::Lebedia {
    /// Where lebmenu sits on `output`: at the top of its regular workspace's strip column.
    pub fn menu_rect(&self, output: &smithay::output::Output) -> Option<crate::layout::tiling::Rect> {
        if !self.config.menu.enabled {
            return None;
        }
        let ws = self.output_state(output)?.workspace;
        let area = self.workspace_area(ws, output);
        let stage = &self.config.layout.stage;
        let column = (area.size.w * stage.strip_width).round();
        let m = stage.strip_margin;
        Some(smithay::utils::Rectangle::new(
            (area.loc.x + m, area.loc.y + m).into(),
            ((column - 2.0 * m).max(1.0), self.config.menu.height).into(),
        ))
    }

    /// Whether lebmenu is drawn on `output` (nothing covers it).
    pub fn menu_visible(&self, output: &smithay::output::Output) -> bool {
        let Some(os) = self.output_state(output) else { return false };
        let covered = |ws| self.workspace(ws).is_some_and(|w| w.set().fullscreen.or(w.set().maximized).is_some());
        self.menu_rect(output).is_some() && !self.is_locked() && !covered(os.workspace)
    }

    /// What lebmenu shows right now.
    pub fn menu_content(&self) -> MenuContent {
        let now = chrono::Local::now();
        let menu = &self.config.menu;
        let wifi = self.sysinfo.wifi;
        MenuContent {
            clock: now.format(&menu.clock_format).to_string(),
            date: now.format(&menu.date_format).to_string(),
            cpu: self.sysinfo.cpu.map(|c| (c * 100.0).round() as u8),
            battery: self.sysinfo.battery,
            wifi_bars: match wifi {
                super::sysinfo::Wifi::Absent => None,
                other => Some(other.bars()),
            },
            osd: self.osd.map(|(osd, _)| osd),
        }
    }

    /// Redraws lebmenu if the clock moved on or a shown value expired. Returns when to look
    /// again: right after the next minute starts, or when the shown value expires.
    pub fn clock_tick(&mut self) -> std::time::Duration {
        use chrono::Timelike;
        use std::time::{Duration, Instant};
        if self.osd.is_some_and(|(_, until)| Instant::now() >= until) {
            self.osd = None;
        }
        self.refresh_menu();
        if self.is_internally_locked() {
            // The lock screen shows the time too.
            self.queue_redraw_all();
        }

        let now = chrono::Local::now();
        let into_minute =
            Duration::from_secs(u64::from(now.second())) + Duration::from_nanos(u64::from(now.nanosecond() % 1_000_000_000));
        let mut next = Duration::from_secs(60).saturating_sub(into_minute) + Duration::from_millis(20);
        if let Some((_, until)) = self.osd {
            next = next.min(until.saturating_duration_since(Instant::now()) + Duration::from_millis(10));
        }
        next
    }

    /// Queues a redraw where lebmenu shows if its content changed.
    pub fn refresh_menu(&mut self) {
        let content = self.menu_content();
        if self.menu_shown.as_ref() == Some(&content) {
            return;
        }
        self.menu_shown = Some(content);
        let outputs: Vec<_> = self.outputs.iter().map(|o| o.output.clone()).collect();
        for output in outputs {
            if self.menu_visible(&output) {
                self.queue_redraw(&output);
            }
        }
    }
}

/// Starts lebmenu's clock and the status worker.
pub fn start(loop_handle: &smithay::reexports::calloop::LoopHandle<'static, crate::state::State>) {
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    let inserted = loop_handle.insert_source(Timer::immediate(), |_, _, state| {
        TimeoutAction::ToDuration(state.lebedia.clock_tick())
    });
    if let Err(err) = inserted {
        tracing::warn!("no clock timer: {err}");
    }
    super::sysinfo::start_worker(loop_handle);
}
