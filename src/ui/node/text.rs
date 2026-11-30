//! Fonts and text measurement for node layout.

use std::collections::HashMap;

use super::TextStyle;
use crate::config::UiConfig;

/// The fonts a tree is drawn with, derived from `[ui] font` and `icon_font`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Fonts {
    pub body: String,
    pub title: String,
    pub small: String,
    pub big: String,
    family: String,
    icon_family: String,
    /// Body size in points.
    base: u32,
    icon_base: u32,
}

impl Fonts {
    pub fn new(ui: &UiConfig) -> Fonts {
        let font = pango::FontDescription::from_string(&ui.font);
        let base = (f64::from(font.size()) / f64::from(pango::SCALE)).max(6.0);
        let family = font.family().map(|f| f.to_string()).unwrap_or_else(|| "Sans".into());
        let icon = pango::FontDescription::from_string(&ui.icon_font);
        let icon_base = (f64::from(icon.size()) / f64::from(pango::SCALE)).max(6.0);
        let icon_family = icon.family().map(|f| f.to_string()).unwrap_or_else(|| family.clone());
        let size = |factor: f64| (base * factor).round().max(6.0) as u32;
        Fonts {
            body: format!("{family} {}", size(1.0)),
            title: format!("{family} Bold {}", size(1.15)),
            small: format!("{family} {}", size(0.85)),
            big: format!("{family} Bold {}", size(2.4)),
            family,
            icon_family,
            base: size(1.0),
            icon_base: icon_base.round() as u32,
        }
    }

    pub fn text(&self, style: TextStyle) -> &str {
        match style {
            TextStyle::Body | TextStyle::Dim => &self.body,
            TextStyle::Title => &self.title,
            TextStyle::Small => &self.small,
            TextStyle::Big => &self.big,
        }
    }

    /// The icon font at `size` points (the configured size by default).
    pub fn icon(&self, size: Option<f64>) -> String {
        let size = size.map_or(self.icon_base, |s| s.round().max(6.0) as u32);
        format!("{} {size}", self.icon_family)
    }

    /// The configured icon size in points.
    pub fn icon_size(&self) -> u32 {
        self.icon_base
    }

    /// A monospace font at `factor` times the body size (code and markup).
    pub fn mono(&self, factor: f64) -> String {
        let size = (f64::from(self.base) * factor).round().max(6.0) as u32;
        format!("Monospace {size}")
    }

    /// The body font at `factor` times its size, optionally bold.
    pub fn scaled(&self, factor: f64, bold: bool) -> String {
        let size = (f64::from(self.base) * factor).round().max(6.0) as u32;
        format!("{}{} {size}", self.family, if bold { " Bold" } else { "" })
    }
}

/// Measures text in logical pixels.
pub trait Measure {
    /// Size of `text` in `font`, limited to `max_width` (ellipsized, or wrapped when `wrap`).
    fn text(&mut self, font: &str, text: &str, max_width: Option<f64>, wrap: bool) -> (f64, f64);
}

/// Font, text, width limit (bits) and wrapping.
type MeasureKey = (String, String, Option<u64>, bool);

/// Pango measurement with a cache, so laying a tree out twice costs little.
pub struct PangoMeasure {
    context: pango::Context,
    cache: HashMap<MeasureKey, (f64, f64)>,
}

impl PangoMeasure {
    pub fn new() -> PangoMeasure {
        let font_map = pangocairo::FontMap::default();
        let context = pango::prelude::FontMapExt::create_context(&font_map);
        set_font_options(&context);
        PangoMeasure { context, cache: HashMap::new() }
    }
}

impl Measure for PangoMeasure {
    fn text(&mut self, font: &str, text: &str, max_width: Option<f64>, wrap: bool) -> (f64, f64) {
        let key = (font.to_string(), text.to_string(), max_width.map(f64::to_bits), wrap);
        if let Some(size) = self.cache.get(&key) {
            return *size;
        }
        let layout = pango::Layout::new(&self.context);
        configure(&layout, font, text, max_width, wrap);
        let size = super::super::layout_size(&layout);
        if self.cache.len() > 4096 {
            self.cache.clear();
        }
        self.cache.insert(key, size);
        size
    }
}

fn set_font_options(context: &pango::Context) {
    if let Ok(mut options) = cairo::FontOptions::new() {
        options.set_antialias(cairo::Antialias::Gray);
        options.set_hint_style(cairo::HintStyle::Slight);
        // Unhinted advances scale linearly, so text measured at 1× fits where it's drawn at any scale.
        options.set_hint_metrics(cairo::HintMetrics::Off);
        pangocairo::functions::context_set_font_options(context, Some(&options));
    }
}

/// Sets up `layout` the same way for measuring and drawing.
pub fn configure(layout: &pango::Layout, font: &str, text: &str, max_width: Option<f64>, wrap: bool) {
    layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
    layout.set_text(text);
    if let Some(width) = max_width {
        // Rounded up with half a pixel to spare: text measured to fit exactly must not ellipsize.
        layout.set_width(((width.max(1.0) + 0.5) * f64::from(pango::SCALE)).ceil() as i32);
        if wrap {
            layout.set_wrap(pango::WrapMode::WordChar);
        } else {
            layout.set_ellipsize(pango::EllipsizeMode::End);
            layout.set_single_paragraph_mode(true);
        }
    } else if !wrap {
        layout.set_single_paragraph_mode(true);
    }
}

/// A layout for drawing on `cr`, set up like the measured one.
pub fn layout_on(cr: &cairo::Context, font: &str, text: &str, max_width: Option<f64>, wrap: bool) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    set_font_options(&layout.context());
    layout.context_changed();
    configure(&layout, font, text, max_width, wrap);
    layout
}

/// A stand-in for tests: every character is 7 px wide, every line 14 px high.
#[cfg(test)]
pub struct FixedMeasure;

#[cfg(test)]
impl Measure for FixedMeasure {
    fn text(&mut self, _font: &str, text: &str, max_width: Option<f64>, wrap: bool) -> (f64, f64) {
        let width = text.chars().count() as f64 * 7.0;
        match max_width {
            Some(max) if wrap && width > max => (max, 14.0 * (width / max).ceil()),
            Some(max) => (width.min(max), 14.0),
            None => (width, 14.0),
        }
    }
}
