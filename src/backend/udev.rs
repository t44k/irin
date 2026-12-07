//! DRM/KMS backend: libseat session, udev hotplug, libinput, one DRM compositor per output.
//!
//! Only the primary GPU drives outputs (a single Intel/AMD GPU laptop is the target). Frames are
//! submitted at most once per vblank; when nothing changed nothing is submitted at all.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, anyhow};
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::{FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, DrmSurface, NodeType};
use smithay::backend::egl::context::ContextPriority;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{ImportDma, ImportMemWl};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend as UdevMonitor, UdevEvent, all_gpus, primary_gpu};
use smithay::desktop::utils::OutputPresentationFeedback;
use smithay::input::keyboard::LedState;
use smithay::output::{Mode as WlMode, Output, PhysicalProperties, Scale as OutputScale};
use smithay::reexports::calloop::{EventLoop, RegistrationToken};
use smithay::reexports::drm::control::{Device as ControlDevice, ModeTypeFlags, connector, crtc};
use smithay::reexports::input::{
    self as libinput, AccelProfile as LiAccelProfile, ClickMethod, DeviceCapability, Libinput, SendEventsMode,
    TapButtonMap,
};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{DeviceFd, Transform};
use smithay::wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder};
use smithay::wayland::presentation::Refresh;
use smithay_drm_extras::display_info;
use smithay_drm_extras::drm_scanner::{DrmScanEvent, DrmScanner};
use tracing::{debug, error, info, warn};

use super::{Backend, RenderResult};
use crate::config::{AccelProfile, Config, OutputConfig};
use crate::render::OutputElements;
use crate::services::{BluetoothCmd, ServiceCmd};
use crate::backend::vrr::{VrrPolicy, VrrSetting, VrrSupport};
use crate::state::{Oppas, State};

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
type OutputManager = DrmOutputManager<Allocator, Exporter, Option<OutputPresentationFeedback>, DrmDeviceFd>;
type Surface = DrmOutput<Allocator, Exporter, Option<OutputPresentationFeedback>, DrmDeviceFd>;

/// 8-bit formats only: the most compatible choice for direct scanout of client buffers.
const COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UdevOutputId {
    crtc: crtc::Handle,
}

pub struct OutputDmabufFeedback {
    pub render: DmabufFeedback,
    pub scanout: DmabufFeedback,
}

struct OutputSurface {
    output: Output,
    global: GlobalId,
    drm_output: Surface,
    connector: connector::Handle,
    feedback: Option<OutputDmabufFeedback>,
    gamma_size: u32,
    vrr: VrrPolicy,
    /// The frame waiting for its vblank went out with VRR on.
    vrr_submitted: bool,
}

struct Gpu {
    node: DrmNode,
    render_node: DrmNode,
    renderer: GlesRenderer,
    manager: OutputManager,
    scanner: DrmScanner,
    surfaces: HashMap<crtc::Handle, OutputSurface>,
    /// What the GPU can read (sample) from client buffers: YUV ones like NV12 too.
    texture_formats: FormatSet,
    _token: RegistrationToken,
}

pub struct UdevBackend {
    session: LibSeatSession,
    libinput: Libinput,
    gpu: Option<Gpu>,
    primary: DrmNode,
    devices: Vec<libinput::Device>,
    dh: DisplayHandle,
}

impl UdevBackend {
    pub fn seat_name(&self) -> String {
        self.session.seat()
    }

    pub fn is_active(&self) -> bool {
        self.session.is_active()
    }

    pub fn renderer(&mut self) -> Option<&mut GlesRenderer> {
        self.gpu.as_mut().map(|gpu| &mut gpu.renderer)
    }

    pub fn early_import(&mut self, surface: &WlSurface) {
        let _ = surface;
    }

    pub fn update_led_state(&mut self, led_state: LedState) {
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(led_state.into());
            }
        }
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(err) = self.session.change_vt(vt) {
            warn!("couldn't switch to VT {vt}: {err}");
        }
    }

    pub fn set_monitors_active(&mut self, active: bool) {
        let Some(gpu) = &mut self.gpu else { return };
        if active {
            return; // The next render turns them back on.
        }
        for surface in gpu.surfaces.values_mut() {
            if let Err(err) = surface.drm_output.with_compositor(|c| c.clear()) {
                warn!("couldn't power off {}: {err}", surface.output.name());
            }
        }
    }

    pub fn set_output_power(&mut self, output: &Output, on: bool) {
        let Some(gpu) = &mut self.gpu else { return };
        if on {
            return; // Its next render turns it back on.
        }
        if let Some(surface) = gpu.surfaces.values_mut().find(|s| s.output == *output)
            && let Err(err) = surface.drm_output.with_compositor(|c| c.clear())
        {
            warn!("couldn't power off {}: {err}", output.name());
        }
    }

    /// The input settings changed (from the hub, say): every device gets them again.
    pub fn input_changed(&mut self, config: &Config) {
        for device in &mut self.devices {
            configure_device(device, config);
        }
    }

    pub fn config_changed(&mut self, lb: &mut Oppas) {
        for device in &mut self.devices {
            configure_device(device, &lb.config);
        }
        let Some(gpu) = &mut self.gpu else { return };
        for surface in gpu.surfaces.values_mut() {
            let description = output_description(&surface.output);
            let Some(cfg) = lb.config.output_config(&surface.output.name(), &description).cloned() else {
                continue;
            };
            surface.vrr.set(cfg.vrr.unwrap_or_default());
            let scale = cfg.scale.map(OutputScale::Fractional);
            let transform = cfg.transform.as_deref().and_then(parse_transform);
            let position = cfg.position.map(|[x, y]| (x, y).into());
            surface.output.change_current_state(None, transform, scale, position);
            if let Some((w, h, refresh)) = cfg.parsed_mode() {
                let drm_device = gpu.manager.device();
                if let Ok(info) = drm_device.get_connector(surface.connector, false)
                    && let Some(mode) = pick_mode(&info, Some((w, h, refresh)))
                    && WlMode::from(mode) != surface.output.current_mode().unwrap_or(WlMode::from(mode))
                {
                    match surface.drm_output.use_mode::<GlesRenderer, OutputElements>(
                        mode,
                        &mut gpu.renderer,
                        &DrmOutputRenderElements::default(),
                    ) {
                        Ok(()) => surface.output.change_current_state(Some(WlMode::from(mode)), None, None, None),
                        Err(err) => warn!("couldn't set mode on {}: {err:?}", surface.output.name()),
                    }
                }
            }
            lb.output_changed(&surface.output.clone());
        }
    }

    /// An output's VRR, for `oppas msg outputs`.
    pub fn vrr_info(&self, output: &Output) -> Option<serde_json::Value> {
        let surface = self.gpu.as_ref()?.surfaces.values().find(|s| s.output == *output)?;
        let v = &surface.vrr;
        Some(serde_json::json!({ "setting": v.setting.name(), "support": v.support.name(), "enabled": v.enabled, "failed": v.failed }))
    }

    /// Applies a gamma ramp (`None` restores the identity ramp).
    pub fn set_gamma(&mut self, output: &Output, ramp: Option<&[u16]>) -> anyhow::Result<()> {
        let gpu = self.gpu.as_ref().context("no gpu")?;
        let id = output.user_data().get::<UdevOutputId>().context("not a drm output")?;
        let surface = gpu.surfaces.get(&id.crtc).context("unknown output")?;
        let size = surface.gamma_size as usize;
        if size == 0 {
            anyhow::bail!("output has no gamma table");
        }
        let identity: Vec<u16>;
        let ramp = match ramp {
            Some(ramp) => ramp,
            None => {
                identity = (0..size)
                    .map(|i| ((i as u64 * 0xffff) / (size as u64 - 1).max(1)) as u16)
                    .cycle()
                    .take(size * 3)
                    .collect();
                &identity
            }
        };
        if ramp.len() != size * 3 {
            anyhow::bail!("gamma ramp has {} entries, expected {}", ramp.len(), size * 3);
        }
        let (red, rest) = ramp.split_at(size);
        let (green, blue) = rest.split_at(size);
        gpu.manager.device().set_gamma(id.crtc, red, green, blue)?;
        Ok(())
    }

    pub fn output_modes(&self, output: &Output) -> (Vec<WlMode>, Option<WlMode>) {
        let Some(gpu) = &self.gpu else { return (Vec::new(), None) };
        let Some(id) = output.user_data().get::<UdevOutputId>() else { return (Vec::new(), None) };
        let Some(surface) = gpu.surfaces.get(&id.crtc) else { return (Vec::new(), None) };
        let Ok(info) = gpu.manager.device().get_connector(surface.connector, false) else {
            return (Vec::new(), None);
        };
        let mut modes: Vec<WlMode> = Vec::new();
        let mut preferred = None;
        for mode in info.modes() {
            let wl = WlMode::from(*mode);
            if mode.mode_type().contains(ModeTypeFlags::PREFERRED) && preferred.is_none() {
                preferred = Some(wl);
            }
            if !modes.contains(&wl) {
                modes.push(wl);
            }
        }
        (modes, preferred)
    }

    pub fn set_output_mode(&mut self, output: &Output, mode: WlMode) -> anyhow::Result<()> {
        let gpu = self.gpu.as_mut().context("no gpu")?;
        let id = output.user_data().get::<UdevOutputId>().context("not a drm output")?;
        let surface = gpu.surfaces.get_mut(&id.crtc).context("unknown output")?;
        let info = gpu.manager.device().get_connector(surface.connector, false)?;
        let drm_mode = info
            .modes()
            .iter()
            .find(|m| WlMode::from(**m) == mode)
            .copied()
            .context("mode not offered by the connector")?;
        surface
            .drm_output
            .use_mode::<GlesRenderer, OutputElements>(drm_mode, &mut gpu.renderer, &DrmOutputRenderElements::default())
            .map_err(|err| anyhow!("{err:?}"))?;
        Ok(())
    }

    pub fn gamma_size(&self, output: &Output) -> Option<u32> {
        let gpu = self.gpu.as_ref()?;
        let id = output.user_data().get::<UdevOutputId>()?;
        gpu.surfaces.get(&id.crtc).map(|s| s.gamma_size).filter(|s| *s > 0)
    }

    pub fn render(&mut self, lb: &mut Oppas, output: &Output, target: Duration) -> RenderResult {
        if !self.session.is_active() {
            return RenderResult::Skipped;
        }
        let Some(gpu) = &mut self.gpu else { return RenderResult::Skipped };
        let Some(id) = output.user_data().get::<UdevOutputId>().copied() else {
            return RenderResult::Skipped;
        };
        let Some(surface) = gpu.surfaces.get_mut(&id.crtc) else { return RenderResult::Skipped };

        // VRR on demand: on while a fullscreen window (or a game or video) shows.
        if let Some(on) = surface.vrr.decide(lb.vrr_wanted(output), std::time::Instant::now()) {
            match surface.drm_output.with_compositor(|c| c.use_vrr(on)) {
                Ok(()) => surface.vrr.enabled = on,
                Err(err) => {
                    warn!("couldn't turn VRR {} on {}: {err:?}", if on { "on" } else { "off" }, output.name());
                    surface.vrr.failed = true;
                }
            }
        }
        let elements = lb.output_elements(&mut gpu.renderer, output);
        let clear = lb.config.decoration.background.premultiplied();
        // Direct scanout of the primary plane and a hardware cursor; overlay planes stay off,
        // they bring more trouble than savings on most drivers.
        let flags = FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
        let result = match surface.drm_output.render_frame(&mut gpu.renderer, &elements, clear, flags) {
            Ok(result) => result,
            Err(err) => {
                warn!("rendering {} failed: {err:?}", output.name());
                return RenderResult::Skipped;
            }
        };
        if result.needs_sync()
            && let PrimaryPlaneElement::Swapchain(element) = &result.primary_element
            && let Err(err) = element.sync.wait()
        {
            warn!("waiting for the frame failed: {err:?}");
        }
        lb.update_primary_scanout_output(output, &result.states);
        if let Some(feedback) = &surface.feedback {
            lb.send_dmabuf_feedback(output, &feedback.render, &feedback.scanout, &result.states);
        }
        let empty = result.is_empty;
        let states = result.states;
        lb.capture_after_render(&mut gpu.renderer, output, &elements, target);
        if empty {
            return RenderResult::NotSubmitted;
        }
        let feedback = lb.take_presentation_feedback(output, &states);
        match surface.drm_output.queue_frame(Some(feedback)) {
            Ok(()) => {
                surface.vrr_submitted = surface.vrr.enabled;
                lb.frame_submitted(output);
                RenderResult::Submitted
            }
            Err(err) => {
                warn!("queueing a frame on {} failed: {err:?}", output.name());
                surface.drm_output.reset_buffers();
                RenderResult::Skipped
            }
        }
    }
}

impl State {
    fn udev(&mut self) -> Option<&mut UdevBackend> {
        match &mut self.backend {
            Backend::Udev(udev) => Some(udev),
            _ => None,
        }
    }

    fn on_drm_vblank(&mut self, crtc: crtc::Handle, meta: Option<DrmEventMetadata>) {
        let now: Duration = self.oppas.clock.now().into();
        let Backend::Udev(udev) = &mut self.backend else { return };
        let Some(gpu) = &mut udev.gpu else { return };
        let Some(surface) = gpu.surfaces.get_mut(&crtc) else { return };
        let output = surface.output.clone();
        let refresh = output
            .current_mode()
            .map(|m| Duration::from_secs_f64(1000.0 / f64::from(m.refresh.max(1))))
            .unwrap_or(Duration::from_micros(16_667));
        let (time, flags) = match meta.as_ref().map(|m| &m.time) {
            Some(DrmEventTime::Monotonic(time)) if !time.is_zero() => (
                *time,
                wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock
                    | wp_presentation_feedback::Kind::HwCompletion,
            ),
            _ => (now, wp_presentation_feedback::Kind::Vsync),
        };
        let seq = meta.map(|m| m.sequence).unwrap_or(0);
        match surface.drm_output.frame_submitted() {
            Ok(Some(Some(mut feedback))) => {
                // With VRR the refresh varies: what's told is the fastest it goes.
                let refresh = if surface.vrr_submitted { Refresh::variable(refresh) } else { Refresh::fixed(refresh) };
                feedback.presented::<_, smithay::utils::Monotonic>(time, refresh, u64::from(seq), flags)
            }
            Ok(_) => (),
            Err(err) => warn!("frame_submitted failed: {err:?}"),
        }
        self.oppas.on_vblank(&output, time);
    }

    fn on_udev_event(&mut self, event: UdevEvent) {
        match event {
            UdevEvent::Changed { device_id } => {
                let is_primary = self.udev().and_then(|u| u.gpu.as_ref()).is_some_and(|g| g.node.dev_id() == device_id);
                if is_primary {
                    self.scan_connectors();
                }
            }
            UdevEvent::Added { device_id, path } => {
                let Some(udev) = self.udev() else { return };
                if udev.gpu.is_none()
                    && let Ok(node) = DrmNode::from_dev_id(device_id)
                    && node_matches(node, udev.primary)
                    && let Err(err) = self.add_gpu(node, &path)
                {
                    error!("couldn't use {}: {err:#}", path.display());
                }
            }
            UdevEvent::Removed { device_id } => {
                let Some(udev) = self.udev() else { return };
                if udev.gpu.as_ref().is_some_and(|g| g.node.dev_id() == device_id) {
                    warn!("the primary GPU went away");
                    let outputs: Vec<Output> =
                        udev.gpu.take().map(|g| g.surfaces.into_values().map(|s| s.output).collect()).unwrap_or_default();
                    for output in outputs {
                        self.gamma_output_removed(&output);
                        self.oppas.remove_output(&output);
                    }
                }
            }
        }
    }

    fn add_gpu(&mut self, node: DrmNode, path: &Path) -> anyhow::Result<()> {
        let Backend::Udev(udev) = &mut self.backend else { unreachable!() };
        let fd = udev
            .session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|err| anyhow!("opening {}: {err}", path.display()))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (drm, notifier) = DrmDevice::new(fd.clone(), true)?;
        let sync_device = fd.clone();
        let gbm = GbmDevice::new(fd)?;
        let display = unsafe { EGLDisplay::new(gbm.clone())? };
        let render_node = smithay::backend::egl::EGLDevice::device_for_display(&display)
            .ok()
            .and_then(|device| device.try_get_render_node().ok().flatten())
            .unwrap_or(node);
        let context = EGLContext::new_with_priority(&display, ContextPriority::High)?;
        // Some drivers (Intel xe) only grant high with CAP_SYS_NICE: say what we got.
        info!("GPU context priority: {:?}", context.get_context_priority());
        let renderer = unsafe { GlesRenderer::new(context)? };
        let render_formats: FormatSet = renderer.egl_context().dmabuf_render_formats().clone();
        let texture_formats: FormatSet = renderer.dmabuf_formats();

        let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node.into());
        let manager = DrmOutputManager::new(drm, allocator, exporter, Some(gbm), COLOR_FORMATS, render_formats);

        let token = self
            .oppas
            .loop_handle
            .insert_source(notifier, move |event, meta, state: &mut State| match event {
                DrmEvent::VBlank(crtc) => state.on_drm_vblank(crtc, meta.take()),
                DrmEvent::Error(err) => error!("drm error: {err:?}"),
            })
            .map_err(|err| anyhow!("inserting the drm source: {err}"))?;

        let Backend::Udev(udev) = &mut self.backend else { unreachable!() };
        udev.gpu = Some(Gpu {
            node,
            render_node,
            renderer,
            manager,
            scanner: DrmScanner::new(),
            surfaces: HashMap::new(),
            texture_formats,
            _token: token,
        });
        info!(%node, %render_node, "using GPU {}", path.display());

        // Globals that depend on the renderer.
        let gpu = udev.gpu.as_mut().unwrap();
        let lb = &mut self.oppas;
        lb.shm_state.update_formats(gpu.renderer.shm_formats());
        let feedback = DmabufFeedbackBuilder::new(render_node.dev_id(), gpu.texture_formats.clone()).build()?;
        lb.dmabuf_state.create_global_with_default_feedback::<State>(&lb.display_handle, &feedback);
        lb.capture.dmabuf = Some(crate::capture::dmabuf_constraints(&gpu.renderer, render_node));
        lb.enable_explicit_sync(sync_device);

        self.scan_connectors();
        Ok(())
    }

    fn scan_connectors(&mut self) {
        let Some(udev) = self.udev() else { return };
        let Some(gpu) = &mut udev.gpu else { return };
        let events: Vec<DrmScanEvent> = match gpu.scanner.scan_connectors(gpu.manager.device()) {
            Ok(result) => result.iter().collect(),
            Err(err) => {
                warn!("scanning connectors failed: {err}");
                return;
            }
        };
        for event in events {
            match event {
                DrmScanEvent::Connected { connector, crtc: Some(crtc) } => self.connector_connected(connector, crtc),
                DrmScanEvent::Disconnected { crtc: Some(crtc), .. } => self.connector_disconnected(crtc),
                DrmScanEvent::Changed { connector, crtc: Some(crtc) } => {
                    self.connector_disconnected(crtc);
                    self.connector_connected(connector, crtc);
                }
                _ => (),
            }
        }
    }

    fn connector_connected(&mut self, connector: connector::Info, crtc: crtc::Handle) {
        let Backend::Udev(udev) = &mut self.backend else { return };
        let dh = udev.dh.clone();
        let Some(gpu) = &mut udev.gpu else { return };
        let lb = &mut self.oppas;
        let name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        let drm_device = gpu.manager.device();

        let info = display_info::for_connector(drm_device, connector.handle());
        let make = info.as_ref().and_then(|i| i.make()).unwrap_or_else(|| "Unknown".into());
        let model = info.as_ref().and_then(|i| i.model()).unwrap_or_else(|| "Unknown".into());
        let serial = info.as_ref().and_then(|i| i.serial()).unwrap_or_else(|| "Unknown".into());
        let description = format!("{make} {model} {serial}");
        let cfg: Option<OutputConfig> = lb.config.output_config(&name, &description).cloned();
        info!("connector {name}: {description}");

        if cfg.as_ref().and_then(|c| c.enabled) == Some(false) {
            info!("{name} is disabled in the config");
            return;
        }
        if is_non_desktop(drm_device, connector.handle()) {
            debug!("{name} is a non-desktop display (VR headset?), skipping");
            return;
        }

        let Some(drm_mode) = pick_mode(&connector, cfg.as_ref().and_then(|c| c.parsed_mode())) else {
            warn!("{name} has no modes");
            return;
        };
        let wl_mode = WlMode::from(drm_mode);
        let (phys_w, phys_h) = connector.size().unwrap_or((0, 0));
        let output = Output::new(
            name.clone(),
            PhysicalProperties {
                size: (phys_w as i32, phys_h as i32).into(),
                subpixel: connector.subpixel().into(),
                make,
                model,
                serial_number: serial,
            },
        );
        let global = output.create_global::<State>(&dh);
        let scale = cfg.as_ref().and_then(|c| c.scale).unwrap_or_else(|| guess_scale(wl_mode, (phys_w, phys_h)));
        let transform = cfg.as_ref().and_then(|c| c.transform.as_deref()).and_then(parse_transform).unwrap_or(Transform::Normal);
        let position = match cfg.as_ref().and_then(|c| c.position) {
            Some([x, y]) => (x, y).into(),
            None => {
                let right = lb
                    .outputs
                    .iter()
                    .map(|o| crate::wm::output_geometry(&o.output))
                    .map(|g| g.loc.x + g.size.w)
                    .max()
                    .unwrap_or(0);
                (right, 0).into()
            }
        };
        if let Some(preferred) = connector.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)) {
            output.set_preferred(WlMode::from(*preferred));
        }
        output.change_current_state(Some(wl_mode), Some(transform), Some(OutputScale::Fractional(scale)), Some(position));
        output.user_data().insert_if_missing(|| UdevOutputId { crtc });
        output.user_data().insert_if_missing(|| OutputDescription(description.clone()));

        let mut planes = match drm_device.planes(&crtc) {
            Ok(planes) => planes,
            Err(err) => {
                warn!("couldn't query planes of {name}: {err}");
                return;
            }
        };
        planes.overlay.clear();
        let gamma_size = drm_device.get_crtc(crtc).map(|c| c.gamma_length()).unwrap_or(0);

        let drm_output = match gpu.manager.lock().initialize_output::<GlesRenderer, OutputElements>(
            crtc,
            drm_mode,
            &[connector.handle()],
            &output,
            Some(planes),
            &mut gpu.renderer,
            &DrmOutputRenderElements::default(),
        ) {
            Ok(drm_output) => drm_output,
            Err(err) => {
                warn!("couldn't set up {name}: {err:?}");
                dh.remove_global::<State>(global);
                return;
            }
        };
        let setting = cfg.as_ref().and_then(|c| c.vrr).unwrap_or_default();
        let support = match drm_output.with_compositor(|c| c.vrr_supported(connector.handle())) {
            Ok(smithay::backend::drm::VrrSupport::Supported) => VrrSupport::Supported,
            Ok(smithay::backend::drm::VrrSupport::RequiresModeset) => VrrSupport::RequiresModeset,
            _ => VrrSupport::NotSupported,
        };
        // Plain `on` is set as the monitor comes up (a modeset anyway); on demand starts off.
        let mut enabled = false;
        if setting == VrrSetting::On && support != VrrSupport::NotSupported {
            match drm_output.with_compositor(|c| c.use_vrr(true)) {
                Ok(()) => enabled = true,
                Err(err) => warn!("couldn't set VRR on {name}: {err:?}"),
            }
        }
        if setting != VrrSetting::Off {
            info!("{name}: VRR {} (support: {})", setting.name(), support.name());
        }
        let vrr = VrrPolicy::new(setting, support, enabled);
        let feedback = drm_output.with_compositor(|c| {
            surface_dmabuf_feedback(gpu.render_node, gpu.texture_formats.clone(), c.surface())
        });

        gpu.surfaces.insert(
            crtc,
            OutputSurface {
                output: output.clone(),
                global,
                drm_output,
                connector: connector.handle(),
                feedback,
                gamma_size,
                vrr,
                vrr_submitted: false,
            },
        );
        let refresh = Duration::from_secs_f64(1000.0 / f64::from(wl_mode.refresh.max(1)));
        info!("{name}: {}x{}@{:.2} scale {scale} at {:?}", wl_mode.size.w, wl_mode.size.h, f64::from(wl_mode.refresh) / 1000.0, position);
        lb.add_output(output, Some(refresh));
    }

    fn connector_disconnected(&mut self, crtc: crtc::Handle) {
        let Backend::Udev(udev) = &mut self.backend else { return };
        let dh = udev.dh.clone();
        let Some(gpu) = &mut udev.gpu else { return };
        let Some(surface) = gpu.surfaces.remove(&crtc) else { return };
        info!("{} disconnected", surface.output.name());
        dh.remove_global::<State>(surface.global);
        let output = surface.output.clone();
        let _ = gpu.manager.lock().try_to_restore_modifiers::<GlesRenderer, OutputElements>(
            &mut gpu.renderer,
            &DrmOutputRenderElements::default(),
        );
        self.gamma_output_removed(&output);
        self.oppas.remove_output(&output);
    }
}

#[derive(Debug, Clone)]
struct OutputDescription(String);

pub fn output_description(output: &Output) -> String {
    output
        .user_data()
        .get::<OutputDescription>()
        .map(|d| d.0.clone())
        .unwrap_or_else(|| {
            let p = output.physical_properties();
            format!("{} {} {}", p.make, p.model, p.serial_number)
        })
}

fn node_matches(node: DrmNode, primary: DrmNode) -> bool {
    node == primary
        || node.node_with_type(NodeType::Render).and_then(Result::ok) == Some(primary)
        || primary.node_with_type(NodeType::Primary).and_then(Result::ok) == Some(node)
}

fn is_non_desktop(device: &DrmDevice, connector: connector::Handle) -> bool {
    let Ok(props) = device.get_properties(connector) else { return false };
    props
        .into_iter()
        .filter_map(|(handle, value)| Some((device.get_property(handle).ok()?, value)))
        .find(|(info, _)| info.name().to_str() == Ok("non-desktop"))
        .and_then(|(info, value)| info.value_type().convert_value(value).as_boolean())
        .unwrap_or(false)
}

fn pick_mode(
    connector: &connector::Info,
    wanted: Option<(i32, i32, Option<f64>)>,
) -> Option<smithay::reexports::drm::control::Mode> {
    let modes = connector.modes();
    let summary: Vec<(i32, i32, u32, bool)> = modes
        .iter()
        .map(|m| {
            let (w, h) = m.size();
            (i32::from(w), i32::from(h), m.vrefresh(), m.mode_type().contains(ModeTypeFlags::PREFERRED))
        })
        .collect();
    choose_mode(&summary, wanted).map(|i| modes[i])
}

/// Which of `modes` (width, height, refresh in Hz, preferred) to use: `wanted`'s size at its
/// refresh rate (or the highest), else the preferred mode's size at its highest refresh rate
/// (panels often mark 60 Hz preferred though they do 120), else the first.
fn choose_mode(modes: &[(i32, i32, u32, bool)], wanted: Option<(i32, i32, Option<f64>)>) -> Option<usize> {
    let at_size = |w: i32, h: i32, refresh: Option<f64>| {
        let matching = modes.iter().enumerate().filter(|(_, m)| m.0 == w && m.1 == h);
        let best = match refresh {
            Some(r) => matching.min_by(|(_, a), (_, b)| {
                (f64::from(a.2) - r).abs().total_cmp(&(f64::from(b.2) - r).abs())
            }),
            // The fastest; of equals, the preferred one.
            None => matching.max_by_key(|(_, m)| (m.2, m.3)),
        };
        best.map(|(i, _)| i)
    };
    if let Some((w, h, refresh)) = wanted {
        if let Some(i) = at_size(w, h, refresh) {
            return Some(i);
        }
        warn!("mode {w}x{h} not available, using the preferred one");
    }
    match modes.iter().find(|m| m.3) {
        Some(&(w, h, _, _)) => at_size(w, h, None),
        None => (!modes.is_empty()).then_some(0),
    }
}

/// A guess for outputs without a configured scale: aim for ~110 logical px per inch.
fn guess_scale(mode: WlMode, physical_mm: (u32, u32)) -> f64 {
    let (w_mm, _) = physical_mm;
    if w_mm == 0 {
        return 1.0;
    }
    let dpi = f64::from(mode.size.w) / (f64::from(w_mm) / 25.4);
    let scale = (dpi / 110.0 * 4.0).round() / 4.0;
    scale.clamp(1.0, 3.0)
}

fn parse_transform(s: &str) -> Option<Transform> {
    Some(match s {
        "normal" | "0" => Transform::Normal,
        "90" => Transform::_90,
        "180" => Transform::_180,
        "270" => Transform::_270,
        "flipped" => Transform::Flipped,
        "flipped-90" => Transform::Flipped90,
        "flipped-180" => Transform::Flipped180,
        "flipped-270" => Transform::Flipped270,
        other => {
            warn!("unknown transform `{other}`");
            return None;
        }
    })
}

/// A surface's dmabuf feedback on this output: everything the GPU can read for composited
/// windows (YUV video included, so decoded frames come as they are), and with a scanout tranche
/// first for the primary plane's formats, where a fullscreen window's buffer can go straight
/// to the screen. Overlay planes stay unused, so their formats aren't offered.
fn surface_dmabuf_feedback(
    render_node: DrmNode,
    texture_formats: FormatSet,
    surface: &DrmSurface,
) -> Option<OutputDmabufFeedback> {
    let plane_formats: FormatSet = surface.plane_info().formats.intersection(&texture_formats).copied().collect();
    let builder = DmabufFeedbackBuilder::new(render_node.dev_id(), texture_formats);
    let render = builder.clone().build().ok()?;
    let scanout_node = surface.device_fd().dev_id().ok()?;
    let scanout = builder
        .add_preference_tranche(scanout_node, zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout, plane_formats, 3u32..=6)
        .build()
        .ok()?;
    Some(OutputDmabufFeedback { render, scanout })
}

/// Applies the config's pointer/touchpad settings (and per-device overrides) to a device.
fn configure_device(device: &mut libinput::Device, config: &Config) {
    let input = &config.input;
    let touchpad = device.config_tap_finger_count() > 0;
    let name = device.name().to_string();
    let over = input.device.iter().find(|d| d.matches(&name));

    let profile = |p: AccelProfile| match p {
        AccelProfile::Flat => LiAccelProfile::Flat,
        AccelProfile::Adaptive => LiAccelProfile::Adaptive,
    };
    let (accel_profile, accel_speed, natural, left_handed, middle) = if touchpad {
        let t = &input.touchpad;
        (t.accel_profile, t.accel_speed, t.natural_scroll, t.left_handed, t.middle_emulation)
    } else {
        let p = &input.pointer;
        (p.accel_profile, p.accel_speed, p.natural_scroll, p.left_handed, p.middle_emulation)
    };
    let accel_profile = over.and_then(|o| o.accel_profile).or(accel_profile);
    let accel_speed = over.and_then(|o| o.accel_speed).or(accel_speed);
    let natural = over.and_then(|o| o.natural_scroll).or(natural);
    let left_handed = over.and_then(|o| o.left_handed).or(left_handed);

    // What isn't set goes back to libinput's default: the hub can take a setting out, and the
    // device mustn't keep the old one until the next login.
    if let Some(p) = accel_profile.map(profile).or_else(|| device.config_accel_default_profile()) {
        let _ = device.config_accel_set_profile(p);
    }
    if device.config_accel_is_available() {
        let speed = accel_speed.unwrap_or_else(|| device.config_accel_default_speed());
        let _ = device.config_accel_set_speed(speed.clamp(-1.0, 1.0));
    }
    if device.config_scroll_has_natural_scroll() {
        let natural = natural.unwrap_or_else(|| device.config_scroll_default_natural_scroll_enabled());
        let _ = device.config_scroll_set_natural_scroll_enabled(natural);
    }
    let _ = device.config_left_handed_set(left_handed.unwrap_or_else(|| device.config_left_handed_default()));
    let _ = device.config_middle_emulation_set_enabled(middle.unwrap_or_else(|| device.config_middle_emulation_default_enabled()));
    if touchpad {
        let t = &input.touchpad;
        let _ = device.config_tap_set_enabled(t.tap.unwrap_or_else(|| device.config_tap_default_enabled()));
        let _ = device.config_tap_set_drag_enabled(t.tap_and_drag.unwrap_or_else(|| device.config_tap_default_drag_enabled()));
        let lock = match t.drag_lock {
            Some(true) => libinput::DragLockState::EnabledTimeout,
            Some(false) => libinput::DragLockState::Disabled,
            None => device.config_tap_default_drag_lock_enabled(),
        };
        let _ = device.config_tap_set_drag_lock_enabled(lock);
        let dwt = t.dwt.or(t.disabled_while_typing).unwrap_or_else(|| device.config_dwt_default_enabled());
        let _ = device.config_dwt_set_enabled(dwt);
        let method = match t.click_method.as_deref() {
            Some("clickfinger") => Some(ClickMethod::Clickfinger),
            Some("button-areas") => Some(ClickMethod::ButtonAreas),
            _ => device.config_click_default_method(),
        };
        if let Some(method) = method {
            let _ = device.config_click_set_method(method);
        }
        let map = match t.tap_button_map.as_deref() {
            Some("lmr") => Some(TapButtonMap::LeftMiddleRight),
            Some("lrm") => Some(TapButtonMap::LeftRightMiddle),
            _ => device.config_tap_default_button_map(),
        };
        if let Some(map) = map {
            let _ = device.config_tap_set_button_map(map);
        }
    }
    let enabled = over.and_then(|o| o.enabled).unwrap_or(true);
    // A touchpad can go quiet while a mouse is plugged in (libinput tells them apart).
    let with_mouse = touchpad && input.touchpad.disable_with_mouse == Some(true);
    let mode = match (enabled, with_mouse) {
        (false, _) => SendEventsMode::DISABLED,
        (true, true) => SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE,
        (true, false) => SendEventsMode::ENABLED,
    };
    let _ = device.config_send_events_set_mode(mode);
}

pub fn init(
    event_loop: &EventLoop<'static, State>,
    dh: DisplayHandle,
    socket_name: std::ffi::OsString,
    config: Config,
    config_path: std::path::PathBuf,
) -> anyhow::Result<State> {
    let (session, notifier) = LibSeatSession::new().map_err(|err| anyhow!("couldn't open a seat session: {err}"))?;
    let seat = session.seat();

    let primary = match std::env::var("OPPAS_DRM_DEVICE") {
        Ok(path) => DrmNode::from_path(path)?,
        Err(_) => primary_gpu(&seat)?
            .and_then(|path| DrmNode::from_path(path).ok())
            .or_else(|| all_gpus(&seat).ok()?.into_iter().find_map(|p| DrmNode::from_path(p).ok()))
            .context("no GPU found")?,
    };
    info!(%primary, "primary GPU");

    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|()| anyhow!("libinput couldn't assign seat {seat}"))?;
    let libinput_backend = LibinputInputBackend::new(libinput.clone());

    let backend = UdevBackend { session, libinput: libinput.clone(), gpu: None, primary, devices: Vec::new(), dh: dh.clone() };
    let mut state = State::new(
        Backend::Udev(backend),
        dh,
        event_loop.handle(),
        event_loop.get_signal(),
        socket_name,
        config,
        config_path,
        None,
    );

    let monitor = UdevMonitor::new(&seat)?;
    let devices: Vec<(libc_dev, std::path::PathBuf)> =
        monitor.device_list().map(|(id, path)| (id, path.to_path_buf())).collect();
    for (id, path) in devices {
        let Ok(node) = DrmNode::from_dev_id(id) else { continue };
        if node_matches(node, primary) {
            state.add_gpu(node, &path).with_context(|| format!("setting up {}", path.display()))?;
            break;
        }
    }
    if state.udev().is_some_and(|u| u.gpu.is_none()) {
        anyhow::bail!("the primary GPU {primary} could not be opened");
    }

    let handle = event_loop.handle();
    handle
        .insert_source(monitor, |event, _, state| state.on_udev_event(event))
        .map_err(|err| anyhow!("inserting the udev source: {err}"))?;
    handle
        .insert_source(libinput_backend, |mut event, _, state| {
            match &mut event {
                InputEvent::DeviceAdded { device } => {
                    info!("input device: {} ({})", device.name(), crate::config::normalize_device_name(&device.name()));
                    configure_device(device, &state.oppas.config);
                    if device.has_capability(DeviceCapability::Keyboard)
                        && let Some(keyboard) = state.oppas.seat.get_keyboard()
                    {
                        device.led_update(keyboard.led_state().into());
                    }
                    if let Some(udev) = state.udev() {
                        udev.devices.push(device.clone());
                    }
                }
                InputEvent::DeviceRemoved { device } => {
                    if let Some(udev) = state.udev() {
                        udev.devices.retain(|d| d != device);
                    }
                }
                _ => (),
            }
            state.process_input_event(event);
        })
        .map_err(|err| anyhow!("inserting the libinput source: {err}"))?;
    handle
        .insert_source(notifier, move |event, _, state| match event {
            SessionEvent::PauseSession => {
                info!("session paused (VT switch)");
                // Another session's Bluetooth agent answers pairing requests meanwhile.
                state.oppas.services.send(ServiceCmd::Bluetooth(BluetoothCmd::Foreground(false)));
                libinput.suspend();
                if let Some(gpu) = state.udev().and_then(|u| u.gpu.as_mut()) {
                    gpu.manager.pause();
                }
            }
            SessionEvent::ActivateSession => {
                info!("session resumed");
                state.oppas.services.send(ServiceCmd::Bluetooth(BluetoothCmd::Foreground(true)));
                if let Err(err) = libinput.resume() {
                    error!("libinput resume failed: {err:?}");
                }
                if let Some(gpu) = state.udev().and_then(|u| u.gpu.as_mut()) {
                    if let Err(err) = gpu.manager.lock().activate(false) {
                        error!("reactivating the GPU failed: {err:?}");
                    }
                    for surface in gpu.surfaces.values_mut() {
                        surface.drm_output.reset_buffers();
                    }
                }
                state.scan_connectors();
                state.reapply_gamma();
                state.oppas.queue_redraw_all();
            }
        })
        .map_err(|err| anyhow!("inserting the session source: {err}"))?;
    Ok(state)
}

type libc_dev = smithay::reexports::rustix::fs::Dev;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_default_to_the_fastest_at_the_preferred_size() {
        // The laptop panel: 120 Hz listed first, 60 Hz marked preferred, and a smaller mode.
        let panel = [(2880, 1800, 120, false), (2880, 1800, 60, true), (1920, 1200, 144, false)];
        assert_eq!(choose_mode(&panel, None), Some(0));
        assert_eq!(choose_mode(&panel, Some((2880, 1800, Some(60.0)))), Some(1));
        assert_eq!(choose_mode(&panel, Some((1920, 1200, None))), Some(2));
        // A size it doesn't have: the default.
        assert_eq!(choose_mode(&panel, Some((3840, 2160, None))), Some(0));
        // Equal rates: the preferred one; nothing preferred: the first.
        assert_eq!(choose_mode(&[(1920, 1080, 60, false), (1920, 1080, 60, true)], None), Some(1));
        assert_eq!(choose_mode(&[(1024, 768, 60, false)], None), Some(0));
        assert_eq!(choose_mode(&[], None), None);
    }
}
