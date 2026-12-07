pub mod headless;
pub mod udev;
pub mod vrr;
pub mod winit;

use std::time::Duration;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::input::keyboard::LedState;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::state::Oppas;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderResult {
    /// A frame went to KMS; a vblank event will follow.
    Submitted,
    /// Rendered (or nothing changed) but no vblank event will follow.
    NotSubmitted,
    /// Couldn't render (inactive session, error).
    Skipped,
}

pub enum Backend {
    Winit(winit::WinitBackend),
    Headless(headless::HeadlessBackend),
    Udev(udev::UdevBackend),
}

impl Backend {
    pub fn seat_name(&self) -> String {
        match self {
            Backend::Winit(_) => "winit".into(),
            Backend::Headless(_) => "headless".into(),
            Backend::Udev(udev) => udev.seat_name(),
        }
    }

    /// An output's variable refresh rate (only real monitors have one).
    pub fn vrr_info(&self, output: &smithay::output::Output) -> Option<serde_json::Value> {
        match self {
            Backend::Udev(udev) => udev.vrr_info(output),
            _ => None,
        }
    }

    pub fn has_relative_motion(&self) -> bool {
        matches!(self, Backend::Udev(_))
    }

    pub fn is_active(&self) -> bool {
        match self {
            Backend::Winit(_) | Backend::Headless(_) => true,
            Backend::Udev(udev) => udev.is_active(),
        }
    }

    pub fn render(&mut self, lb: &mut Oppas, output: &Output, target: Duration) -> RenderResult {
        match self {
            Backend::Winit(winit) => winit.render(lb, output, target),
            Backend::Headless(headless) => headless.render(lb, output, target),
            Backend::Udev(udev) => udev.render(lb, output, target),
        }
    }

    pub fn renderer(&mut self) -> Option<&mut GlesRenderer> {
        match self {
            Backend::Winit(winit) => Some(winit.renderer()),
            Backend::Headless(headless) => Some(headless.renderer()),
            Backend::Udev(udev) => udev.renderer(),
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        use smithay::backend::renderer::ImportDma;
        match self.renderer() {
            Some(renderer) => renderer.import_dmabuf(dmabuf, None).is_ok(),
            None => false,
        }
    }

    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Backend::Udev(udev) = self {
            udev.early_import(surface);
        }
    }

    pub fn update_led_state(&mut self, led_state: LedState) {
        if let Backend::Udev(udev) = self {
            udev.update_led_state(led_state);
        }
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Backend::Udev(udev) = self {
            udev.change_vt(vt);
        }
    }

    pub fn set_monitors_active(&mut self, active: bool) {
        if let Backend::Udev(udev) = self {
            udev.set_monitors_active(active);
        }
    }

    /// Turns one output off (the next render turns it back on).
    pub fn set_output_power(&mut self, output: &Output, on: bool) {
        if let Backend::Udev(udev) = self {
            udev.set_output_power(output, on);
        }
    }

    pub fn config_changed(&mut self, lb: &mut Oppas) {
        if let Backend::Udev(udev) = self {
            udev.config_changed(lb);
        }
    }

    /// The input settings changed: libinput's devices get them (nested sessions have none).
    pub fn input_changed(&mut self, config: &crate::config::Config) {
        if let Backend::Udev(udev) = self {
            udev.input_changed(config);
        }
    }

    pub fn gamma_size(&self, output: &Output) -> Option<u32> {
        match self {
            Backend::Udev(udev) => udev.gamma_size(output),
            _ => None,
        }
    }

    pub fn set_gamma(&mut self, output: &Output, ramp: Option<&[u16]>) -> anyhow::Result<()> {
        match self {
            Backend::Udev(udev) => udev.set_gamma(output, ramp),
            _ => anyhow::bail!("gamma needs the DRM backend"),
        }
    }

    /// Modes an output supports, and the preferred one.
    pub fn output_modes(&self, output: &Output) -> (Vec<smithay::output::Mode>, Option<smithay::output::Mode>) {
        match self {
            Backend::Udev(udev) => udev.output_modes(output),
            _ => {
                let current = output.current_mode();
                (current.into_iter().collect(), output.preferred_mode())
            }
        }
    }

    pub fn set_output_mode(&mut self, output: &Output, mode: smithay::output::Mode) -> anyhow::Result<()> {
        match self {
            Backend::Udev(udev) => udev.set_output_mode(output, mode),
            _ => anyhow::bail!("mode changes need the DRM backend"),
        }
    }

    pub fn is_nested(&self) -> bool {
        matches!(self, Backend::Winit(_) | Backend::Headless(_))
    }
}
