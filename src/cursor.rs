//! Named cursors from the xcursor theme.

use std::collections::HashMap;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::input::pointer::CursorIcon;
use smithay::utils::{Logical, Point, Transform};
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

pub struct CursorManager {
    theme: CursorTheme,
    size: u32,
    /// (icon, integer scale) → buffer and hotspot in buffer pixels.
    cache: HashMap<(CursorIcon, i32), Option<(MemoryRenderBuffer, Point<i32, Logical>)>>,
}

impl CursorManager {
    pub fn new(theme: &str, size: u32) -> Self {
        let theme = if theme.is_empty() {
            std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into())
        } else {
            theme.to_string()
        };
        let size = if size == 0 {
            std::env::var("XCURSOR_SIZE").ok().and_then(|s| s.parse().ok()).unwrap_or(24)
        } else {
            size
        };
        CursorManager { theme: CursorTheme::load(&theme), size, cache: HashMap::new() }
    }

    /// The image for `icon` at an integer buffer scale, and its hotspot in buffer pixels.
    pub fn image(&mut self, icon: CursorIcon, scale: i32) -> Option<(MemoryRenderBuffer, Point<i32, Logical>)> {
        let scale = scale.max(1);
        if let Some(cached) = self.cache.get(&(icon, scale)) {
            return cached.clone();
        }
        let wanted = self.size * scale as u32;
        let image = std::iter::once(icon.name())
            .chain(icon.alt_names().iter().copied())
            .find_map(|name| self.load(name, wanted))
            .or_else(|| self.load("default", wanted))
            .or_else(|| self.load("left_ptr", wanted))
            .unwrap_or_else(|| fallback(wanted));
        let buffer = MemoryRenderBuffer::from_slice(
            &image.pixels_rgba,
            Fourcc::Abgr8888,
            (image.width as i32, image.height as i32),
            scale,
            Transform::Normal,
            None,
        );
        let entry = Some((buffer, Point::from((image.xhot as i32, image.yhot as i32))));
        self.cache.insert((icon, scale), entry.clone());
        entry
    }

    fn load(&self, name: &str, size: u32) -> Option<Image> {
        let path = self.theme.load_icon(name)?;
        let data = std::fs::read(path).ok()?;
        let images = parse_xcursor(&data)?;
        let nearest = images.iter().min_by_key(|img| (img.size as i64 - size as i64).abs())?;
        let (w, h) = (nearest.width, nearest.height);
        // Animated cursors: the first frame is enough.
        images.into_iter().find(|img| img.width == w && img.height == h)
    }
}

/// A plain arrow for systems without a cursor theme.
fn fallback(size: u32) -> Image {
    let size = size.max(16);
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let inside = x <= y && x + y / 2 < size * 3 / 4;
            let edge = inside && (x == 0 || x == y || x + y / 2 + 1 >= size * 3 / 4);
            let i = ((y * size + x) * 4) as usize;
            if inside {
                let v = if edge { 0 } else { 255 };
                pixels[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
    }
    Image {
        size,
        width: size,
        height: size,
        xhot: 0,
        yhot: 0,
        delay: 0,
        pixels_rgba: pixels,
        pixels_argb: Vec::new(),
    }
}
