//! Application icons from the freedesktop icon themes (the configured theme, what it inherits,
//! then hicolor and /usr/share/pixmaps), loaded and rasterized on a worker thread.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel;

use crate::state::State;

/// Premultiplied ARGB32 (cairo's native format) pixels.
#[derive(Debug, Clone)]
pub struct IconPixels {
    pub size: u32,
    pub data: Vec<u8>,
}

#[derive(Debug)]
enum IconState {
    Pending,
    Ready(cairo::ImageSurface),
    Missing,
}

/// Icons by (name, pixel size); missing ones are requested from the loader thread.
pub struct IconCache {
    icons: HashMap<(String, u32), IconState>,
    requests: Option<mpsc::Sender<(String, u32, String)>>,
    /// Bumped whenever an icon arrives, so whatever shows icons knows to redraw.
    pub generation: u64,
}

impl IconCache {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> IconCache {
        let (results, receiver) = channel::channel::<(String, u32, Option<IconPixels>)>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg((name, size, pixels)) = event {
                state.lebedia.icons.loaded(name, size, pixels);
                state.lebedia.launcher_icons_changed();
                state.lebedia.refresh_panel();
                state.lebedia.queue_redraw_all();
            }
        });
        let (requests, queue) = mpsc::channel::<(String, u32, String)>();
        let spawned = std::thread::Builder::new().name("lebedia-icons".into()).spawn(move || {
            crate::priority::background();
            let mut themes = Themes::default();
            while let Ok((name, size, theme)) = queue.recv() {
                let pixels = themes.find(&name, size, &theme).and_then(|path| rasterize(&path, size));
                if results.send((name, size, pixels)).is_err() {
                    break;
                }
            }
        });
        let ok = inserted.is_ok() && spawned.is_ok();
        if !ok {
            tracing::warn!("no icon loader");
        }
        IconCache { icons: HashMap::new(), requests: ok.then_some(requests), generation: 0 }
    }

    /// The icon if it's loaded; otherwise asks for it and returns `None` for now.
    pub fn get(&mut self, name: &str, size: u32, theme: &str) -> Option<&cairo::ImageSurface> {
        let key = (name.to_string(), size);
        if !self.icons.contains_key(&key) {
            let state = match &self.requests {
                Some(requests) if requests.send((name.to_string(), size, theme.to_string())).is_ok() => IconState::Pending,
                _ => IconState::Missing,
            };
            self.icons.insert(key.clone(), state);
        }
        match self.icons.get(&key) {
            Some(IconState::Ready(surface)) => Some(surface),
            _ => None,
        }
    }

    fn loaded(&mut self, name: String, size: u32, pixels: Option<IconPixels>) {
        let state = pixels
            .and_then(|p| {
                let stride = cairo::Format::ARgb32.stride_for_width(p.size).ok()?;
                cairo::ImageSurface::create_for_data(p.data, cairo::Format::ARgb32, p.size as i32, p.size as i32, stride)
                    .ok()
            })
            .map_or(IconState::Missing, IconState::Ready);
        self.icons.insert((name, size), state);
        self.generation += 1;
    }

    /// Forgets everything (the theme changed).
    pub fn clear(&mut self) {
        self.icons.clear();
        self.generation += 1;
    }
}

#[derive(Debug, Clone)]
struct ThemeDir {
    path: String,
    size: u32,
    min: u32,
    max: u32,
    scalable: bool,
}

#[derive(Debug, Clone, Default)]
struct Theme {
    roots: Vec<PathBuf>,
    inherits: Vec<String>,
    dirs: Vec<ThemeDir>,
}

#[derive(Default)]
struct Themes {
    loaded: HashMap<String, Option<Theme>>,
}

fn icon_bases() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let mut bases = vec![data_home.join("icons"), home.join(".icons")];
    bases.extend(data_dirs.split(':').filter(|d| d.starts_with('/')).map(|d| PathBuf::from(d).join("icons")));
    bases.dedup();
    bases
}

impl Themes {
    fn theme(&mut self, name: &str) -> Option<Theme> {
        if let Some(theme) = self.loaded.get(name) {
            return theme.clone();
        }
        let roots: Vec<PathBuf> = icon_bases().into_iter().map(|b| b.join(name)).filter(|p| p.is_dir()).collect();
        let index = roots.iter().find_map(|r| fs::read_to_string(r.join("index.theme")).ok());
        let theme = index.map(|text| {
            let mut theme = parse_index(&text);
            theme.roots = roots;
            theme
        });
        self.loaded.insert(name.to_string(), theme.clone());
        theme
    }

    /// The best file for `name` at `size` px: the configured theme, what it inherits, hicolor,
    /// then the pixmaps directory.
    fn find(&mut self, name: &str, size: u32, theme: &str) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).is_file().then(|| PathBuf::from(name));
        }
        let mut chain = vec![theme.to_string()];
        let mut i = 0;
        while i < chain.len() && chain.len() < 16 {
            if let Some(t) = self.theme(&chain[i].clone()) {
                for parent in t.inherits {
                    if !chain.contains(&parent) {
                        chain.push(parent);
                    }
                }
            }
            i += 1;
        }
        if !chain.iter().any(|t| t == "hicolor") {
            chain.push("hicolor".into());
        }
        for theme_name in chain {
            let Some(theme) = self.theme(&theme_name) else { continue };
            let mut dirs = theme.dirs.clone();
            dirs.sort_by_key(|d| distance(d, size));
            for dir in &dirs {
                for root in &theme.roots {
                    for ext in ["svg", "png"] {
                        let path = root.join(&dir.path).join(format!("{name}.{ext}"));
                        if path.is_file() {
                            return Some(path);
                        }
                    }
                }
            }
        }
        ["png", "svg"].iter().map(|ext| PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}"))).find(|p| p.is_file())
    }
}

/// How far a theme directory is from the wanted size; bigger is worse, and downscaling beats
/// upscaling.
fn distance(dir: &ThemeDir, size: u32) -> u32 {
    if dir.scalable {
        return if (dir.min..=dir.max).contains(&size) { 0 } else { 1 + dir.min.abs_diff(size).min(dir.max.abs_diff(size)) };
    }
    if dir.size >= size { dir.size - size } else { 1000 + size - dir.size }
}

fn parse_index(text: &str) -> Theme {
    let mut theme = Theme::default();
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name.to_string();
        } else if let Some((key, value)) = line.split_once('=') {
            sections.entry(current.clone()).or_default().insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    let list = |v: Option<&String>| -> Vec<String> {
        v.map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
    };
    let main = sections.get("Icon Theme").cloned().unwrap_or_default();
    theme.inherits = list(main.get("Inherits"));
    let mut names = list(main.get("Directories"));
    names.extend(list(main.get("ScaledDirectories")));
    for name in names {
        let Some(section) = sections.get(&name) else { continue };
        let num = |key: &str| section.get(key).and_then(|v| v.parse::<u32>().ok());
        // Only 1x directories: we rasterize at the exact pixel size ourselves.
        if num("Scale").unwrap_or(1) != 1 {
            continue;
        }
        let Some(size) = num("Size") else { continue };
        let kind = section.get("Type").map(String::as_str).unwrap_or("Threshold");
        let threshold = num("Threshold").unwrap_or(2);
        let (min, max) = match kind {
            "Scalable" => (num("MinSize").unwrap_or(size), num("MaxSize").unwrap_or(size)),
            "Fixed" => (size, size),
            _ => (size.saturating_sub(threshold), size + threshold),
        };
        theme.dirs.push(ThemeDir { path: name, size, min, max, scalable: kind == "Scalable" });
    }
    theme
}

/// Loads a PNG or SVG icon as a square of `size` px, centred, premultiplied ARGB32.
fn rasterize(path: &Path, size: u32) -> Option<IconPixels> {
    let size = size.max(1);
    let is_svg = path.extension().is_some_and(|e| e == "svg" || e == "svgz");
    let rgba: Vec<u8> = if is_svg {
        let data = fs::read(path).ok()?;
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
        let svg = tree.size();
        let s = size as f32 / svg.width().max(svg.height()).max(1e-3);
        let (dx, dy) = ((size as f32 - svg.width() * s) / 2.0, (size as f32 - svg.height() * s) / 2.0);
        let transform = resvg::tiny_skia::Transform::from_row(s, 0.0, 0.0, s, dx, dy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        // tiny-skia pixels are already premultiplied RGBA.
        pixmap.take()
    } else {
        // By content, not extension: `~/.face` has none.
        let image = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?.to_rgba8();
        let (w, h) = image.dimensions();
        let s = size as f64 / f64::from(w.max(h).max(1));
        let (sw, sh) = (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1));
        let scaled = image::imageops::resize(&image, sw, sh, image::imageops::FilterType::CatmullRom);
        let mut canvas = image::RgbaImage::new(size, size);
        image::imageops::overlay(&mut canvas, &scaled, i64::from((size - sw) / 2), i64::from((size - sh) / 2));
        let mut data = canvas.into_raw();
        for px in data.chunks_exact_mut(4) {
            let a = u16::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
        data
    };
    // RGBA to cairo's BGRA (little-endian ARGB32).
    let mut data = rgba;
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(IconPixels { size, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_index_and_distances() {
        let theme = parse_index(
            "[Icon Theme]\nName=T\nInherits=hicolor\nDirectories=apps/16,apps/48,apps/scalable\n\
             [apps/16]\nSize=16\nType=Fixed\n[apps/48]\nSize=48\nType=Fixed\n\
             [apps/scalable]\nSize=64\nMinSize=8\nMaxSize=512\nType=Scalable\n",
        );
        assert_eq!(theme.inherits, vec!["hicolor"]);
        assert_eq!(theme.dirs.len(), 3);
        let mut dirs = theme.dirs.clone();
        dirs.sort_by_key(|d| distance(d, 53));
        assert_eq!(dirs[0].path, "apps/scalable");
        let fixed = &theme.dirs[1];
        assert!(distance(fixed, 40) < distance(&theme.dirs[0], 40), "downscaling 48 beats upscaling 16");
    }

    #[test]
    fn rasterizes_svg_and_png() {
        let dir = std::env::temp_dir().join(format!("lebedia-icons-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let svg = dir.join("a.svg");
        fs::write(&svg, r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#ff0000"/></svg>"##).unwrap();
        let px = rasterize(&svg, 20).unwrap();
        assert_eq!(px.data.len(), 20 * 20 * 4);
        assert_eq!(&px.data[0..4], &[0, 0, 255, 255], "BGRA red");
        let png = dir.join("b.png");
        image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 255, 0, 255])).save(&png).unwrap();
        let px = rasterize(&png, 8).unwrap();
        // 4x2 fits as 8x4, centred vertically: the top row stays transparent.
        assert_eq!(&px.data[0..4], &[0, 0, 0, 0]);
        let mid = (4 * 8 + 4) * 4;
        assert_eq!(&px.data[mid..mid + 4], &[0, 255, 0, 255]);
        fs::remove_dir_all(&dir).ok();
    }
}
