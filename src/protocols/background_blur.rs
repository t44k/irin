//! Blur behind translucent windows, as clients ask for it: ext-background-effect-v1 (the standard
//! one) and KDE's org_kde_kwin_blur (older clients). kitty speaks both (`background_blur` with a
//! `background_opacity` below 1).
//!
//! Either way the surface's blur region is double-buffered state, applied on the surface's commit;
//! the renderer blurs what's behind that region, on the GPU (`render::blur`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::reexports::wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use smithay::reexports::wayland_server::protocol::wl_region::WlRegion;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource, Weak};
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::compositor::{Cacheable, RectangleKind, get_region_attributes, with_states};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use wayland_protocols_plasma::blur::server::{
    org_kde_kwin_blur::{self, OrgKdeKwinBlur},
    org_kde_kwin_blur_manager::{self, OrgKdeKwinBlurManager},
};

use crate::state::State;

/// Where a surface wants what's behind it blurred.
#[derive(Debug, Clone, PartialEq)]
pub enum BlurArea {
    /// All of it.
    Whole,
    /// These surface-local rectangles.
    Rects(Vec<Rectangle<i32, Logical>>),
}

/// A surface's blur, double-buffered: it takes effect on the surface's commit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackgroundBlur(pub Option<BlurArea>);

impl Cacheable for BackgroundBlur {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// The blur `surface` has committed.
pub fn blur_of(surface: &WlSurface) -> Option<BlurArea> {
    with_states(surface, |states| states.cached_state.get::<BackgroundBlur>().current().0.clone())
}

fn set_pending(surface: &WlSurface, area: Option<BlurArea>) {
    with_states(surface, |states| states.cached_state.get::<BackgroundBlur>().pending().0 = area);
}

/// A region's added rectangles (parts it subtracts stay blurred: blurring a little more than
/// asked beats tracking holes).
fn area_of(region: &WlRegion) -> BlurArea {
    let rects = get_region_attributes(region).rects;
    BlurArea::Rects(rects.into_iter().filter(|(kind, _)| matches!(kind, RectangleKind::Add)).map(|(_, rect)| rect).collect())
}

/// Marks a surface as having its ext-background-effect object (one each).
struct HasEffect(AtomicBool);

fn claim_effect(surface: &WlSurface, taken: bool) -> bool {
    with_states(surface, |states| {
        states.data_map.insert_if_missing_threadsafe(|| HasEffect(AtomicBool::new(false)));
        states.data_map.get::<HasEffect>().is_some_and(|has| has.0.swap(taken, Ordering::Relaxed))
    })
}

pub struct BackgroundBlurState {
    /// Bound ext-background-effect managers, told when the blur is switched on or off.
    managers: Vec<Weak<ExtBackgroundEffectManagerV1>>,
}

fn capabilities(blur: bool) -> ext_background_effect_manager_v1::Capability {
    if blur { ext_background_effect_manager_v1::Capability::Blur } else { ext_background_effect_manager_v1::Capability::empty() }
}

impl BackgroundBlurState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ExtBackgroundEffectManagerV1, _>(1, EffectGlobal);
        dh.create_global::<State, OrgKdeKwinBlurManager, _>(1, KdeGlobal);
        BackgroundBlurState { managers: Vec::new() }
    }

    /// Tells clients whether windows can have blur (`[decoration] window_blur` above 0).
    pub fn set_enabled(&mut self, blur: bool) {
        self.managers.retain(|m| m.upgrade().is_ok());
        for manager in self.managers.iter().filter_map(|m| m.upgrade().ok()) {
            manager.capabilities(capabilities(blur));
        }
    }
}

pub struct EffectGlobal;
pub struct EffectManagerData;
pub struct EffectData {
    surface: Weak<WlSurface>,
}

impl GlobalDispatch2<ExtBackgroundEffectManagerV1, State> for EffectGlobal {
    fn bind(
        &self,
        state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, EffectManagerData);
        manager.capabilities(capabilities(state.lebedia.config.decoration.window_blur > 0));
        let managers = &mut state.lebedia.background_blur.managers;
        managers.retain(|m| m.upgrade().is_ok());
        managers.push(manager.downgrade());
    }
}

impl Dispatch2<ExtBackgroundEffectManagerV1, State> for EffectManagerData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, surface } = request {
            if claim_effect(&surface, true) {
                resource.post_error(
                    ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                    "the surface already has a background effect object",
                );
                return;
            }
            data_init.init(id, EffectData { surface: surface.downgrade() });
        }
    }
}

impl Dispatch2<ExtBackgroundEffectSurfaceV1, State> for EffectData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let surface = self.surface.upgrade().ok();
        match request {
            ext_background_effect_surface_v1::Request::SetBlurRegion { region } => match surface {
                Some(surface) => set_pending(&surface, region.as_ref().map(area_of)),
                None => resource.post_error(ext_background_effect_surface_v1::Error::SurfaceDestroyed, "the surface is gone"),
            },
            // The blur goes on the next commit.
            ext_background_effect_surface_v1::Request::Destroy => {
                if let Some(surface) = surface {
                    set_pending(&surface, None);
                    claim_effect(&surface, false);
                }
            }
            _ => {}
        }
    }
}

pub struct KdeGlobal;
pub struct KdeManagerData;
pub struct KdeData {
    surface: Weak<WlSurface>,
    /// Set by set_region, handed to the surface by commit; everything until then.
    pending: Mutex<BlurArea>,
}

impl GlobalDispatch2<OrgKdeKwinBlurManager, State> for KdeGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<OrgKdeKwinBlurManager>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, KdeManagerData);
    }
}

impl Dispatch2<OrgKdeKwinBlurManager, State> for KdeManagerData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &OrgKdeKwinBlurManager,
        request: org_kde_kwin_blur_manager::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            org_kde_kwin_blur_manager::Request::Create { id, surface } => {
                data_init.init(id, KdeData { surface: surface.downgrade(), pending: Mutex::new(BlurArea::Whole) });
            }
            org_kde_kwin_blur_manager::Request::Unset { surface } => set_pending(&surface, None),
            _ => {}
        }
    }
}

impl Dispatch2<OrgKdeKwinBlur, State> for KdeData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &OrgKdeKwinBlur,
        request: org_kde_kwin_blur::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            // No region: all of the surface.
            org_kde_kwin_blur::Request::SetRegion { region } => {
                *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = region.as_ref().map_or(BlurArea::Whole, area_of);
            }
            org_kde_kwin_blur::Request::Commit => {
                if let Ok(surface) = self.surface.upgrade() {
                    let area = self.pending.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    set_pending(&surface, Some(area));
                }
            }
            // The blur stays until unset, as in KWin.
            _ => {}
        }
    }
}
