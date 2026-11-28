//! Turns the model into render elements for one output, front to back.

pub mod anim;
pub mod clipped;
pub mod shaders;
pub mod thumbnail;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::{AsRenderElements, Id, Kind};
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::backend::renderer::gles::{GlesRenderer, Uniform, UniformValue};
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
use self::thumbnail::{Thumbnail, ThumbnailElement, ThumbnailParams, render_window};
use crate::layout::Visual;
use crate::state::Lebedia;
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
}

/// Render state that outlives a frame: cached border elements (stable ids keep damage
/// tracking precise) and per-output thumbnail refresh timers.
#[derive(Default)]
pub struct Renderables {
    borders: HashMap<WindowId, CachedBorder>,
    thumbnail_timers: HashSet<String>,
    copy_ids: HashMap<WindowId, Id>,
    dim_ids: HashMap<String, Id>,
    lock_ids: HashMap<String, Id>,
}

struct CachedBorder {
    element: PixelShaderElement,
    area: Rectangle<i32, Logical>,
    color: [f32; 4],
    params: [f32; 3],
}

impl Lebedia {
    pub fn output_elements(&mut self, renderer: &mut GlesRenderer, output: &Output) -> Vec<OutputElements> {
        let scale = output.current_scale().fractional_scale();
        let output_geo = output_geometry(output).to_f64();
        let shaders = Shaders::get(renderer);
        let mut elements = Vec::new();

        self.cursor_elements(renderer, output, scale, &mut elements);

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

        self.update_thumbnails(renderer, output, scale);

        layer_elements(renderer, output, Layer::Overlay, scale, &mut elements);

        let Some(os) = self.output_state(output) else { return elements };
        let regular = os.workspace;
        let special = os.special;
        let special_slide = self.animations.special_slide(output);
        let workspace_slide = self.animations.workspace_slide(output);

        // A fullscreen window covers the top layer and everything below.
        let top_ws = special.unwrap_or(regular);
        if let Some(id) = self.workspace(top_ws).and_then(|w| w.fullscreen)
            && special_slide.is_none()
            && workspace_slide.is_none()
        {
            self.window_elements_at(renderer, shaders.as_deref(), id, output, Point::default(), scale, &mut elements);
            return elements;
        }

        layer_elements(renderer, output, Layer::Top, scale, &mut elements);

        // The special workspace, possibly sliding in or out, over a dimmed regular workspace.
        let (special_ws, special_progress) = match (special, special_slide) {
            (_, Some(slide)) => (Some(slide.workspace), Some((slide.showing, slide.progress))),
            (Some(ws), None) => (Some(ws), None),
            (None, None) => (None, None),
        };
        if let Some(ws) = special_ws {
            let height = output_geo.size.h;
            let (offset_y, dim_factor) = match special_progress {
                Some((true, p)) => (-height * (1.0 - p), p),
                Some((false, p)) => (height * p, 1.0 - p),
                None => (0.0, 1.0),
            };
            self.workspace_elements(renderer, shaders.as_deref(), ws, output, Point::from((0.0, offset_y)), scale, &mut elements);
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

        match workspace_slide {
            Some(slide) => {
                let width = output_geo.size.w;
                let dir = f64::from(slide.direction);
                let p = slide.progress;
                self.workspace_elements(renderer, shaders.as_deref(), slide.to, output, Point::from((dir * width * (1.0 - p), 0.0)), scale, &mut elements);
                self.workspace_elements(renderer, shaders.as_deref(), slide.from, output, Point::from((-dir * width * p, 0.0)), scale, &mut elements);
            }
            None => {
                self.workspace_elements(renderer, shaders.as_deref(), regular, output, Point::default(), scale, &mut elements);
            }
        }

        layer_elements(renderer, output, Layer::Bottom, scale, &mut elements);
        layer_elements(renderer, output, Layer::Background, scale, &mut elements);
        elements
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
        let local = pos - output_geo.loc;
        if let Some(icon) = &self.dnd_icon {
            let loc = local.to_physical_precise_round(scale);
            out.extend(
                render_elements_from_surface_tree(renderer, icon, loc, scale, 1.0, Kind::Unspecified)
                    .into_iter()
                    .map(OutputElements::Surface),
            );
        }
        match &self.cursor_status {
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
        let floating: Vec<WindowId> = workspace.floating.iter().rev().copied().collect();
        let maximized = workspace.maximized;
        let fullscreen = workspace.fullscreen;
        let placements = workspace.placements.clone();

        for id in floating {
            self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
        }
        if let Some(id) = fullscreen.or(maximized) {
            self.window_elements_at(renderer, shaders, id, output, offset, scale, out);
            return;
        }

        // Windows in motion are drawn above the rest.
        let tiled: Vec<_> = placements
            .iter()
            .filter(|p| self.window(p.id).is_some_and(|w| !w.floating))
            .copied()
            .collect();
        let (moving, resting): (Vec<&crate::layout::Placement>, Vec<&crate::layout::Placement>) =
            tiled.iter().partition(|p| self.animations.is_moving(p.id));
        for p in moving.iter().chain(resting.iter()) {
            match p.visual {
                Visual::Normal => self.window_elements_at(renderer, shaders, p.id, output, offset, scale, out),
                Visual::StagedWithCopy { slot } => {
                    if let Some(shaders) = shaders {
                        self.staged_copy_element(shaders, p.id, slot, output, offset, scale, out);
                    }
                    self.window_elements_at(renderer, shaders, p.id, output, offset, scale, out);
                }
                Visual::Thumbnail { .. } => {
                    if let Some(shaders) = shaders {
                        let frame = self.animations.window_frame(p.id, frame_of(p));
                        self.thumbnail_element(shaders, p.id, frame, output, offset, scale, out);
                    }
                }
            }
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
                self.thumbnail_element(shaders, id, frame, output, offset, scale, out);
                return;
            }
        }
        let output_loc = output_geometry(output).loc.to_f64();
        let Some(mapped) = self.window(id) else { return };
        let fullscreen = mapped.fullscreen;
        let open = self.animations.open_progress(id);
        let alpha = open as f32;
        // Position animates; size jumps to whatever the client draws.
        let rect = Rectangle::new(frame.rect.loc + offset, placement.rect.size);
        let window_geo = mapped.window.geometry();
        let geo_loc = window_geo.loc.to_f64();
        let loc: Point<i32, Physical> = (rect.loc - output_loc - geo_loc).to_physical_precise_round(scale);
        let radius = self.config.decoration.corner_radius;
        let clip = open >= 1.0 && !fullscreen && mapped.border && radius > 0.0;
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
            let geometry: Rectangle<i32, Physical> = Rectangle::new(rect.loc - output_loc, window_geo.size.to_f64())
                .to_physical_precise_round(scale);
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(renderer, &surface, loc, scale, alpha, Kind::Unspecified);
            for element in surfaces {
                if ClippedSurfaceElement::needs_clipping(&element, geometry, radius, scale) {
                    out.push(OutputElements::Clipped(ClippedSurfaceElement::new(
                        element,
                        shaders.clipped_surface.clone(),
                        geometry,
                        radius,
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
        let border = mapped.border && !fullscreen && self.config.decoration.border_width > 0.0;
        if border && let Some(shaders) = shaders {
            let active = self.focused_window() == Some(id);
            let color = if active {
                self.config.decoration.active_border
            } else {
                self.config.decoration.inactive_border
            };
            let width = self.config.decoration.border_width;
            let area = Rectangle::new(rect.loc - output_loc, rect.size).to_i32_round::<i32>();
            let w = width.ceil() as i32;
            let area = Rectangle::new(area.loc - Point::from((w, w)), area.size + Size::from((2 * w, 2 * w)));
            let element = self.border_element(shaders, id, area, color.premultiplied(), radius + width, width, scale);
            out.push(OutputElements::Shader(element));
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

    #[allow(clippy::too_many_arguments)]
    fn thumbnail_element(
        &self,
        shaders: &Shaders,
        id: WindowId,
        frame: VisualFrame,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let Some(mapped) = self.window(id) else { return };
        let Some(thumbnail) = &mapped.thumbnail else { return };
        let size = mapped.window.geometry().size.to_f64();
        let params = ThumbnailParams {
            slot: Rectangle::new(frame.rect.loc + offset, frame.rect.size),
            tilt: frame.tilt,
            focal: self.config.layout.stage.perspective,
            window_size: size,
            radius: self.config.layout.stage.thumb_rounding,
            border_width: 0.0,
            border_color: [0.0; 4],
            alpha: self.animations.open_progress(id) as f32,
        };
        let output_loc = output_geometry(output).loc.to_f64();
        out.push(OutputElements::Thumbnail(ThumbnailElement::new(
            thumbnail,
            shaders.thumbnail.clone(),
            &params,
            output_loc,
            scale,
        )));
    }

    #[allow(clippy::too_many_arguments)]
    fn staged_copy_element(
        &mut self,
        shaders: &Shaders,
        id: WindowId,
        slot: Rectangle<f64, Logical>,
        output: &Output,
        offset: Point<f64, Logical>,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let copy_id = self.renderables.copy_ids.entry(id).or_insert_with(Id::new).clone();
        let Some(mapped) = self.window(id) else { return };
        let Some(thumbnail) = &mapped.thumbnail else { return };
        let focused = self.focused_window() == Some(id);
        let color = if focused {
            self.config.decoration.active_border
        } else {
            self.config.decoration.inactive_border
        };
        let params = ThumbnailParams {
            slot: Rectangle::new(slot.loc + offset, slot.size),
            tilt: 0.0,
            focal: self.config.layout.stage.perspective,
            window_size: mapped.window.geometry().size.to_f64(),
            radius: self.config.layout.stage.thumb_rounding,
            border_width: self.config.decoration.border_width.max(1.0),
            border_color: color.premultiplied(),
            alpha: 1.0,
        };
        let output_loc = output_geometry(output).loc.to_f64();
        out.push(OutputElements::Thumbnail(
            ThumbnailElement::new(thumbnail, shaders.thumbnail.clone(), &params, output_loc, scale).with_id(copy_id),
        ));
    }

    /// Refreshes the offscreen copies behind visible thumbnails.
    fn update_thumbnails(&mut self, renderer: &mut GlesRenderer, output: &Output, scale: f64) {
        let fps = self.config.layout.stage.thumbnail_fps.max(1);
        let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
        let now: Duration = self.clock.now().into();
        let mut wanted = Vec::new();
        let mut slides = self.visible_workspaces_on(output);
        if let Some(slide) = self.animations.workspace_slide(output) {
            slides.push(slide.from);
            slides.push(slide.to);
        }
        if let Some(slide) = self.animations.special_slide(output) {
            slides.push(slide.workspace);
        }
        for ws in slides {
            let Some(workspace) = self.workspace(ws) else { continue };
            for p in &workspace.placements {
                if matches!(p.visual, Visual::Thumbnail { .. } | Visual::StagedWithCopy { .. })
                    || self.animations.is_moving(p.id)
                {
                    wanted.push(p.id);
                }
            }
        }

        let mut retry_in: Option<Duration> = None;
        for id in wanted {
            let Some(mapped) = self.window_mut(id) else { continue };
            let due = match &mapped.thumbnail {
                None => true,
                Some(t) if t.commits == mapped.commits && (t.scale - scale).abs() < 1e-6 => false,
                Some(t) => {
                    let since = now.saturating_sub(t.rendered_at);
                    if since >= interval {
                        true
                    } else {
                        let wait = interval - since;
                        retry_in = Some(retry_in.map_or(wait, |r| r.min(wait)));
                        false
                    }
                }
            };
            if !due {
                continue;
            }
            let reuse = mapped.thumbnail.as_ref().map(|t| t.texture.clone());
            match render_window(renderer, &mapped.window, scale, reuse) {
                Ok(texture) => {
                    let commits = mapped.commits;
                    match &mut mapped.thumbnail {
                        Some(t) => {
                            t.texture = texture;
                            t.commits = commits;
                            t.rendered_at = now;
                            t.scale = scale;
                            t.commit.increment();
                        }
                        None => {
                            mapped.thumbnail = Some(Thumbnail {
                                texture,
                                commits,
                                rendered_at: now,
                                scale,
                                id: Id::new(),
                                commit: CommitCounter::default(),
                            });
                        }
                    }
                }
                Err(err) => tracing::debug!("thumbnail render failed: {err:?}"),
            }
        }

        // A throttled update must still land eventually, even if the client goes quiet.
        if let Some(wait) = retry_in
            && self.renderables.thumbnail_timers.insert(output.name())
        {
            let output = output.clone();
            let _ = self.loop_handle.insert_source(Timer::from_duration(wait), move |_, _, state| {
                state.lebedia.renderables.thumbnail_timers.remove(&output.name());
                state.lebedia.queue_redraw(&output);
                TimeoutAction::Drop
            });
        }
    }

    /// Forgets render caches of windows that are gone.
    pub fn prune_render_caches(&mut self) {
        let alive: HashSet<WindowId> = self.windows.iter().map(|w| w.id).collect();
        self.renderables.borders.retain(|id, _| alive.contains(id));
        self.renderables.copy_ids.retain(|id, _| alive.contains(id));
    }
}

fn layer_elements(renderer: &mut GlesRenderer, output: &Output, layer: Layer, scale: f64, out: &mut Vec<OutputElements>) {
    let map = layer_map_for_output(output);
    for surface in map.layers_on(layer).rev() {
        let Some(geo) = map.layer_geometry(surface) else { continue };
        let loc = geo.loc.to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            surface.render_elements(renderer, loc, Scale::from(scale), 1.0);
        out.extend(elements.into_iter().map(OutputElements::Surface));
    }
}

