//! Turns the model into render elements for one output, front to back.

pub mod anim;
pub mod backdrop;
pub mod blur;
pub mod blur_gl;
pub mod clipped;
pub mod freeze;
mod overlay;
mod rail;
pub mod shaders;
pub mod thumbnail;
pub mod wallpaper;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::texture::TextureRenderElement;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::{AsRenderElements, Id, Kind};
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture, Uniform, UniformValue};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::layer_map_for_output;
use smithay::input::pointer::{CursorImageAttributes, CursorImageStatus};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::render_elements;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;

use self::anim::{VisualFrame, frame_of};
use self::clipped::ClippedSurfaceElement;
use self::shaders::Shaders;
use self::thumbnail::{Due, Fill, PlaneParams, ThumbnailElement};
use crate::layout::set::SetId;
use crate::layout::stage::thumbnail_box;
use crate::layout::tilt::Tilt;
use crate::layout::tiling::{Rect, TileId};
use crate::layout::{Placement, SlotView, TitlebarView, Visual};
use crate::config::Color;
use crate::state::Rini;
use crate::ui::{UiBuffer, UiElement};
use crate::wm::{WindowId, WorkspaceId, output_geometry};

render_elements! {
    pub OutputElements<=GlesRenderer>;
    Surface = WaylandSurfaceRenderElement<GlesRenderer>,
    Rescaled = RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
    Solid = SolidColorRenderElement,
    Memory = MemoryRenderBufferRenderElement<GlesRenderer>,
    Shader = PixelShaderElement,
    Thumbnail = ThumbnailElement,
    Clipped = ClippedSurfaceElement,
    Ui = UiElement,
    Blur = blur::BlurElement,
    Backdrop = backdrop::BackdropElement,
    /// A screen held still for a screenshot.
    Frozen = TextureRenderElement<GlesTexture>,
}

/// How much more detailed than a strip slot a preview's offscreen copy is (its mipmaps filter
/// the rest).
const PREVIEW_DETAIL: f64 = 2.0;
/// How many times less often the preview of a window that's live on the stage is refreshed.
const LIVE_PREVIEW_SLOWER: u32 = 3;

/// Render state that outlives a frame: cached border elements (stable ids keep damage
/// tracking precise) and per-output thumbnail refresh timers.
#[derive(Default)]
pub struct Renderables {
    borders: HashMap<WindowId, CachedBorder>,
    thumbnail_timers: HashSet<String>,
    /// The blur behind the strip's empty slot, per set.
    slot_blurs: HashMap<SetId, SlotBlur>,
    /// The blur behind each output's island.
    menu_blurs: HashMap<String, SlotBlur>,
    /// The blur behind the placement indicator.
    placing_blur: Option<SlotBlur>,
    /// The compact rail, per output, and the blur behind the peek.
    rails: HashMap<String, UiBuffer>,
    peek_blur: Option<SlotBlur>,
    /// The hidden rail strip's boards island, per output, and the blur behind it.
    strips: HashMap<String, UiBuffer>,
    strip_blurs: HashMap<String, SlotBlur>,
    /// When the caches were last pruned.
    pruned: Option<Instant>,
    planes: HashMap<PlaneKey, CachedPlane>,
    titlebars: HashMap<TileId, UiBuffer>,
    menus: HashMap<String, UiBuffer>,
    dim_ids: HashMap<String, Id>,
    lock_ids: HashMap<String, Id>,
    /// What's behind a shown special workspace, blurred, per output.
    blurs: HashMap<String, blur::Blur>,
    /// The screen behind Alt+Tab's or Super+Tab's overlay, blurred, per output.
    overlay_blurs: HashMap<String, blur::Blur>,
    overlay_dim: Option<Id>,
    /// The overlay's labels: a window's title, a column's workspace.
    overlay_labels: HashMap<u64, UiBuffer>,
    /// For the blur behind translucent windows, this frame (none when it's off).
    blurring: Option<backdrop::Blurring>,
    /// Where this frame's elements below the overlay layer start (past the end when there's no
    /// such thing: the lock screen), for a screenshot's still picture.
    below_overlay: usize,
}

/// Which of an output's two scene blurs: behind a special workspace, or behind the overlay
/// (which may have the first inside it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlurSlot {
    Special,
    Overlay,
}

/// How dark the screen behind the overlay gets.
const OVERLAY_DIM: f64 = 0.22;

/// Plane-shader elements keep a stable id per key and a commit counter that moves whenever
/// what they draw changes, so damage tracking stays exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PlaneKey {
    Morph(WindowId),
    Preview(WindowId),
    /// A pinned tile in one set's preview (it shows in all of them).
    PinnedPreview(WindowId, SetId),
    /// A window of a pinned board shown in another workspace's rail.
    Ghost(WindowId),
    Plate(SetId),
    Outline(SetId),
    Bar(TileId),
    /// Where the next window opens.
    Placement,
    /// The column behind the peeking rail.
    RailPeek,
    /// Alt+Tab's switcher: a window's picture and its card, the selection and its tint.
    SwitcherWindow(WindowId),
    SwitcherCard(WindowId),
    SwitcherRing,
    SwitcherHighlight,
    /// The window settings view's picture of a window its rule picks.
    InspectWindow(WindowId),
    /// Super+Tab's overview: a window in a board, a board, in a workspace's column (a pinned
    /// board shows in every column), and the selection.
    OverviewWindow(WindowId, WorkspaceId),
    OverviewPlate(SetId, WorkspaceId),
    OverviewRing,
    /// The share picker: a screen's picture (by its place), a window's, a card (by its place),
    /// the selection and its tint.
    ShareScreen(usize),
    ShareWindow(WindowId),
    ShareCard(usize),
    ShareRing,
    ShareHighlight,
}

/// How a blur is cut: its area, the parts of it to show (relative to it), and its corner radii.
type BlurShape = (Rectangle<i32, Physical>, Vec<Rectangle<i32, Physical>>, [f32; 4]);

/// A slot's blur: its element id, and a commit that moves with its shape.
struct SlotBlur {
    id: Id,
    commit: CommitCounter,
    shape: BlurShape,
}

/// The blur's shape behind an island growing out of the screen's edge on `side` (the hidden
/// rail's strip): `area` reaching `fillet` above and below the body, cut to the body and the
/// squares by the edge that the curves are in, the body's corners away from the edge rounded by
/// `radius` (all physical px).
fn edge_blur_shape(
    area: Rectangle<i32, Physical>,
    side: crate::config::RailSide,
    fillet: i32,
    radius: f32,
) -> BlurShape {
    let (w, h) = (area.size.w, area.size.h);
    let f = fillet.min(w).min(h / 2).max(0);
    let x = match side {
        crate::config::RailSide::Left => 0,
        crate::config::RailSide::Right => w - f,
    };
    let mut cut = vec![Rectangle::new((0, f).into(), (w, h - 2 * f).into())];
    if f > 0 {
        cut.push(Rectangle::new((x, 0).into(), (f, f).into()));
        cut.push(Rectangle::new((x, h - f).into(), (f, f).into()));
    }
    let radii = match side {
        crate::config::RailSide::Left => [0.0, radius, radius, 0.0],
        crate::config::RailSide::Right => [radius, 0.0, 0.0, radius],
    };
    (area, cut, radii)
}

struct CachedPlane {
    id: Id,
    commit: CommitCounter,
    signature: [f64; 25],
}



struct CachedBorder {
    element: PixelShaderElement,
    area: Rectangle<i32, Logical>,
    color: [f32; 4],
    params: [f32; 3],
}

impl Rini {
    /// What `output` shows now: the live scene, or the picture it's held still at for a
    /// screenshot.
    pub fn output_elements(&mut self, renderer: &mut GlesRenderer, output: &Output) -> Vec<OutputElements> {
        if let Some(frozen) = self.frozen_elements(renderer, output) {
            return frozen;
        }
        let elements = self.live_output_elements(renderer, output);
        if self.freeze_pending(output) {
            self.take_freeze_frame(renderer, output, &elements);
            if let Some(frozen) = self.frozen_elements(renderer, output) {
                return frozen;
            }
        }
        elements
    }

    fn live_output_elements(&mut self, renderer: &mut GlesRenderer, output: &Output) -> Vec<OutputElements> {
        self.renderables.below_overlay = usize::MAX;
        let scale = output.current_scale().fractional_scale();
        let output_geo = output_geometry(output).to_f64();
        let shaders = Shaders::get(renderer);
        let mut elements = Vec::new();
        let passes = self.config.decoration.window_blur.min(8);
        self.renderables.blurring = match &shaders {
            Some(shaders) if passes > 0 => blur_gl::BlurGl::get(renderer)
                .filter(|gl| gl.blit)
                .map(|gl| backdrop::Blurring { gl, program: shaders.blur_behind.clone(), passes }),
            _ => None,
        };
        let blurring = self.renderables.blurring.clone();

        self.cursor_elements(renderer, output, scale, &mut elements);

        if self.is_internally_locked() {
            self.lock_screen_elements(renderer, output, scale, &mut elements);
            return elements;
        }
        if self.is_locked() {
            let lock = self.output_state(output).and_then(|o| o.lock_surface.clone());
            if let Some(lock) = lock {
                elements.extend(
                    render_elements_from_surface_tree(renderer, lock.wl_surface(), (0, 0), scale, 1.0, Kind::Unspecified)
                        .into_iter()
                        .map(OutputElements::Surface),
                );
            }
            let id = self.renderables.lock_ids.entry(output.name()).or_insert_with(Id::new).clone();
            elements.push(OutputElements::Solid(SolidColorRenderElement::new(
                id,
                Rectangle::from_size(output_geo.size.to_physical_precise_round(scale)),
                CommitCounter::default(),
                [0.0, 0.0, 0.0, 1.0],
                Kind::Unspecified,
            )));
            return elements;
        }

        // The overlay layer (slurp picking a region) goes over the launcher and the hub too.
        layer_elements(renderer, output, Layer::Overlay, scale, blurring.as_ref(), &mut elements);
        self.renderables.below_overlay = elements.len();

        // Alt+Tab's or Super+Tab's overlay, over everything else blurred (and dimmed).
        let size = output_geo.size.to_physical_precise_round(scale);
        let veil = self.overlay_shown_on(output);
        if veil > 0.0 {
            self.overlay_elements(renderer, shaders.as_deref(), output, scale, veil, &mut elements);
            let mut scene = Vec::new();
            self.scene_elements(renderer, output, scale, shaders.as_deref(), blurring.as_ref(), &mut scene);
            // The share picker's picture of this screen: what's under it.
            if matches!(self.overlay.as_ref().map(|o| &o.kind), Some(crate::wm::overlay::OverlayKind::Share { .. })) {
                let refs: Vec<&OutputElements> = scene.iter().collect();
                self.refresh_share_screen(renderer, output, &refs);
            }
            let passes = self.config.decoration.special_blur.clamp(1, 8);
            let dim = (OVERLAY_DIM * veil) as f32;
            let id = self.renderables.overlay_dim.get_or_insert_with(Id::new).clone();
            elements.push(OutputElements::Solid(SolidColorRenderElement::new(
                id,
                Rectangle::from_size(size),
                CommitCounter::default(),
                [0.0, 0.0, 0.0, dim],
                Kind::Unspecified,
            )));
            match self.blurred(BlurSlot::Overlay, renderer, output, &scene, size, scale, passes, veil) {
                Some(blurred) => {
                    elements.push(OutputElements::Blur(blurred));
                    if veil < 1.0 {
                        elements.extend(scene);
                    }
                }
                None => elements.extend(scene),
            }
            return elements;
        }
        self.blurred(BlurSlot::Overlay, renderer, output, &[], size, scale, 0, 0.0);
        self.scene_elements(renderer, output, scale, shaders.as_deref(), blurring.as_ref(), &mut elements);
        elements
    }

    /// Everything under the overlay layer: the launcher and the hub, pinned windows, the top
    /// layer, the menu island, the special workspace, the workspace and what's under it.
    fn scene_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scale: f64,
        shaders: Option<&Shaders>,
        blurring: Option<&backdrop::Blurring>,
        elements: &mut Vec<OutputElements>,
    ) {
        let output_geo = output_geometry(output).to_f64();
        if let Some(launcher) = self.launcher_element(renderer, output, scale) {
            elements.push(OutputElements::Ui(launcher));
        }
        if let Some((panel, flyout)) = self.panel_element(renderer, output, scale) {
            // The window settings view's live pictures go over it.
            self.inspect_elements(renderer, shaders, output, scale, elements);
            elements.push(OutputElements::Ui(panel));
            elements.extend(flyout.map(OutputElements::Ui));
        }
        if let Some(menu) = self.tray_menu_element(renderer, output, scale) {
            elements.push(OutputElements::Ui(menu));
        }
        if let Some(menu) = self.ws_menu_element(renderer, output, scale) {
            elements.push(OutputElements::Ui(menu));
        }

        self.update_thumbnails(renderer, output, scale);

        let Some(os) = self.output_state(output) else { return };
        let regular = os.workspace;
        let special = os.special;
        let special_slide = self.animations.special_slide(output);
        let workspace_slide = self.animations.workspace_slide(output);

        // Pinned windows (picture-in-picture) float above everything but the overlay layer, and
        // stay put while workspaces slide.
        for ws in special.into_iter().chain(std::iter::once(regular)) {
            let pinned = self.workspace(ws).map(|w| w.pinned_floating.clone()).unwrap_or_default();
            for &id in pinned.iter().rev() {
                self.window_elements_at(renderer, shaders, id, output, Point::default(), scale, elements);
            }
        }

        // A fullscreen window covers the top layer and everything below (rinimenu shows over it
        // only for a critical notification).
        let top_ws = special.unwrap_or(regular);
        if let Some(id) = self.workspace(top_ws).and_then(|w| w.set().fullscreen)
            && special_slide.is_none()
            && workspace_slide.is_none()
        {
            if self.menu_visible(output) {
                self.menu_elements(renderer, shaders, output, scale, elements);
            }
            self.window_elements_at(renderer, shaders, id, output, Point::default(), scale, elements);
            return;
        }

        layer_elements(renderer, output, Layer::Top, scale, blurring, elements);

        // The menubar stays above special workspaces: those keep clear of the strip column.
        if self.menu_visible(output) {
            self.menu_elements(renderer, shaders, output, scale, elements);
        }

        if let Some(shaders) = shaders {
            self.placing_elements(shaders, output, scale, elements);
            // A compact or hidden rail expanded by hovering, over the canvas.
            self.peek_elements(shaders, output, scale, elements);
        }
        // A hidden rail's strip on the screen's edge, under the peek it fades into.
        self.strip_elements(renderer, output, scale, elements);

        // The special workspace, possibly sliding in or out, over a dimmed (and blurred) regular
        // workspace.
        let (special_ws, special_progress) = match (special, special_slide) {
            (_, Some(slide)) => (Some(slide.workspace), Some((slide.showing, slide.progress))),
            (Some(ws), None) => (Some(ws), None),
            (None, None) => (None, None),
        };
        // How much the blur shows (it fades with the slide) and how strong it is.
        let mut veil = (0.0, 0);
        if let Some(ws) = special_ws {
            let height = output_geo.size.h;
            let (offset_y, dim_factor) = match special_progress {
                Some((true, p)) => (-height * (1.0 - p), p),
                Some((false, p)) => (height * p, 1.0 - p),
                None => (0.0, 1.0),
            };
            self.workspace_elements(renderer, shaders, ws, output, Point::from((0.0, offset_y)), scale, elements);
            veil = (dim_factor.clamp(0.0, 1.0), self.special_blur(ws));
            let dim = self.special_dim(ws) * dim_factor.clamp(0.0, 1.0) as f32;
            if dim > 0.0 {
                let id = self.renderables.dim_ids.entry(output.name()).or_insert_with(Id::new).clone();
                elements.push(OutputElements::Solid(SolidColorRenderElement::new(
                    id,
                    Rectangle::from_size(output_geo.size.to_physical_precise_round(scale)),
                    CommitCounter::default(),
                    [0.0, 0.0, 0.0, dim],
                    Kind::Unspecified,
                )));
            }
        }

        // What's normally on screen: the regular workspace, the bottom layers, the wallpaper.
        let mut behind = Vec::new();
        match workspace_slide {
            Some(slide) => {
                let width = output_geo.size.w;
                let dir = f64::from(slide.direction);
                let p = slide.progress;
                if let Some(to) = slide.to {
                    self.workspace_elements(renderer, shaders, to, output, Point::from((dir * width * (1.0 - p), 0.0)), scale, &mut behind);
                }
                self.workspace_elements(renderer, shaders, slide.from, output, Point::from((-dir * width * p, 0.0)), scale, &mut behind);
            }
            None => {
                self.workspace_elements(renderer, shaders, regular, output, Point::default(), scale, &mut behind);
            }
        }
        layer_elements(renderer, output, Layer::Bottom, scale, blurring, &mut behind);
        layer_elements(renderer, output, Layer::Background, scale, blurring, &mut behind);
        let size = output_geo.size.to_physical_precise_round(scale);
        if let Some(wallpaper) = self.wallpaper_element(renderer, output, size) {
            behind.push(OutputElements::Ui(wallpaper));
        }

        let (shown, passes) = veil;
        match self.blurred(BlurSlot::Special, renderer, output, &behind, size, scale, passes, shown) {
            Some(blurred) => {
                elements.push(OutputElements::Blur(blurred));
                // Fading in or out over the sharp picture.
                if shown < 1.0 {
                    elements.extend(behind);
                }
            }
            None => elements.extend(behind),
        }
    }

    /// `behind` blurred `passes` times at `shown` opacity, while a special workspace shows;
    /// otherwise the blur is dropped (its textures freed).
    #[allow(clippy::too_many_arguments)]
    fn blurred(
        &mut self,
        slot: BlurSlot,
        renderer: &mut GlesRenderer,
        output: &Output,
        behind: &[OutputElements],
        size: Size<i32, Physical>,
        scale: f64,
        passes: u32,
        shown: f64,
    ) -> Option<blur::BlurElement> {
        let blurs = match slot {
            BlurSlot::Special => &mut self.renderables.blurs,
            BlurSlot::Overlay => &mut self.renderables.overlay_blurs,
        };
        if passes == 0 || shown <= 0.0 {
            if let Some(blur) = blurs.remove(&output.name()) {
                blur.destroy(renderer);
            }
            return None;
        }
        let shaders = Shaders::get(renderer)?;
        let stale = blurs.get(&output.name()).is_none_or(|b| !b.fits(size, passes));
        if stale {
            match blur::Blur::new(renderer, size, scale, passes) {
                Ok(blur) => {
                    if let Some(old) = blurs.insert(output.name(), blur) {
                        old.destroy(renderer);
                    }
                }
                Err(err) => {
                    tracing::warn!("no blur: {err:?}");
                    return None;
                }
            }
        }
        let blur = blurs.get_mut(&output.name())?;
        if let Err(err) = blur.update(renderer, behind) {
            tracing::warn!("blur failed: {err:?}");
            if let Some(blur) = blurs.remove(&output.name()) {
                blur.destroy(renderer);
            }
            return None;
        }
        Some(blur.element(&shaders, shown as f32))
    }

    /// The island on `output`, front to back: its pinned boards (live previews in its band),
    /// the card, and the blur of what's behind it.
    fn menu_elements(&mut self, renderer: &mut GlesRenderer, shaders: Option<&Shaders>, output: &Output, scale: f64, out: &mut Vec<OutputElements>) {
        let Some(rect) = self.menu_card_rect(output) else { return };
        let base = self.config.menu.height;
        let output_loc = output_geometry(output).loc.to_f64();
        let local = Rectangle::new(rect.loc - output_loc, rect.size);
        let geometry: Rectangle<i32, Physical> = local.to_physical_precise_round(scale);
        // The hidden rail strip's clock island grows out of the screen's edge, its curves there
        // reaching above and below the card.
        let strip = self.island_strip(output).then(|| self.rail_side(output));
        let fillet = if strip.is_some() { (crate::wm::rail::STRIP_FILLET * scale).round() as i32 } else { 0 };
        let drawn_geometry: Rectangle<i32, Physical> =
            Rectangle::new((geometry.loc.x, geometry.loc.y - fillet).into(), (geometry.size.w, geometry.size.h + 2 * fillet).into());
        // Its clock and workspace in a little less height than the compact island's.
        let trim = if strip.is_some() { crate::wm::rail::STRIP_TRIM } else { 0.0 };
        let base_compact = crate::rinimenu::menubar::compact_base(self.config.menu.height) - trim;
        // The parts under the menubar as sampled for this frame (the rail goes by the same).
        let motion = self.island_motion(output);
        let (notifs, popups, clips, fold) = (motion.notifs, motion.popups, motion.clips, motion.fold);
        let pinned = self.island_band_now(output);
        if let Some(shaders) = shaders
            && let Some(ws) = self.rail_workspace(output)
        {
            let frames = self.island_pinned_frames(output);
            if !frames.is_empty() {
                self.rail_elements(shaders, ws, output, scale, &frames, out);
            }
        }
        let content = self.bar_content(output);
        // Pop-up pictures: sent along, or icons (which load in the background).
        let mut images: HashMap<String, cairo::ImageSurface> = HashMap::new();
        let px = (crate::rinimenu::popups::ICON * scale).round() as u32;
        let tray_srcs: Vec<String> = content.tray.iter().filter_map(|t| t.image.clone()).collect();
        for src in content
            .popups
            .iter()
            .filter_map(|p| p.image.as_deref())
            .chain(content.clips.iter().filter_map(|c| c.image.as_deref()))
            .chain(content.stationary.iter().filter_map(|s| s.image.as_deref()))
            .chain(tray_srcs.iter().map(String::as_str))
        {
            if let Some(key) = src.strip_prefix("tray:") {
                if let Some(image) = self.tray_image(key) {
                    images.insert(src.to_string(), image);
                }
                continue;
            }
            if let Some(id) = src.strip_prefix("clip:") {
                if let Some(image) = id.parse().ok().and_then(|id: u64| self.clipboard.thumbs.get(&id)) {
                    images.insert(src.to_string(), image.clone());
                }
                continue;
            }
            let image = match src.strip_prefix("notif:") {
                Some(id) => id.parse().ok().and_then(|id: u32| self.notify_popups.images.get(&id)).cloned(),
                None => src
                    .strip_prefix("icon:")
                    .or_else(|| src.strip_prefix("file:"))
                    .and_then(|name| self.icons.get(name, px.max(1), &self.config.ui.icon_theme).cloned()),
            };
            if let Some(image) = image {
                images.insert(src.to_string(), image);
            }
        }
        // The media row's album cover: a file, or a download from the web once it's in the cache.
        if let Some(src) = content.media.as_ref().and_then(|m| m.art.clone()) {
            let art_px = (crate::rinimenu::menubar::MEDIA_ART * scale).round() as u32;
            let path = src
                .strip_prefix("file:")
                .map(str::to_string)
                .or_else(|| src.strip_prefix("url:").and_then(|url| self.art.get(url)).map(|p| p.display().to_string()));
            if let Some(image) = path.and_then(|path| self.icons.get(&path, art_px.max(1), &self.config.ui.icon_theme).cloned()) {
                images.insert(src, image);
            }
        }
        let mut ready: Vec<&String> = images.keys().collect();
        ready.sort();
        let ui = &self.config.ui;
        let (colors, palette) = (&self.theme.colors, &self.theme.palette);
        let compact = self.island_compact(output);
        let key = crate::ui::key_of((
            (geometry.size.w, geometry.size.h, scale.to_bits(), compact, strip.map(crate::config::RailSide::name)),
            [notifs, popups, clips, fold, pinned].map(f64::to_bits),
            &content,
            ready,
            self.theme.generation,
            crate::ui::style_key(ui),
        ));
        let buffer = self.renderables.menus.entry(output.name()).or_default();
        let mut drawn = None;
        let lookup = |src: &str| images.get(src).cloned();
        let card = crate::rinimenu::menubar::Card {
            width: rect.size.w,
            height: rect.size.h,
            base,
            notifs,
            popups,
            clips,
            fold,
            pinned,
            images: &lookup,
        };
        buffer.update(renderer, key, drawn_geometry.size, |cr| {
            drawn = Some(if compact {
                crate::rinimenu::menubar::draw_compact(
                    cr,
                    scale,
                    (rect.size.w, rect.size.h, base_compact),
                    strip.map(|side| (side, f64::from(fillet) / scale)),
                    &content,
                    &lookup,
                    ui,
                    colors,
                    palette,
                )
            } else {
                crate::rinimenu::menubar::draw(cr, scale, &card, &content, ui, colors, palette)
            });
        });
        if let Some(element) = buffer.element(drawn_geometry.loc, 1.0) {
            out.push(OutputElements::Ui(element));
        }
        // What's behind the card shows through it blurred.
        if let Some(blurring) = self.renderables.blurring.clone() {
            let radius = if compact { self.config.ui.radius.min(rect.size.w / 3.0) } else { self.config.ui.radius };
            let r = (radius * scale) as f32;
            let entry = self
                .renderables
                .menu_blurs
                .entry(output.name())
                .or_insert_with(|| SlotBlur { id: Id::new(), commit: CommitCounter::default(), shape: Default::default() });
            let shape = match strip {
                Some(side) => edge_blur_shape(drawn_geometry, side, fillet, r),
                None => (geometry, vec![Rectangle::from_size(geometry.size)], [r; 4]),
            };
            if entry.shape != shape {
                entry.shape = shape;
                entry.commit.increment();
            }
            let (area, radii) = (entry.shape.0, entry.shape.2);
            let element = blurring.area_element(entry.id.clone(), entry.commit, area, entry.shape.1.clone(), radii, 1.0);
            let element = match strip {
                Some(side) => element.with_notch(side == crate::config::RailSide::Left, fillet as f32),
                None => element,
            };
            out.push(OutputElements::Backdrop(element));
        }
        // Clicks go by the widget boxes of what's on screen.
        if let Some(layout) = drawn {
            self.rinimenu.set_layout(&output.name(), rect.loc, layout);
        }
    }

    /// How many blur passes go behind a special workspace (0: none).
    pub fn special_blur(&self, ws: WorkspaceId) -> u32 {
        let blur = match self.workspace(ws).map(|w| &w.kind) {
            Some(crate::wm::WorkspaceKind::Special(name)) => self.config.special(name).blur.unwrap_or(self.config.decoration.special_blur),
            _ => self.config.decoration.special_blur,
        };
        blur.min(8)
    }

    fn special_dim(&self, ws: WorkspaceId) -> f32 {
        match self.workspace(ws).map(|w| &w.kind) {
            Some(crate::wm::WorkspaceKind::Special(name)) => {
                self.config.special(name).dim.unwrap_or(self.config.decoration.dim_special)
            }
            _ => self.config.decoration.dim_special,
        }
    }

    fn cursor_elements(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64, out: &mut Vec<OutputElements>) {
        let pos = self.pointer_location();
        let output_geo = output_geometry(output).to_f64();
        if !output_geo.contains(pos) {
            return;
        }
        self.cursor_elements_at(renderer, pos - output_geo.loc, scale, out);
    }

    /// The cursor, and an icon being dragged, with the hot spot at `local` in the space being
    /// drawn: an output's, or a window's for a capture of it.
    pub(crate) fn cursor_elements_at(
        &mut self,
        renderer: &mut GlesRenderer,
        local: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        if let Some(icon) = &self.dnd_icon {
            let loc = local.to_physical_precise_round(scale);
            out.extend(
                render_elements_from_surface_tree(renderer, icon, loc, scale, 1.0, Kind::Unspecified)
                    .into_iter()
                    .map(OutputElements::Surface),
            );
        }
        // Hidden while a touchscreen is used, until the mouse moves.
        if self.touch.hide_cursor {
            return;
        }
        // A resize or move cursor rini picked goes over the client's.
        let status = match self.cursor_override.or(self.hover_cursor) {
            Some(icon) => CursorImageStatus::Named(icon),
            None => self.cursor_status.clone(),
        };
        match &status {
            CursorImageStatus::Hidden => (),
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<std::sync::Mutex<CursorImageAttributes>>()
                        .map(|a| a.lock().unwrap().hotspot)
                        .unwrap_or_default()
                });
                let loc = (local - hotspot.to_f64()).to_physical_precise_round(scale);
                out.extend(
                    render_elements_from_surface_tree(renderer, surface, loc, scale, 1.0, Kind::Cursor)
                        .into_iter()
                        .map(OutputElements::Surface),
                );
            }
            CursorImageStatus::Named(icon) => {
                let integer_scale = scale.ceil() as i32;
                if let Some((buffer, hotspot)) = self.cursor.image(*icon, integer_scale) {
                    let loc = local.to_physical(scale) - hotspot.to_f64().to_physical(scale / f64::from(integer_scale));
                    if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        loc,
                        &buffer,
                        None,
                        None,
                        None,
                        Kind::Cursor,
                    ) {
                        out.push(OutputElements::Memory(element));
                    }
                }
            }
        }
    }

    /// Elements of one workspace shifted by `offset` (for slides).
    #[allow(clippy::too_many_arguments)]
    fn workspace_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        ws: WorkspaceId,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(workspace) = self.workspace(ws) else { return };
        let set = workspace.set();
        let floating: Vec<WindowId> = set.floating.iter().rev().copied().collect();
        let cover = set.fullscreen.or(set.maximized);
        // Pinned tiles stay beside a maximized window; a fullscreen one covers them.
        let beside_cover: Vec<WindowId> =
            if set.fullscreen.is_none() { workspace.pinned_tiles.iter().map(|p| p.id).collect() } else { Vec::new() };
        // Pinned floating windows are drawn on their own, above everything.
        let placements: Vec<Placement> =
            workspace.placements.iter().filter(|p| !workspace.pinned_floating.contains(&p.id)).copied().collect();
        let slots = workspace.slots.clone();
        let titlebars = workspace.titlebars.clone();
        let current_set = set.id;

        // A swipe between boards: both scroll on the canvas, the bands of pinned tiles and the
        // rail stay put.
        if let Some(slide) = self.animations.board_slide(output).filter(|s| s.workspace == ws) {
            let height = output_geometry(output).size.h as f64;
            let (dir, p) = (f64::from(slide.direction), slide.progress);
            if let Some(to) = slide.to {
                self.board_elements(renderer, shaders, ws, to, output, offset + Point::from((0.0, dir * height * (1.0 - p))), scale, out);
            }
            self.board_elements(renderer, shaders, ws, slide.from, output, offset + Point::from((0.0, -dir * height * p)), scale, out);
            let pinned: Vec<WindowId> = self.workspace(ws).map(|w| w.pinned_tiles.iter().map(|p| p.id).collect()).unwrap_or_default();
            for id in pinned {
                self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
            }
            self.rail(renderer, shaders, ws, output, offset, scale, &slots, out);
            return;
        }

        // Windows morphing between the canvas and their boards in the rail.
        let morphing: HashSet<WindowId> = placements
            .iter()
            .filter(|p| self.animations.is_moving(p.id) && self.animations.window_frame(p.id, frame_of(p)).thumbnail)
            .map(|p| p.id)
            .collect();
        for &id in &floating {
            if cover != Some(id) && (cover.is_some() || !morphing.contains(&id)) {
                self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
            }
        }
        if let Some(id) = cover {
            for &pinned in &beside_cover {
                self.window_elements_at(renderer, shaders, pinned, output, offset, scale, out);
            }
            self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
            return;
        }

        // The rail goes over the morphing windows: the boards keep their pictures, a board's
        // windows leaving the canvas shrink into it from behind, and those of the board coming up
        // grow out from behind it. The morphing windows go over the rest of the canvas.
        self.rail(renderer, shaders, ws, output, offset, scale, &slots, out);
        for &id in floating.iter().filter(|id| morphing.contains(id)) {
            self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
        }
        let tiled: Vec<Placement> = placements.iter().filter(|p| !floating.contains(&p.id)).copied().collect();
        for p in tiled.iter().filter(|p| morphing.contains(&p.id)) {
            match p.visual {
                Visual::Live { .. } => self.window_elements_at(renderer, shaders, p.id, output, offset, scale, out),
                Visual::Strip(_) => {
                    if let Some(shaders) = shaders {
                        let frame = self.animations.window_frame(p.id, frame_of(p));
                        self.morph_element(shaders, p.id, frame, output, offset, scale, out);
                    }
                }
                Visual::Hidden => (),
            }
        }
        for titlebar in titlebars.iter().filter(|t| t.set == current_set) {
            self.titlebar_elements(renderer, titlebar, output, offset, scale, out);
        }
        for p in tiled.iter().filter(|p| p.is_live() && !morphing.contains(&p.id)) {
            self.window_elements_at(renderer, shaders, p.id, output, offset, scale, out);
        }
    }

    /// A board's windows where its tiling (and floating) puts them on the canvas, moved by
    /// `offset`, drawn live whether it's the one up or not (a swipe between boards).
    #[allow(clippy::too_many_arguments)]
    fn board_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        ws: WorkspaceId,
        board: SetId,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(workspace) = self.workspace(ws) else { return };
        let area = workspace.tiling_area;
        // A pinned board swiped to may live in another workspace still: laid out here, its
        // floating windows left out (they're placed for where it lives).
        let (set, own) = match workspace.strip.sets.iter().find(|s| s.id == board) {
            Some(set) => (set, true),
            None => match self.find_set(board) {
                Some((_, set)) => (set, false),
                None => return,
            },
        };
        let mut windows: Vec<(WindowId, Rect)> = if own {
            set.floating.iter().rev().filter_map(|id| Some((*id, self.window(*id)?.float_rect?.to_f64()))).collect()
        } else {
            Vec::new()
        };
        match (set.fullscreen, set.maximized) {
            (Some(id), _) => windows.push((id, output_geometry(output).to_f64())),
            (None, Some(id)) => windows.push((id, area)),
            (None, None) => windows.extend(
                set.tiling
                    .arrange(area, self.config.layout.gaps_in)
                    .into_iter()
                    .filter_map(|(tile, rect)| Some((set.tile(tile)?.active_window()?, rect))),
            ),
        }
        for (id, rect) in windows {
            self.window_elements_in(renderer, shaders, id, output, Rectangle::new(rect.loc + offset, rect.size), scale, out);
        }
    }

    /// The rail: full, it shows each board's windows over a plate; compact, an icon per board.
    #[allow(clippy::too_many_arguments)]
    fn rail(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        ws: WorkspaceId,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        slots: &[SlotView],
        out: &mut Vec<OutputElements>,
    ) {
        let Some(shaders) = shaders else { return };
        match self.rail_mode(output) {
            crate::config::RailMode::Full => {
                // With the island there, the pinned boards are drawn in it.
                let island = self.config.menu.enabled;
                let frames: Vec<(SlotView, VisualFrame)> = slots
                    .iter()
                    .filter(|slot| !(island && slot.pinned))
                    .map(|slot| {
                        let target = VisualFrame { rect: slot.slot, tilt: slot.tilt, thumbnail: true };
                        let frame = self.animations.slot_frame(slot.set, target);
                        (slot.clone(), VisualFrame { rect: Rectangle::new(frame.rect.loc + offset, frame.rect.size), ..frame })
                    })
                    .collect();
                self.rail_elements(shaders, ws, output, scale, &frames, out);
            }
            crate::config::RailMode::Compact => self.compact_rail_elements(renderer, ws, output, offset, scale, out),
            crate::config::RailMode::Hidden => (),
        }
    }

    /// The rail's slots at `frames` (global logical, possibly tilted): each board's windows over a
    /// plate, the current one outlined, the empty one see-through with a "+".
    #[allow(clippy::too_many_arguments)]
    fn rail_elements(
        &mut self,
        shaders: &Shaders,
        ws: WorkspaceId,
        output: &Output,
        scale: f64,
        frames: &[(SlotView, VisualFrame)],
        out: &mut Vec<OutputElements>,
    ) {
        let Some(workspace) = self.workspace(ws) else { return };
        let placements: Vec<Placement> =
            workspace.placements.iter().filter(|p| !workspace.pinned_floating.contains(&p.id)).copied().collect();
        let titlebars = workspace.titlebars.clone();
        let stage = workspace.stage;
        let pinned_previews: Vec<(WindowId, Rect)> = workspace
            .pinned_tiles
            .iter()
            .filter_map(|pin| workspace.placement(pin.id).map(|p| (pin.id, p.rect)))
            .collect();
        let ghosts = workspace.ghosts.clone();
        let output_loc = output_geometry(output).loc.to_f64();
        let deco = &self.config.decoration;
        let stage_cfg = &self.config.layout.stage;
        let focal = stage_cfg.perspective;
        for (slot, frame) in frames {
            let rect = frame.rect;
            // The empty board as a bar fills its slot; a board keeps the canvas's shape.
            let plane = if slot.bar { rect } else { thumbnail_box(rect, frame.tilt, stage.size) };
            let preview_radius = (deco.corner_radius * plane.size.w / stage.size.w.max(1.0)).max(1.5);
            let plate = PlaneParams {
                plane,
                tilt: frame.tilt,
                focal,
                sub: Rectangle::from_size((1.0, 1.0).into()),
                radius: stage_cfg.thumb_rounding,
                border_width: 0.0,
                border_color: [0.0; 4],
                alpha: 1.0,
            };
            // The current board's outline goes over its preview; pinned boards have theirs too.
            if (slot.current || slot.pinned) && !slot.empty {
                let colors = &self.theme.colors;
                let (width, color) = match (slot.current, slot.pinned) {
                    (true, true) => (deco.border_width.max(1.5), colors.pinned),
                    (true, false) => (deco.border_width.max(1.5), colors.accent),
                    _ => (1.5, colors.pinned_inactive),
                };
                let outline = PlaneParams { border_width: width, border_color: color.premultiplied(), ..plate };
                out.push(OutputElements::Thumbnail(plane_element(
                    &mut self.renderables,
                    shaders,
                    PlaneKey::Outline(slot.set),
                    Fill::Plate { color: [0.0; 4], plus: false },
                    &outline,
                    output_loc,
                    scale,
                )));
            }
            // Its windows: from this workspace's placements, or a ghost's from where it lives.
            let previews: Vec<(WindowId, Rect)> = match slot.ghost {
                Some(_) => ghosts.iter().find(|g| g.set == slot.set).map(|g| g.previews.iter().rev().copied().collect()).unwrap_or_default(),
                None => placements
                    .iter()
                    .rev()
                    .filter_map(|p| p.strip().filter(|view| view.set == slot.set).map(|view| (p.id, view.sub)))
                    .collect(),
            };
            for (id, sub) in previews {
                let Some(mapped) = self.windows.iter().find(|w| w.id == id) else { continue };
                let Some(thumbnail) = &mapped.thumbnail else { continue };
                let params = PlaneParams {
                    plane,
                    tilt: frame.tilt,
                    focal,
                    sub,
                    radius: preview_radius,
                    border_width: 0.0,
                    border_color: [0.0; 4],
                    alpha: self.animations.open_progress(id) as f32,
                };
                // A ghost's previews have their own keys: the window may show on another output.
                let key = if slot.ghost.is_some() { PlaneKey::Ghost(id) } else { PlaneKey::Preview(id) };
                out.push(OutputElements::Thumbnail(plane_element(
                    &mut self.renderables,
                    shaders,
                    key,
                    Fill::Texture(thumbnail),
                    &params,
                    output_loc,
                    scale,
                )));
            }
            if !slot.empty {
                for &(id, rect) in &pinned_previews {
                    let Some(thumbnail) = self.windows.iter().find(|w| w.id == id).and_then(|w| w.thumbnail.as_ref())
                    else {
                        continue;
                    };
                    let params = PlaneParams { sub: normalized(rect, stage), radius: preview_radius, ..plate };
                    out.push(OutputElements::Thumbnail(plane_element(
                        &mut self.renderables,
                        shaders,
                        PlaneKey::PinnedPreview(id, slot.set),
                        Fill::Texture(thumbnail),
                        &params,
                        output_loc,
                        scale,
                    )));
                }
            }
            // Tab bars show up as bands in the preview.
            for titlebar in titlebars.iter().filter(|t| t.set == slot.set) {
                let sub = normalized(titlebar.rect, stage);
                let params = PlaneParams { sub, radius: preview_radius.min(2.0), ..plate };
                out.push(OutputElements::Thumbnail(plane_element(
                    &mut self.renderables,
                    shaders,
                    PlaneKey::Bar(titlebar.tile),
                    Fill::Plate { color: self.theme.colors.titlebar.premultiplied(), plus: false },
                    &params,
                    output_loc,
                    scale,
                )));
            }
            let (border_width, border_color) = match (slot.empty, slot.current) {
                (true, true) => (deco.border_width.max(1.5), self.theme.colors.accent.premultiplied()),
                (true, false) => (1.5, self.theme.colors.inactive.premultiplied()),
                (false, _) => (0.0, [0.0; 4]),
            };
            // The panel colour keeps plates visible over bright wallpapers.
            let bg = self.theme.colors.bg.0;
            let fill = Color([bg[0], bg[1], bg[2], bg[3] * if slot.empty { 0.55 } else { 0.8 }]).premultiplied();
            let params = PlaneParams { border_width, border_color, ..plate };
            out.push(OutputElements::Thumbnail(plane_element(
                &mut self.renderables,
                shaders,
                PlaneKey::Plate(slot.set),
                Fill::Plate { color: fill, plus: slot.empty },
                &params,
                output_loc,
                scale,
            )));
            // The empty slot's plate is see-through: what's behind it shows blurred.
            if slot.empty
                && let Some(blurring) = self.renderables.blurring.clone()
            {
                let (area, cut) = slot_blur_shape(plane, frame.tilt, focal, output_loc, scale);
                let radii = [(stage_cfg.thumb_rounding * scale) as f32; 4];
                let entry = self
                    .renderables
                    .slot_blurs
                    .entry(slot.set)
                    .or_insert_with(|| SlotBlur { id: Id::new(), commit: CommitCounter::default(), shape: Default::default() });
                let shape = (area, cut, radii);
                if entry.shape != shape {
                    entry.shape = shape;
                    entry.commit.increment();
                }
                let element = blurring.area_element(entry.id.clone(), entry.commit, area, entry.shape.1.clone(), radii, 1.0);
                out.push(OutputElements::Backdrop(element));
            }
        }
    }

    /// The placement indicator: the accent colour over a blur of what's behind, where the next
    /// window opens.
    fn placing_elements(&mut self, shaders: &Shaders, output: &Output, scale: f64, out: &mut Vec<OutputElements>) {
        let Some((rect, alpha)) = self.placing_frame(output) else { return };
        let output_loc = output_geometry(output).loc.to_f64();
        let deco = &self.config.decoration;
        let radius = deco.corner_radius;
        let blurring = self.renderables.blurring.clone();
        let accent = self.theme.colors.accent;
        // Without the blur, a stronger tint keeps it readable.
        let tint = if blurring.is_some() { 0.22 } else { 0.4 };
        let params = PlaneParams {
            plane: rect,
            tilt: 0.0,
            focal: self.config.layout.stage.perspective,
            sub: Rectangle::from_size((1.0, 1.0).into()),
            radius,
            border_width: deco.border_width.max(1.5),
            border_color: accent.premultiplied(),
            alpha: alpha as f32,
        };
        out.push(OutputElements::Thumbnail(plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::Placement,
            Fill::Plate { color: accent.with_alpha(tint).premultiplied(), plus: false },
            &params,
            output_loc,
            scale,
        )));
        if let Some(blurring) = blurring {
            let area: Rectangle<i32, Physical> = Rectangle::new(
                (rect.loc - output_loc).to_physical_precise_round(scale),
                rect.size.to_physical_precise_round(scale),
            );
            let radii = [(radius * scale) as f32; 4];
            let shape = (area, vec![Rectangle::from_size(area.size)], radii);
            let entry = self.renderables.placing_blur.get_or_insert_with(|| SlotBlur {
                id: Id::new(),
                commit: CommitCounter::default(),
                shape: Default::default(),
            });
            if entry.shape != shape {
                entry.shape = shape;
                entry.commit.increment();
            }
            let element = blurring.area_element(entry.id.clone(), entry.commit, area, entry.shape.1.clone(), radii, alpha as f32);
            out.push(OutputElements::Backdrop(element));
        }
    }

    /// The tab bar of a grouped tile.
    #[allow(clippy::too_many_arguments)]
    fn titlebar_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        titlebar: &TitlebarView,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let output_loc = output_geometry(output).loc.to_f64();
        let rect = Rectangle::new(titlebar.rect.loc + offset - output_loc, titlebar.rect.size);
        let geometry: Rectangle<i32, Physical> = rect.to_physical_precise_round(scale);
        let focused = self.focused_window().is_some_and(|f| titlebar.tabs.contains(&f));
        let tabs: Vec<(String, String)> = titlebar
            .tabs
            .iter()
            .filter_map(|id| self.window(*id))
            .map(|w| (w.title.clone(), w.app_id.clone()))
            .collect();
        let radius = self.config.decoration.corner_radius;
        let colors = &self.theme.colors;
        let ui = &self.config.ui;
        let key = crate::ui::key_of((
            geometry.size.w,
            geometry.size.h,
            scale.to_bits(),
            &tabs,
            titlebar.active,
            focused,
            radius.to_bits(),
            self.theme.generation,
            crate::ui::style_key(ui),
        ));
        let buffer = self.renderables.titlebars.entry(titlebar.tile).or_default();
        buffer.update(renderer, key, geometry.size, |cr| {
            let tabs: Vec<crate::ui::titlebar::Tab<'_>> = tabs
                .iter()
                .map(|(title, app_id)| crate::ui::titlebar::Tab { title, app_id })
                .collect();
            crate::ui::titlebar::draw(
                cr,
                scale,
                (rect.size.w, rect.size.h),
                &tabs,
                titlebar.active,
                focused,
                radius,
                colors,
                ui,
            );
        });
        if let Some(element) = buffer.element(geometry.loc, 1.0) {
            out.push(OutputElements::Ui(element));
        }
    }

    /// A window drawn live at its placement (or its animated frame), with its border.
    #[allow(clippy::too_many_arguments)]
    fn window_elements_at(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        id: WindowId,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(placement) = self.placement(id).copied() else { return };
        let target = frame_of(&placement);
        let frame = self.animations.window_frame(id, target);
        if frame.thumbnail {
            // Morphing between strip and stage: draw the snapshot, it scales cleanly.
            if let Some(shaders) = shaders
                && self.window(id).is_some_and(|w| w.thumbnail.is_some())
            {
                self.morph_element(shaders, id, frame, output, offset, scale, out);
                return;
            }
        }
        // Position animates; size jumps to whatever the client draws.
        let rect = Rectangle::new(frame.rect.loc + offset, placement.rect.size);
        self.window_elements_in(renderer, shaders, id, output, rect, scale, out);
    }

    /// A window drawn live in `rect` (global logical), with its border.
    #[allow(clippy::too_many_arguments)]
    fn window_elements_in(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        id: WindowId,
        output: &Output,
        rect: Rectangle<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let output_loc = output_geometry(output).loc.to_f64();
        let Some(mapped) = self.window(id) else { return };
        let fullscreen = mapped.fullscreen;
        let open = self.animations.open_progress(id);
        // A floating window not focused may be see-through (its border and blur too).
        let see = self.see_through(id);
        let alpha = open as f32 * see;
        let window_geo = mapped.window.geometry();
        let geo_loc = window_geo.loc.to_f64();
        let loc: Point<i32, Physical> = (rect.loc - output_loc - geo_loc).to_physical_precise_round(scale);
        let radius = self.config.decoration.corner_radius;
        // Under a tab bar only the bottom corners are rounded.
        let under_bar = self
            .workspace(mapped.workspace)
            .is_some_and(|w| w.titlebars.iter().any(|t| t.tabs.get(t.active) == Some(&id)));
        // Rounded with a border or without (a borderless console still has round corners); a
        // window alone on the canvas, out to the screen's edges, is neither.
        let solo = self.workspace(mapped.workspace).is_some_and(|w| w.solo == Some(id));
        let rounded = radius > 0.0 && !solo;
        let radii = match (rounded, under_bar) {
            (false, _) => [0.0; 4],
            (true, true) => [0.0, 0.0, radius, radius],
            (true, false) => [radius; 4],
        };
        // An app that won't get as small as its tile (a minimum size) is cut off at the tile's
        // edge, where its border is, rather than drawn over its neighbour.
        let geo_size = window_geo.size.to_f64();
        let shown_size: Size<f64, Logical> = (geo_size.w.min(rect.size.w.round()), geo_size.h.min(rect.size.h.round())).into();
        let overflows = shown_size != geo_size && !mapped.floating;
        let shown_size = if overflows { shown_size } else { geo_size };
        let clip = open >= 1.0 && !fullscreen && (rounded || overflows);
        if clip && let Some(shaders) = shaders && let Some(surface) = mapped.window.wl_surface() {
            // Popups go on top, unclipped.
            for (popup, popup_offset) in smithay::desktop::PopupManager::popups_for_surface(&surface) {
                let offset = (window_geo.loc + popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
                out.extend(
                    render_elements_from_surface_tree(renderer, popup.wl_surface(), loc + offset, scale, alpha, Kind::Unspecified)
                        .into_iter()
                        .map(OutputElements::Surface),
                );
            }
            let geometry: Rectangle<i32, Physical> =
                Rectangle::new(rect.loc - output_loc, shown_size).to_physical_precise_round(scale);
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(renderer, &surface, loc, scale, alpha, Kind::Unspecified);
            for element in surfaces {
                if ClippedSurfaceElement::needs_clipping(&element, geometry, radii, scale) {
                    out.push(OutputElements::Clipped(ClippedSurfaceElement::new(
                        element,
                        shaders.clipped_surface.clone(),
                        geometry,
                        radii,
                        scale,
                    )));
                } else {
                    out.push(OutputElements::Surface(element));
                }
            }
        } else {
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                mapped.window.render_elements(renderer, loc, Scale::from(scale), alpha);
            self.push_window_surfaces(surfaces, open, rect, output_loc, scale, out);
        }
        let mapped = self.window(id).unwrap();
        let border = mapped.border && !fullscreen && !solo && self.config.decoration.border_width > 0.0;
        if border && let Some(shaders) = shaders {
            let active = self.focused_window() == Some(id);
            let colors = &self.theme.colors;
            // Pinned windows (and those of pinned boards) have borders of their own.
            let color = match (active, self.window_pinned(id)) {
                (true, true) => colors.pinned,
                (false, true) => colors.pinned_inactive,
                (true, false) => colors.accent,
                (false, false) => colors.inactive,
            };
            let width = self.config.decoration.border_width;
            // A tab bar above the window is part of it.
            let bar = self
                .workspace(mapped.workspace)
                .and_then(|w| w.titlebars.iter().find(|t| t.tabs.get(t.active) == Some(&id)))
                .map_or(0.0, |t| t.rect.size.h);
            let framed = Rectangle::new((rect.loc.x, rect.loc.y - bar).into(), (rect.size.w, rect.size.h + bar).into());
            let area = Rectangle::new(framed.loc - output_loc, framed.size).to_i32_round::<i32>();
            let w = width.ceil() as i32;
            let area = Rectangle::new(area.loc - Point::from((w, w)), area.size + Size::from((2 * w, 2 * w)));
            let color = color.premultiplied().map(|c| c * see);
            let element = self.border_element(shaders, id, area, color, radius + width, width, scale);
            out.push(OutputElements::Shader(element));
        }
        // A translucent window that asked for it gets what's behind it blurred, right behind it
        // (a fullscreen one has nothing behind).
        if !fullscreen
            && let Some(blurring) = self.renderables.blurring.clone()
            && let Some(surface) = self.window(id).and_then(|w| w.window.wl_surface().map(|s| s.into_owned()))
        {
            let zoom = (open < 1.0).then(|| {
                let center: Point<i32, Physical> =
                    (rect.loc - output_loc + rect.size.downscale(2.0).to_point()).to_physical_precise_round(scale);
                (center, 0.9 + 0.1 * open)
            });
            let placed = backdrop::Placed {
                surface_loc: loc,
                area: Rectangle::new(rect.loc - output_loc, shown_size).to_physical_precise_round(scale),
                // Rounded like the window (not while it opens: it isn't clipped then).
                radii: if clip { radii.map(|r| (r * scale) as f32) } else { [0.0; 4] },
                zoom,
                alpha,
            };
            if let Some(element) = blurring.element(&surface, &placed, scale) {
                out.push(OutputElements::Backdrop(element));
            }
        }
    }

    fn push_window_surfaces(
        &self,
        surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
        open: f64,
        rect: Rectangle<f64, Logical>,
        output_loc: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        if open < 1.0 {
            let center: Point<i32, Physical> =
                (rect.loc - output_loc + rect.size.downscale(2.0).to_point()).to_physical_precise_round(scale);
            let s = 0.9 + 0.1 * open;
            out.extend(
                surfaces
                    .into_iter()
                    .map(|e| OutputElements::Rescaled(RescaleRenderElement::from_element(e, center, s))),
            );
        } else {
            out.extend(surfaces.into_iter().map(OutputElements::Surface));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn border_element(
        &mut self,
        shaders: &Shaders,
        id: WindowId,
        area: Rectangle<i32, Logical>,
        color: [f32; 4],
        radius: f64,
        thickness: f64,
        scale: f64,
    ) -> PixelShaderElement {
        let params = [radius as f32, thickness as f32, scale as f32];
        let uniforms = || {
            vec![
                Uniform::new("color", UniformValue::_4f(color[0], color[1], color[2], color[3])),
                Uniform::new("radius", UniformValue::_1f(params[0])),
                Uniform::new("thickness", UniformValue::_1f(params[1])),
                Uniform::new("scale", UniformValue::_1f(params[2])),
            ]
        };
        let cached = self.renderables.borders.entry(id).or_insert_with(|| CachedBorder {
            element: PixelShaderElement::new(shaders.border.clone(), area, None, 1.0, uniforms(), Kind::Unspecified),
            area,
            color,
            params,
        });
        if cached.area != area {
            cached.element.resize(area, None);
            cached.area = area;
        }
        if cached.color != color || cached.params != params {
            cached.element.update_uniforms(uniforms());
            cached.color = color;
            cached.params = params;
        }
        cached.element.clone()
    }

    /// A window drawn from its offscreen copy at an animated frame (strip↔stage morphs).
    #[allow(clippy::too_many_arguments)]
    fn morph_element(
        &mut self,
        shaders: &Shaders,
        id: WindowId,
        frame: VisualFrame,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let alpha = self.animations.open_progress(id) as f32;
        let corner = self.config.decoration.corner_radius;
        let focal = self.config.layout.stage.perspective;
        let Some(mapped) = self.windows.iter().find(|w| w.id == id) else { return };
        let Some(thumbnail) = &mapped.thumbnail else { return };
        let width = f64::from(mapped.window.geometry().size.w).max(1.0);
        let params = PlaneParams {
            plane: Rectangle::new(frame.rect.loc + offset, frame.rect.size),
            tilt: frame.tilt,
            focal,
            sub: Rectangle::from_size((1.0, 1.0).into()),
            radius: (corner * frame.rect.size.w / width).max(1.5),
            border_width: 0.0,
            border_color: [0.0; 4],
            alpha,
        };
        let output_loc = output_geometry(output).loc.to_f64();
        out.push(OutputElements::Thumbnail(plane_element(
            &mut self.renderables,
            shaders,
            PlaneKey::Morph(id),
            Fill::Texture(thumbnail),
            &params,
            output_loc,
            scale,
        )));
    }

    /// Refreshes the offscreen copies behind visible thumbnails: about as detailed as a strip slot
    /// shows them, at full size only for windows morphing between strip and stage.
    fn update_thumbnails(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64) {
        let fps = self.config.layout.stage.thumbnail_fps.max(1);
        let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
        let now: Duration = self.clock.now().into();
        // (window, scale of its copy, live on the stage)
        let mut wanted: Vec<(WindowId, f64, bool)> = Vec::new();
        let mut slides = self.visible_workspaces_on(output);
        if let Some(slide) = self.animations.workspace_slide(output) {
            slides.push(slide.from);
            slides.extend(slide.to);
        }
        if let Some(slide) = self.animations.special_slide(output) {
            slides.push(slide.workspace);
        }
        let mode = self.rail_mode(output);
        let peeking = self.peek_progress(output) > 0.0;
        for ws in slides {
            let Some(workspace) = self.workspace(ws) else { continue };
            // A maximized or fullscreen window covers the rail: no previews to draw. A compact
            // rail shows icons, a hidden one nothing: previews only while it peeks out.
            let set = workspace.set();
            let full = mode == crate::config::RailMode::Full;
            let strip_shown = workspace.has_strip && (full || peeking) && set.fullscreen.or(set.maximized).is_none();
            // A preview is at most a slot wide; its copy twice that, for the mipmaps to filter.
            let slot_w = if full {
                workspace.slots.first().map(|s| s.slot.size.w)
            } else {
                self.full_strip_layout(ws, output).slots.first().map(|s| s.rect.size.w)
            };
            let preview = slot_w.map_or(1.0, |w| (PREVIEW_DETAIL * w / workspace.stage.size.w.max(1.0)).min(1.0));
            for p in &workspace.placements {
                if self.animations.is_moving(p.id) {
                    wanted.push((p.id, scale, p.is_live()));
                } else if strip_shown && p.strip().is_some() {
                    wanted.push((p.id, scale * preview, p.is_live()));
                }
            }
            if strip_shown {
                wanted.extend(workspace.pinned_tiles.iter().map(|p| (p.id, scale * preview, true)));
                // Pinned boards living elsewhere show here too.
                wanted.extend(workspace.ghosts.iter().flat_map(|g| g.previews.iter().map(|(id, _)| (*id, scale * preview, false))));
            }
        }

        let mut retry_in: Option<Duration> = None;
        for (id, scale, live) in wanted {
            // A window shown live next to its preview updates that preview less often.
            let interval = if live { interval * LIVE_PREVIEW_SLOWER } else { interval };
            let Some(mapped) = self.window_mut(id) else { continue };
            match thumbnail::due(mapped.thumbnail.as_ref(), mapped.commits, scale, interval, now) {
                Due::Fresh => continue,
                Due::Later(wait) => {
                    retry_in = Some(retry_in.map_or(wait, |r| r.min(wait)));
                    continue;
                }
                Due::Now => {}
            }
            let commits = mapped.commits;
            thumbnail::refresh(renderer, &mut mapped.thumbnail, &mapped.window, commits, scale, now);
        }
        self.schedule_thumbnail_retry(output, retry_in);
    }

    /// A throttled thumbnail update must still land eventually, even if the client goes quiet:
    /// `output` redraws in `wait`.
    fn schedule_thumbnail_retry(&mut self, output: &Output, wait: Option<Duration>) {
        if let Some(wait) = wait
            && self.renderables.thumbnail_timers.insert(output.name())
        {
            let output = output.clone();
            let _ = self.loop_handle.insert_source(Timer::from_duration(wait), move |_, _, state| {
                state.rini.renderables.thumbnail_timers.remove(&output.name());
                state.rini.queue_redraw(&output);
                TimeoutAction::Drop
            });
        }
    }

    /// Forgets render caches of windows that are gone, once a second (it runs every loop
    /// iteration).
    pub fn prune_render_caches(&mut self) {
        if self.renderables.pruned.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.renderables.pruned = Some(Instant::now());
        let alive: HashSet<WindowId> = self.windows.iter().map(|w| w.id).collect();
        let overlay = self.overlay.is_some();
        let sets: HashSet<SetId> = self.workspaces.iter().flat_map(|w| w.strip.sets.iter().map(|s| s.id)).collect();
        let tiles: HashSet<TileId> = self
            .workspaces
            .iter()
            .flat_map(|w| w.strip.sets.iter().flat_map(|s| s.tiles.iter().map(|t| t.id)))
            .collect();
        self.renderables.borders.retain(|id, _| alive.contains(id));
        let inspecting = self.rinimenu.panel.inspect.is_some();
        self.renderables.planes.retain(|key, _| match key {
            PlaneKey::Morph(id) | PlaneKey::Preview(id) | PlaneKey::Ghost(id) => alive.contains(id),
            PlaneKey::PinnedPreview(id, set) => alive.contains(id) && sets.contains(set),
            PlaneKey::Plate(set) | PlaneKey::Outline(set) => sets.contains(set),
            PlaneKey::Bar(tile) => tiles.contains(tile),
            PlaneKey::Placement | PlaneKey::RailPeek => true,
            PlaneKey::InspectWindow(id) => alive.contains(id) && inspecting,
            PlaneKey::SwitcherWindow(_)
            | PlaneKey::SwitcherCard(_)
            | PlaneKey::SwitcherRing
            | PlaneKey::SwitcherHighlight
            | PlaneKey::OverviewWindow(..)
            | PlaneKey::OverviewPlate(..)
            | PlaneKey::OverviewRing
            | PlaneKey::ShareScreen(_)
            | PlaneKey::ShareWindow(_)
            | PlaneKey::ShareCard(_)
            | PlaneKey::ShareRing
            | PlaneKey::ShareHighlight => overlay,
        });
        if !overlay {
            self.renderables.overlay_labels.clear();
        }
        self.renderables.titlebars.retain(|tile, _| tiles.contains(tile));
        self.renderables.slot_blurs.retain(|set, _| sets.contains(set));
        let outputs: Vec<String> = self.outputs.iter().map(|o| o.output.name()).collect();
        self.renderables.menu_blurs.retain(|name, _| outputs.contains(name));
        self.renderables.strips.retain(|name, _| outputs.contains(name));
        self.renderables.strip_blurs.retain(|name, _| outputs.contains(name));
    }
}

/// Where a (possibly tilted) slot plane is on the output, in physical pixels, and the parts of
/// that box its trapezoid covers: horizontal strips, each as wide as the trapezoid at its
/// narrower end, so a blur behind it never shows past its edges.
fn slot_blur_shape(
    plane: Rect,
    tilt: f64,
    focal: f64,
    output_loc: Point<f64, Logical>,
    scale: f64,
) -> (Rectangle<i32, Physical>, Vec<Rectangle<i32, Physical>>) {
    let loc = (plane.loc - output_loc).to_physical_precise_round(scale);
    let size = plane.size.to_physical_precise_round(scale);
    let area: Rectangle<i32, Physical> = Rectangle::new(loc, size);
    if tilt.abs() < 1e-3 {
        return (area, vec![Rectangle::from_size(size)]);
    }
    const STRIPS: usize = 16;
    let t = Tilt::new(tilt, focal);
    let (w, h) = (f64::from(size.w), f64::from(size.h));
    let cut = (0..STRIPS)
        .filter_map(|i| {
            let (v0, v1) = (i as f64 / STRIPS as f64, (i + 1) as f64 / STRIPS as f64);
            let ((l0, y0), (l1, y1)) = (t.forward(0.0, v0), t.forward(0.0, v1));
            let ((r0, _), (r1, _)) = (t.forward(1.0, v0), t.forward(1.0, v1));
            let (x0, x1) = ((l0.max(l1) * w).ceil() as i32, (r0.min(r1) * w).floor() as i32);
            let (top, bottom) = ((y0.min(y1) * h).round() as i32, (y0.max(y1) * h).round() as i32);
            (x1 > x0 && bottom > top).then(|| Rectangle::new((x0, top).into(), (x1 - x0, bottom - top).into()))
        })
        .collect();
    (area, cut)
}

/// `rect` relative to `stage`, both axes scaled to 0..1 (where it goes in a preview).
fn normalized(rect: Rect, stage: Rect) -> Rect {
    Rectangle::new(
        ((rect.loc.x - stage.loc.x) / stage.size.w.max(1.0), (rect.loc.y - stage.loc.y) / stage.size.h.max(1.0)).into(),
        (rect.size.w / stage.size.w.max(1.0), rect.size.h / stage.size.h.max(1.0)).into(),
    )
}

fn plane_element(
    renderables: &mut Renderables,
    shaders: &Shaders,
    key: PlaneKey,
    fill: Fill<'_>,
    params: &PlaneParams,
    output_loc: Point<f64, Logical>,
    scale: f64,
) -> ThumbnailElement {
    let signature = plane_signature(&fill, params, output_loc, scale);
    let cached = renderables.planes.entry(key).or_insert_with(|| CachedPlane {
        id: Id::new(),
        commit: CommitCounter::default(),
        signature: [f64::NAN; 25],
    });
    if cached.signature != signature {
        cached.signature = signature;
        cached.commit.increment();
    }
    ThumbnailElement::new(cached.id.clone(), cached.commit, fill, shaders.thumbnail.clone(), params, output_loc, scale)
}

/// Everything that changes how a plane element looks; a different signature bumps its commit.
fn plane_signature(fill: &Fill<'_>, params: &PlaneParams, output_loc: Point<f64, Logical>, scale: f64) -> [f64; 25] {
    let (p, s) = (params.plane, params.sub);
    let c = params.border_color;
    // The last value tells a texture (0) from a plate (1, or 2 with the "+").
    let fill = match fill {
        Fill::Texture(t) => [t.commits as f64, t.scale, 0.0, 0.0, 0.0],
        Fill::Plate { color, plus } => {
            let [r, g, b, a] = color.map(f64::from);
            [r, g, b, a, 1.0 + f64::from(u8::from(*plus))]
        }
    };
    [
        p.loc.x, p.loc.y, p.size.w, p.size.h,
        s.loc.x, s.loc.y, s.size.w, s.size.h,
        params.tilt, params.focal, params.radius, params.border_width, f64::from(params.alpha),
        f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), f64::from(c[3]),
        fill[0], fill[1], fill[2], fill[3], fill[4],
        output_loc.x, output_loc.y, scale,
    ]
}

pub(super) fn layer_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    layer: Layer,
    scale: f64,
    blurring: Option<&backdrop::Blurring>,
    out: &mut Vec<OutputElements>,
) {
    let map = layer_map_for_output(output);
    for surface in map.layers_on(layer).rev() {
        let Some(geo) = map.layer_geometry(surface) else { continue };
        let loc = geo.loc.to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            surface.render_elements(renderer, loc, Scale::from(scale), 1.0);
        out.extend(elements.into_iter().map(OutputElements::Surface));
        // Bars and panels can ask for what's behind them blurred, like windows.
        if let Some(blurring) = blurring {
            let placed = backdrop::Placed {
                surface_loc: loc,
                area: geo.to_f64().to_physical_precise_round(scale),
                radii: [0.0; 4],
                zoom: None,
                alpha: 1.0,
            };
            if let Some(element) = blurring.element(surface.wl_surface(), &placed, scale) {
                out.push(OutputElements::Backdrop(element));
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> PlaneParams {
        PlaneParams {
            plane: Rectangle::new((10.0, 20.0).into(), (200.0, 120.0).into()),
            tilt: 0.3,
            focal: 4.0,
            sub: Rectangle::new((0.0, 0.0).into(), (1.0, 1.0).into()),
            radius: 8.0,
            border_width: 2.0,
            border_color: [1.0, 0.0, 0.0, 1.0],
            alpha: 1.0,
        }
    }

    #[test]
    fn slot_blur_keeps_inside_the_trapezoid() {
        let plane: Rect = Rectangle::new((20.0, 100.0).into(), (200.0, 120.0).into());
        let origin = Point::from((0.0, 0.0));
        let (area, cut) = slot_blur_shape(plane, 0.0, 4.0, origin, 2.0);
        assert_eq!(area, Rectangle::new((40, 200).into(), (400, 240).into()));
        assert_eq!(cut, vec![Rectangle::from_size((400, 240).into())]);
        // Tilted: strips within the box, apart, narrower toward the far edge.
        let (area, cut) = slot_blur_shape(plane, 0.9, 4.0, origin, 2.0);
        assert!(cut.len() > 8);
        let bounds = Rectangle::from_size(area.size);
        assert!(cut.iter().all(|r| bounds.contains_rect(*r)));
        assert!(cut.windows(2).all(|p| !p[0].overlaps(p[1])));
        assert_ne!(cut.first().unwrap().size.w, cut.last().unwrap().size.w);
    }

    #[test]
    fn plate_signature_sees_every_channel() {
        let base = |color| plane_signature(&Fill::Plate { color, plus: false }, &params(), (0.0, 0.0).into(), 1.0);
        let reference = base([0.1, 0.2, 0.3, 0.8]);
        // Only blue differs: still a different signature, so the plate repaints.
        assert_ne!(reference, base([0.1, 0.2, 0.9, 0.8]));
        assert_ne!(reference, base([0.1, 0.2, 0.3, 0.5]));
        let plus = plane_signature(&Fill::Plate { color: [0.1, 0.2, 0.3, 0.8], plus: true }, &params(), (0.0, 0.0).into(), 1.0);
        assert_ne!(reference, plus);
        let mut moved = params();
        moved.focal = 5.0;
        assert_ne!(
            reference,
            plane_signature(&Fill::Plate { color: [0.1, 0.2, 0.3, 0.8], plus: false }, &moved, (0.0, 0.0).into(), 1.0)
        );
    }
}
