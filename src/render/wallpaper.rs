//! The wallpaper (`[background] image`): decoded and scaled to each output's resolution on a
//! worker thread, uploaded once and drawn under everything else. It never changes, so after the
//! first frame it costs no damage.

use std::collections::HashMap;
use std::path::PathBuf;

use image::imageops::{self, FilterType};
use image::{ImageReader, Rgba, RgbaImage};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::ImportMem;
use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel::{self, Sender};
use smithay::utils::{Physical, Point, Size};

use crate::config::WallpaperMode;
use crate::state::{Lebedia, State};
use crate::ui::UiElement;

/// What an output's wallpaper is made from; a change means a reload.
#[derive(Debug, Clone, PartialEq)]
struct Source {
    path: PathBuf,
    mode: WallpaperMode,
    color: [u8; 3],
    size: Size<i32, Physical>,
}

pub struct Loaded {
    output: String,
    source: Source,
    pixels: Result<Vec<u8>, String>,
}

#[derive(Debug)]
enum Stage {
    Loading,
    Decoded(Vec<u8>),
    Ready(GlesTexture),
    Failed,
}

#[derive(Debug)]
struct OutputWallpaper {
    source: Source,
    stage: Stage,
    id: Id,
    commit: CommitCounter,
}

#[derive(Default)]
pub struct Wallpapers {
    sender: Option<Sender<Loaded>>,
    outputs: HashMap<String, OutputWallpaper>,
}

impl Wallpapers {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Wallpapers {
        let (sender, receiver) = channel::channel::<Loaded>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(loaded) = event {
                state.lebedia.wallpaper_loaded(loaded);
            }
        });
        if let Err(err) = inserted {
            tracing::warn!("no wallpaper loader: {err}");
        }
        Wallpapers { sender: Some(sender), outputs: HashMap::new() }
    }
}

impl Lebedia {
    /// The wallpaper of `output` as a render element, starting a load if needed.
    pub fn wallpaper_element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        size: Size<i32, Physical>,
    ) -> Option<UiElement> {
        let name = output.name();
        let Some(path) = self.config.background.image.as_deref().map(expand_home) else {
            self.wallpapers.outputs.remove(&name);
            return None;
        };
        let [r, g, b, _] = self.config.decoration.background.0;
        let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let source = Source {
            path,
            mode: self.config.background.mode,
            color: [to_u8(r), to_u8(g), to_u8(b)],
            size,
        };
        let entry = self.wallpapers.outputs.get(&name);
        if entry.is_none_or(|e| e.source != source) {
            let Some(sender) = self.wallpapers.sender.clone() else { return None };
            self.wallpapers.outputs.insert(
                name.clone(),
                OutputWallpaper {
                    source: source.clone(),
                    stage: Stage::Loading,
                    id: Id::new(),
                    commit: CommitCounter::default(),
                },
            );
            std::thread::spawn(move || {
                let start = std::time::Instant::now();
                let pixels = load(&source).map_err(|err| format!("{err:#}"));
                tracing::debug!("wallpaper for {name} prepared in {:?}", start.elapsed());
                let _ = sender.send(Loaded { output: name, source, pixels });
            });
            return None;
        }
        let entry = self.wallpapers.outputs.get_mut(&name)?;
        if let Stage::Decoded(pixels) = &entry.stage {
            let buffer_size = Size::from((size.w, size.h));
            entry.stage = match renderer.import_memory(pixels, Fourcc::Abgr8888, buffer_size, false) {
                Ok(texture) => {
                    entry.commit.increment();
                    Stage::Ready(texture)
                }
                Err(err) => {
                    tracing::warn!("wallpaper upload failed: {err:?}");
                    Stage::Failed
                }
            };
        }
        match &entry.stage {
            Stage::Ready(texture) => Some(UiElement::from_texture(
                entry.id.clone(),
                entry.commit,
                texture.clone(),
                Point::default(),
                1.0,
                true,
            )),
            _ => None,
        }
    }

    fn wallpaper_loaded(&mut self, loaded: Loaded) {
        let Some(entry) = self.wallpapers.outputs.get_mut(&loaded.output) else { return };
        if entry.source != loaded.source {
            return;
        }
        entry.stage = match loaded.pixels {
            Ok(pixels) => Stage::Decoded(pixels),
            Err(err) => {
                tracing::warn!("wallpaper {}: {err}", loaded.source.path.display());
                Stage::Failed
            }
        };
        if let Some(output) = self.outputs.iter().find(|o| o.output.name() == loaded.output).map(|o| o.output.clone()) {
            self.queue_redraw(&output);
        }
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(path),
    }
}

/// Decodes the image and lays it out on an opaque canvas of the output's size (RGBA bytes).
fn load(source: &Source) -> anyhow::Result<Vec<u8>> {
    let image = ImageReader::open(&source.path)?.with_guessed_format()?.decode()?.to_rgba8();
    let [r, g, b] = source.color;
    let (w, h) = (source.size.w.max(1) as u32, source.size.h.max(1) as u32);
    let mut canvas = RgbaImage::from_pixel(w, h, Rgba([r, g, b, 255]));
    let (iw, ih) = image.dimensions();
    if iw == 0 || ih == 0 {
        return Ok(canvas.into_raw());
    }
    let centred = |cw: u32, ch: u32| ((i64::from(w) - i64::from(cw)) / 2, (i64::from(h) - i64::from(ch)) / 2);
    match source.mode {
        WallpaperMode::Fill => {
            // Crop the source to the output's aspect ratio first, then scale once.
            let (cw, ch) = if u64::from(iw) * u64::from(h) > u64::from(ih) * u64::from(w) {
                ((u64::from(ih) * u64::from(w) / u64::from(h)).max(1) as u32, ih)
            } else {
                (iw, (u64::from(iw) * u64::from(h) / u64::from(w)).max(1) as u32)
            };
            let cropped = imageops::crop_imm(&image, (iw - cw) / 2, (ih - ch) / 2, cw, ch).to_image();
            let scaled = imageops::resize(&cropped, w, h, FilterType::CatmullRom);
            imageops::overlay(&mut canvas, &scaled, 0, 0);
        }
        WallpaperMode::Fit => {
            let s = (f64::from(w) / f64::from(iw)).min(f64::from(h) / f64::from(ih));
            let (sw, sh) = (((f64::from(iw) * s).round() as u32).max(1), ((f64::from(ih) * s).round() as u32).max(1));
            let scaled = imageops::resize(&image, sw, sh, FilterType::CatmullRom);
            let (x, y) = centred(sw, sh);
            imageops::overlay(&mut canvas, &scaled, x, y);
        }
        WallpaperMode::Stretch => {
            let scaled = imageops::resize(&image, w, h, FilterType::CatmullRom);
            imageops::overlay(&mut canvas, &scaled, 0, 0);
        }
        WallpaperMode::Center => {
            let (x, y) = centred(iw, ih);
            imageops::overlay(&mut canvas, &image, x, y);
        }
        WallpaperMode::Tile => {
            for y in (0..h).step_by(ih as usize) {
                for x in (0..w).step_by(iw as usize) {
                    imageops::overlay(&mut canvas, &image, i64::from(x), i64::from(y));
                }
            }
        }
    }
    // Translucent images were blended onto the opaque background colour.
    Ok(canvas.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: PathBuf, mode: WallpaperMode, w: i32, h: i32) -> Source {
        Source { path, mode, color: [10, 20, 30], size: Size::from((w, h)) }
    }

    fn write_test_image(dir: &std::path::Path) -> PathBuf {
        // 40x20: left half red, right half blue.
        let image = RgbaImage::from_fn(40, 20, |x, _| if x < 20 { Rgba([255, 0, 0, 255]) } else { Rgba([0, 0, 255, 255]) });
        let path = dir.join("wall.png");
        image.save(&path).unwrap();
        path
    }

    fn pixel(data: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [data[i], data[i + 1], data[i + 2], data[i + 3]]
    }

    #[test]
    fn fill_crops_to_the_output_aspect() {
        let dir = std::env::temp_dir().join(format!("lebedia-wall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_test_image(&dir);
        // A square output keeps the middle 20x20: half red, half blue, no background.
        let data = load(&source(path.clone(), WallpaperMode::Fill, 10, 10)).unwrap();
        assert_eq!(data.len(), 10 * 10 * 4);
        assert_eq!(pixel(&data, 10, 0, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(&data, 10, 9, 5), [0, 0, 255, 255]);
        // Fit letterboxes with the background colour.
        let data = load(&source(path, WallpaperMode::Fit, 10, 10)).unwrap();
        assert_eq!(pixel(&data, 10, 5, 0), [10, 20, 30, 255]);
        assert_eq!(pixel(&data, 10, 1, 5), [255, 0, 0, 255]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
