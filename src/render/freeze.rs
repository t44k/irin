//! The screens held still for a screenshot: each one's picture is taken once (after the island's
//! toolbar has folded away) and drawn instead of the live scene, with only the pointer and the
//! overlay layer (slurp picking a region) live above it, until the shot is taken. grim's capture
//! waits for the picture, so it saves the moment the screenshot was asked for.

use std::collections::HashMap;
use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::texture::{TextureBuffer, TextureRenderElement};
use smithay::backend::renderer::element::{Element, Kind};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, Color32F, Frame as _, Offscreen, Renderer};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::shell::wlr_layer::Layer;
use tracing::warn;

use super::{OutputElements, layer_elements};
use crate::state::Oppas;
use crate::wm::output_geometry;

/// However the screenshot went, the screens move again after this long.
const MAX_FREEZE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Freeze {
    /// Each screen's picture, once taken.
    frames: HashMap<String, TextureBuffer<GlesTexture>>,
    /// Tells this freeze from a later one (for its timeout).
    generation: u64,
}

impl Oppas {
    /// Holds every screen still from its next settled frame on.
    pub fn freeze_screens(&mut self) {
        if self.freeze.is_some() {
            return;
        }
        self.freeze_generation += 1;
        let generation = self.freeze_generation;
        self.freeze = Some(Freeze { frames: HashMap::new(), generation });
        let _ = self.loop_handle.insert_source(Timer::from_duration(MAX_FREEZE), move |_, _, state| {
            if state.oppas.freeze.as_ref().is_some_and(|f| f.generation == generation) {
                warn!("the screenshot didn't finish; the screens move again");
                state.oppas.thaw_screens();
            }
            TimeoutAction::Drop
        });
        self.queue_redraw_all();
    }

    /// The screens show what's live again.
    pub fn thaw_screens(&mut self) {
        if self.freeze.take().is_some() {
            self.queue_redraw_all();
        }
    }

    /// The screens are to be held still, but `output`'s picture isn't taken yet (captures of it
    /// wait for it).
    pub fn freeze_pending(&self, output: &Output) -> bool {
        self.freeze.as_ref().is_some_and(|f| !f.frames.contains_key(&output.name()))
    }

    /// What `output` shows while it's held still: the pointer, the overlay layer and the picture.
    pub(super) fn frozen_elements(&mut self, renderer: &mut GlesRenderer, output: &Output) -> Option<Vec<OutputElements>> {
        // The lock screen is never held back.
        if self.is_locked() {
            return None;
        }
        let buffer = self.freeze.as_ref()?.frames.get(&output.name())?.clone();
        let scale = output.current_scale().fractional_scale();
        let mut elements = Vec::new();
        self.cursor_elements(renderer, output, scale, &mut elements);
        layer_elements(renderer, output, Layer::Overlay, scale, None, &mut elements);
        let size = output_geometry(output).size;
        // The picture is the screen's pixels: all of them, drawn over the screen's logical size
        // (without saying so, only its top-left corner would be, scaled up, on a scaled screen).
        let pixels = output.current_mode().map(|mode| output.current_transform().transform_size(mode.size))?;
        let whole = Rectangle::<f64, Logical>::from_size((f64::from(pixels.w), f64::from(pixels.h)).into());
        elements.push(OutputElements::Frozen(TextureRenderElement::from_texture_buffer(
            Point::<f64, Physical>::from((0.0, 0.0)),
            &buffer,
            None,
            Some(whole),
            Some(size),
            Kind::Unspecified,
        )));
        Some(elements)
    }

    /// Takes `output`'s picture from the live `elements` (all but the pointer and the overlay
    /// layer), once the island's toolbar is folded away.
    pub(super) fn take_freeze_frame(&mut self, renderer: &mut GlesRenderer, output: &Output, elements: &[OutputElements]) {
        let start = self.renderables.below_overlay;
        if !self.freeze_pending(output) || start > elements.len() {
            return;
        }
        // The toolbar button that asked for it isn't part of the moment.
        if self.fold_showing() || self.menu_animating(output) {
            return;
        }
        // Nor is Alt+Tab's or Super+Tab's overlay half faded in or out: the next frame tries
        // again (the fade may end without another one).
        if self.overlay_animating(output) {
            self.queue_redraw(output);
            return;
        }
        let Some(mode) = output.current_mode() else { return };
        let size: Size<i32, Physical> = output.current_transform().transform_size(mode.size);
        let scale = output.current_scale().fractional_scale();
        let below: Vec<&OutputElements> = elements[start..].iter().filter(|e| e.kind() != Kind::Cursor).collect();
        let clear = Color32F::from(self.config.decoration.background.premultiplied());
        match picture(renderer, size, scale, clear, &below) {
            Ok(texture) => {
                let buffer = TextureBuffer::from_texture(renderer, texture, 1, Transform::Normal, None);
                if let Some(freeze) = &mut self.freeze {
                    freeze.frames.insert(output.name(), buffer);
                }
            }
            Err(err) => {
                warn!("couldn't hold {} still for the screenshot: {err:#}", output.name());
                self.thaw_screens();
            }
        }
    }
}

/// `elements` drawn into a new texture of `size`.
fn picture(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    elements: &[&OutputElements],
) -> anyhow::Result<GlesTexture> {
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut texture: GlesTexture = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, buffer_size)?;
    {
        let mut target = renderer.bind(&mut texture)?;
        let full = Rectangle::from_size(size);
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        frame.clear(clear, &[full])?;
        crate::capture::draw_elements(&mut frame, scale, elements, full, &mut HashMap::new())?;
        frame.finish()?.wait()?;
    }
    Ok(texture)
}
