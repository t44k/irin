use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use smithay::backend::renderer::element::RenderElementStates;
use smithay::desktop::utils::{
    OutputPresentationFeedback, surface_presentation_feedback_flags_from_states,
    surface_primary_scanout_output, take_presentation_feedback_surface_tree,
    update_surface_primary_scanout_output,
};
use smithay::desktop::{PopupManager, layer_map_for_output};
use smithay::input::keyboard::{Keycode, XkbConfig};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{LoopHandle, LoopSignal};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Clock, Logical, Monotonic, Point, Serial};
use smithay::wayland::dmabuf::DmabufState;
use smithay::wayland::image_capture_source::{ImageCaptureSourceState, OutputCaptureSourceState, ToplevelCaptureSourceState};
use smithay::wayland::image_copy_capture::ImageCopyCaptureState;
use smithay::wayland::compositor::{CompositorClientState, CompositorState, SurfaceData};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::fractional_scale::{FractionalScaleManagerState, with_fractional_scale};
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::input_method::InputMethodManagerState;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::{ext_data_control, wlr_data_control};
use smithay::wayland::session_lock::{SessionLockManagerState, SessionLocker};
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use tracing::{info, warn};

use crate::backend::{Backend, RenderResult};
use crate::config::Config;
use crate::config::keys::ModKey;
use crate::cursor::CursorManager;
use crate::input::{GestureState, KeyRepeat};
use crate::protocols::ext_workspace::ExtWorkspaceState;
use crate::protocols::foreign_toplevel::ForeignToplevelState;
use crate::protocols::background_blur::BackgroundBlurState;
use crate::protocols::gamma_control::GammaControlState;
use crate::protocols::output_management::OutputManagementState;
use crate::render::Renderables;
use crate::render::anim::Animations;
use crate::wm::{FocusTarget, Mapped, OutputState, RedrawState, Unmapped, WindowId, Workspace, WorkspaceId, WorkspaceKind};

#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Set for clients that connected through a sandbox's socket (Flatpak): they don't see the
    /// globals that read or steer other apps (capture, toplevel lists, clipboard managers, …).
    pub security_context: Option<smithay::wayland::security_context::SecurityContext>,
}

/// Whether `client` may use the globals that read or steer other apps: not a sandboxed one.
pub fn client_is_privileged(client: &Client) -> bool {
    client.get_data::<ClientState>().is_none_or(|c| c.security_context.is_none())
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

pub struct State {
    pub backend: Backend,
    pub rini: Rini,
}

#[derive(Debug)]
pub enum LockState {
    Unlocked,
    /// Waiting until every output has shown a locked frame before confirming.
    Locking(SessionLocker),
    Locked,
    /// Locked with the built-in lock screen.
    Internal,
}

pub struct Rini {
    pub config: Config,
    pub config_path: PathBuf,
    pub mod_override: Option<ModKey>,
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    pub loop_signal: LoopSignal,
    pub socket_name: OsString,
    pub clock: Clock<Monotonic>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<State>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    pub ext_data_control_state: ext_data_control::DataControlState,
    pub session_lock_state: SessionLockManagerState,
    pub idle_notifier_state: IdleNotifierState<State>,
    pub idle_inhibit_state: IdleInhibitManagerState,
    pub idle_inhibitors: HashSet<WlSurface>,
    pub xdg_activation_state: XdgActivationState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub viewporter_state: ViewporterState,
    pub presentation_state: PresentationState,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub cursor_shape_state: CursorShapeManagerState,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub single_pixel_buffer_state: SinglePixelBufferState,
    pub dmabuf_state: DmabufState,
    pub image_capture_source_state: ImageCaptureSourceState,
    pub output_capture_source_state: OutputCaptureSourceState,
    pub toplevel_capture_source_state: ToplevelCaptureSourceState,
    pub image_copy_capture_state: ImageCopyCaptureState,
    pub capture: crate::capture::CaptureState,
    /// An `rini share-pick` waiting for the share picker's choice.
    pub share_pick: Option<crate::wm::share::PendingSharePick>,
    /// linux-drm-syncobj (explicit sync), when the GPU's driver can signal its sync points.
    pub syncobj_state: Option<smithay::wayland::drm_syncobj::DrmSyncobjState>,
    /// Clients whose blocked commits (FIFO barriers, timed commits) may go on now.
    pub blocker_clients: Vec<Client>,
    /// A sweep is coming for surfaces out of sight waiting on a barrier.
    pub pacing_sweep: bool,
    /// Outputs with a wake-up coming for a timed commit.
    pub commit_wakeups: HashSet<String>,
    /// The last choice made in the share picker, and when: asked again right after (a browser
    /// starts its share anew after its preview), the picker opens on it.
    pub last_share: Option<(crate::wm::share::ShareEntry, std::time::Instant)>,
    pub ext_workspace_state: ExtWorkspaceState,
    pub foreign_toplevel_state: ForeignToplevelState,
    pub gamma_state: GammaControlState,
    pub background_blur: BackgroundBlurState,
    pub output_management_state: OutputManagementState,

    pub seat: Seat<State>,
    pub popups: PopupManager,

    pub windows: Vec<Mapped>,
    pub unmapped: Vec<Unmapped>,
    pub workspaces: Vec<Workspace>,
    pub outputs: Vec<OutputState>,
    pub focused_output: Option<Output>,
    /// Logical keyboard focus; the seat's focus is derived from it.
    pub focus: FocusTarget,
    pub lock: LockState,
    pub monitors_active: bool,
    pub next_id: u64,

    pub cursor: CursorManager,
    pub cursor_status: CursorImageStatus,
    pub dnd_icon: Option<WlSurface>,
    /// Keys whose press triggered a bind; their releases are swallowed.
    pub suppressed_keys: HashSet<Keycode>,
    pub key_repeat: Option<KeyRepeat>,
    pub gesture: GestureState,
    /// Swallow the next release of this button (a thumbnail click).
    pub swallowed_button: Option<u32>,
    /// Whether the seat keymap currently comes from a virtual keyboard.
    pub virtual_keymap_active: bool,

    pub renderables: Renderables,
    /// The palette and the colors resolved from it and the config.
    pub theme: crate::theme::Theme,
    pub theme_worker: crate::theme::worker::ThemeWorker,
    pub wallpapers: crate::render::wallpaper::Wallpapers,
    pub sysinfo: crate::ui::sysinfo::SysInfo,
    /// The apps behind a System page graph, read while its flyout shows (`watch_procs`).
    pub procs: crate::ui::procs::Procs,
    /// The thread reading them: there only while a flyout shows them.
    pub procs_worker: Option<std::sync::mpsc::Sender<crate::ui::procs::ProcView>>,
    /// Which start of that thread readings belong to (a stopped one's are dropped).
    pub procs_generation: u64,
    pub launcher: crate::ui::launcher::Launcher,
    /// The indicator of where the next window opens.
    pub placing: crate::wm::placing::Placing,
    /// Tray icons' pixels as surfaces, and the drawn tray menu per output.
    pub tray_images: crate::rinimenu::traymenu::TrayImages,
    pub tray_menu_buffers: std::collections::HashMap<String, crate::ui::UiBuffer>,
    pub ws_menu_buffers: std::collections::HashMap<String, crate::ui::UiBuffer>,
    /// How the menu island and rail show, by output name (a change at runtime), and their hover
    /// expansion.
    pub rail: crate::wm::rail::RailState,
    pub icons: crate::ui::icons::IconCache,
    pub locker: crate::ui::lock::Locker,
    pub media: crate::ui::media::Media,
    /// The last input event, for the idle timeouts.
    pub last_activity: std::time::Instant,
    /// The idle timer, re-armed when its inputs change (see `rearm_idle_timer`).
    pub idle_timer: Option<smithay::reexports::calloop::RegistrationToken>,
    pub keep_awake: crate::power::KeepAwake,
    /// Media and calls keeping the session awake.
    pub awake: crate::power::awake::AwakeState,
    /// The input settings changed: libinput's devices get them on the next loop.
    pub input_changed: bool,
    /// A window or a gap between tiles being dragged by hand, on this workspace.
    pub dragging: Option<crate::input::grabs::Dragging>,
    /// A workspace to arrange once the events of this pass are in (a drag's many motions
    /// make one arrange, one configure).
    pub drag_arrange: Option<WorkspaceId>,
    /// The cursor rini shows itself, over the client's (resizing, moving).
    pub cursor_override: Option<smithay::input::pointer::CursorIcon>,
    /// A window whose opacity just changed, shown at it for a moment though it's focused.
    pub opacity_preview: Option<(WindowId, std::time::Instant)>,
    /// The cursor where the pointer rests (a floating window's edge, the line between tiles).
    pub hover_cursor: Option<smithay::input::pointer::CursorIcon>,
    /// The keyboard's layouts (xkb names) and which one is in use.
    pub kb_layout: (usize, Vec<String>),
    /// Keyboards, mice and touchpads plugged in, for the Input page.
    pub input_devices: Vec<crate::input::InputDevice>,
    /// The keyboard backlight's level before it went off for being idle.
    pub kbd_dimmed: Option<i32>,
    /// Its last level other than off (where its key turns it back on to).
    pub kbd_last_on: i32,
    /// A swipe moving the workspaces or the boards under the fingers.
    pub swipe: Option<crate::wm::swipe::Swipe>,
    /// The screens held still for a screenshot, and how many times they were.
    pub freeze: Option<crate::render::freeze::Freeze>,
    pub freeze_generation: u64,
    /// Night light: the override, what each monitor got, and its timer.
    pub night: crate::night::NightState,
    /// Touchscreens and the touches under way.
    pub touch: crate::input::touch::TouchState,
    /// The monitors as the Monitors page shows them.
    pub monitors_cx: crate::rinimenu::plugin::MonitorsCx,
    /// Idle sleep was asked for since the last input.
    pub sleep_requested: bool,
    /// The battery ran below `[idle] battery_sleep` while kept awake and the machine was sent to
    /// sleep; not again until it charges or climbs back above.
    pub battery_slept: bool,
    /// What logind was last told about our lock state.
    pub locked_hint: Option<bool>,
    /// Input before this doesn't wake the screens (they were just turned off on purpose).
    pub wake_grace_until: Option<std::time::Instant>,
    /// Sleep is waiting for the lock screen to be shown, until this deadline.
    pub sleep_wait: Option<std::time::Instant>,
    /// The menubar and its plugins.
    pub rinimenu: crate::rinimenu::Rinimenu,
    /// D-Bus services and what they last reported.
    pub services: crate::services::Services,
    pub services_state: crate::services::state::ServicesState,
    /// Notification pop-ups on the menubar card.
    pub notify_popups: crate::rinimenu::popups::Popups,
    /// The clipboard history, and the copy rini holds as the clipboard.
    pub clipboard: crate::clipboard::Clipboard,
    pub art: crate::services::art::ArtCache,
    pub weather: crate::services::weather::Weather,
    pub config_writer: crate::config::edit::ConfigWriter,
    /// Hashes of the config texts we wrote and haven't seen come back yet, oldest first: their
    /// reloads are skipped (once each, so going back to one by hand later still reloads).
    pub config_echo: Vec<u64>,
    /// What plugins asked for (and which plugin), carried out where `&mut State` is around.
    pub pending_effects: Vec<(Option<usize>, crate::rinimenu::plugin::Effect)>,
    pub animations: Animations,
    pub xwayland_display: Option<String>,
    /// Keyboard focus change computed by `refresh_focus`, applied where `&mut State` is around.
    pub pending_focus: Option<(Seat<State>, Option<WlSurface>, Serial)>,
    pub pending_warp: Option<Point<f64, Logical>>,
    /// The focused window the pointer last followed (or chose not to), for `mouse_follows_focus`.
    pub followed_focus: Option<WindowId>,
    /// The pointer moved the focus during this loop iteration (a click, or hovering with
    /// `focus_follows_mouse`): it's where the user wants it.
    pub focus_by_pointer: bool,
    /// The window the pointer is in, for `focus_follows_mouse`: the focus follows when the
    /// pointer enters another window, not on every move over one (so a board brought up with
    /// the keys keeps the window it remembers until the pointer goes into another).
    pub hover_window: Option<crate::wm::WindowId>,
    /// Windows by when they were last used on purpose (clicked, touched, typed into), the most
    /// recent first: the order Alt+Tab lists them in.
    pub interactions: Vec<WindowId>,
    /// Alt+Tab's windows or Super+Tab's boards over the blurred screen, while open (and while
    /// fading out).
    pub overlay: Option<crate::wm::overlay::Overlay>,
    /// The focused tile's cover growing over its neighbours (`expand`), until the keys go.
    pub expanding: Option<crate::wm::expand::Expanding>,
    /// Special workspaces waiting for the window their `spawn_on_empty` command opens.
    pub pending_spawn_targets: Vec<(WorkspaceId, std::time::Instant)>,
    /// Commands a special workspace starts with rini (`[[special]] autostart`): their session
    /// (the spawned shell's pid), the special workspace and when; their windows open there.
    pub pending_autostart: Vec<(u32, String, std::time::Instant)>,
    pub ipc_subscribers: Vec<std::os::unix::net::UnixStream>,
    pub ipc_last_snapshot: Option<serde_json::Value>,
}

impl State {
    pub fn new(
        backend: Backend,
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, State>,
        loop_signal: LoopSignal,
        socket_name: OsString,
        config: Config,
        config_path: PathBuf,
        mod_override: Option<ModKey>,
    ) -> State {
        let mut rini = Rini::new(
            &backend,
            display_handle,
            loop_handle,
            loop_signal,
            socket_name,
            config,
            config_path,
            mod_override,
        );
        rini.rearm_idle_timer();
        rini.rearm_night_timer();
        rini.request_theme();
        rini.services_state.weather = crate::services::weather::Weather::cached(&rini.config.weather());
        rini.refresh_weather();
        rini.sync_externals();
        State { backend, rini }
    }

    /// Runs after every event-loop dispatch: housekeeping, then at most one redraw per output.
    pub fn refresh_and_flush(&mut self) {
        self.rini.refresh();
        if std::mem::take(&mut self.rini.input_changed) {
            self.backend.input_changed(&self.rini.config);
        }
        if let Some(ws) = self.rini.drag_arrange.take() {
            self.rini.arrange_workspace(ws);
        }
        self.output_management_poll();
        self.apply_pending_focus();
        self.apply_pending_warp();
        // Input queued during this dispatch goes out now, not after the render.
        let _ = self.rini.display_handle.flush_clients();
        self.redraw_queued_outputs();
        // Commits that waited on a FIFO barrier or their time, released by this pass.
        self.flush_blocker_clients();
        if let Err(err) = self.rini.display_handle.flush_clients() {
            warn!("error flushing clients: {err}");
        }
    }

    pub fn redraw_queued_outputs(&mut self) {
        let queued: Vec<Output> = self
            .rini
            .outputs
            .iter()
            .filter(|o| o.redraw.is_queued())
            .map(|o| o.output.clone())
            .collect();
        for output in queued {
            self.redraw(&output);
        }
    }

    fn redraw(&mut self, output: &Output) {
        let Some(os) = self.rini.output_state(output) else {
            return;
        };
        let now = self.rini.clock.now().into();
        let target = os.frame_clock.next_presentation_time(now);

        // Commits timed for this frame go in first (also while the output is off, so their
        // clients go on).
        self.rini.release_commit_timers(output, target);
        self.flush_blocker_clients();

        let lit = self.rini.output_lit(output);
        let mut result = RenderResult::Skipped;
        if lit && self.backend.is_active() {
            self.rini.animations.advance(target);
            // The island's size this frame: the rail follows it, its pinned boards go with it.
            self.rini.follow_island(output);
            result = self.backend.render(&mut self.rini, output, target);
        }

        // Without real vblanks (nested, headless), a rendered frame counts as shown.
        let presents = !matches!(self.backend, Backend::Udev(_));
        let rini = &mut self.rini;
        let animating =
            rini.animations.is_running(output)
                || rini.menu_animating(output)
                || rini.placing_animating()
                || rini.rail_animating(output)
                || rini.overlay_animating(output);
        let locked = !matches!(rini.lock, LockState::Unlocked);
        let Some(os) = rini.output_state_mut(output) else {
            return;
        };
        os.animations_running = animating;
        if result != RenderResult::Skipped || !lit {
            os.lock_rendered = locked;
            if presents || !lit {
                os.lock_presented |= locked;
            }
        }
        if result != RenderResult::Submitted {
            // Keep frame callbacks paced at the refresh rate without submitting a frame.
            rini.queue_estimated_vblank_timer(output.clone(), target);
        }
        // Clients draw their next frame while this one waits for the vblank. Waiting for that
        // vblank instead would cost them the whole refresh whenever something else (the pointer,
        // another window, a timer) queued a redraw meanwhile. At most one per surface per refresh.
        rini.send_frame_callbacks(output);
        rini.schedule_commit_wakeup(output);
        rini.maybe_confirm_lock();
        rini.check_sleep_wait();
    }

    pub fn reload_config(&mut self) {
        // Our own settings writes coming back are already applied, each once; so is an older one
        // landing while a newer one is on its way (what's in memory is newer still).
        if let Ok(text) = std::fs::read_to_string(&self.rini.config_path) {
            let hash = crate::config::edit::text_hash(&text);
            if let Some(index) = self.rini.config_echo.iter().position(|h| *h == hash) {
                self.rini.config_echo.drain(..=index);
                return;
            }
        }
        match Config::load(&self.rini.config_path, self.rini.mod_override) {
            Ok(config) => {
                info!("config reloaded");
                // An action this build doesn't know (a config ahead of the running rini)
                // leaves out just that bind.
                if !config.compiled.problems.is_empty() {
                    crate::spawn::notify("rini: left out of the config", &config.compiled.problems.join("\n"));
                }
                self.rini.apply_config(config);
                self.backend.config_changed(&mut self.rini);
            }
            Err(err) => {
                warn!("config not reloaded: {err:#}");
                crate::spawn::notify("rini: config error", &format!("{err:#}"));
            }
        }
    }
}

impl Rini {
    #[allow(clippy::too_many_arguments)]
    fn new(
        backend: &Backend,
        dh: DisplayHandle,
        loop_handle: LoopHandle<'static, State>,
        loop_signal: LoopSignal,
        socket_name: OsString,
        config: Config,
        config_path: PathBuf,
        mod_override: Option<ModKey>,
    ) -> Rini {
        let clock = Clock::new();

        let compositor_state = CompositorState::new::<State>(&dh);
        let xdg_shell_state = XdgShellState::new::<State>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<State>(&dh);
        let layer_shell_state = WlrLayerShellState::new_with_filter::<State, _>(&dh, client_is_privileged);
        let shm_state = ShmState::new::<State>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<State>(&dh);
        let mut seat_state = SeatState::new();
        let data_device_state = DataDeviceState::new::<State>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<State>(&dh);
        let wlr_data_control_state =
            wlr_data_control::DataControlState::new::<State, _>(&dh, Some(&primary_selection_state), client_is_privileged);
        let ext_data_control_state =
            ext_data_control::DataControlState::new::<State, _>(&dh, Some(&primary_selection_state), client_is_privileged);
        let session_lock_state = SessionLockManagerState::new::<State, _>(&dh, client_is_privileged);
        let idle_notifier_state = IdleNotifierState::new(&dh, loop_handle.clone());
        let idle_inhibit_state = IdleInhibitManagerState::new::<State>(&dh);
        let xdg_activation_state = XdgActivationState::new::<State>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<State>(&dh);
        let viewporter_state = ViewporterState::new::<State>(&dh);
        let presentation_state = PresentationState::new::<State>(&dh, clock.id() as u32);
        let keyboard_shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<State>(&dh);
        let cursor_shape_state = CursorShapeManagerState::new::<State>(&dh);
        let foreign_toplevel_list_state = ForeignToplevelListState::new_with_filter::<State>(&dh, client_is_privileged);
        let single_pixel_buffer_state = SinglePixelBufferState::new::<State>(&dh);
        let ext_workspace_state = ExtWorkspaceState::new(&dh);
        let output_capture_source_state = OutputCaptureSourceState::new_with_filter::<State, _>(&dh, client_is_privileged);
        let toplevel_capture_source_state = ToplevelCaptureSourceState::new_with_filter::<State, _>(&dh, client_is_privileged);
        let image_copy_capture_state = ImageCopyCaptureState::new_with_filter::<State, _>(&dh, client_is_privileged);
        let foreign_toplevel_state = ForeignToplevelState::new(&dh);
        let gamma_state = GammaControlState::new(&dh);
        let background_blur = BackgroundBlurState::new(&dh);
        let output_management_state = OutputManagementState::new(&dh);
        TextInputManagerState::new::<State>(&dh);
        InputMethodManagerState::new::<State, _>(&dh, client_is_privileged);
        VirtualKeyboardManagerState::new::<State, _>(&dh, client_is_privileged);
        // Sandboxes (Flatpak) hand their apps sockets of their own, which get none of the above.
        smithay::wayland::security_context::SecurityContextState::new::<State, _>(&dh, client_is_privileged);
        PointerConstraintsState::new::<State>(&dh);
        if backend.has_relative_motion() {
            RelativePointerManagerState::new::<State>(&dh);
        }
        PointerGesturesState::new::<State>(&dh);
        // What a surface shows (video, a game): VRR comes on for it.
        smithay::wayland::content_type::ContentTypeState::new::<State>(&dh);
        // FIFO presentation and timed commits (Vulkan, browsers), paced by `pacing`.
        smithay::wayland::fifo::FifoManagerState::new::<State>(&dh);
        smithay::wayland::commit_timing::CommitTimingManagerState::new::<State>(&dh);

        let mut seat = seat_state.new_wl_seat(&dh, backend.seat_name());
        seat.add_pointer();
        let kb = &config.input.keyboard;
        let xkb = XkbConfig {
            rules: &kb.rules,
            model: &kb.model,
            layout: &kb.layout,
            variant: &kb.variant,
            options: (!kb.options.is_empty()).then(|| kb.options.clone()),
        };
        if let Err(err) = seat.add_keyboard(xkb, kb.repeat_delay, kb.repeat_rate) {
            warn!("bad keyboard config ({err:?}), using defaults");
            seat.add_keyboard(XkbConfig::default(), kb.repeat_delay, kb.repeat_rate)
                .expect("default keymap");
        }
        // Num Lock as configured, and the layouts for the island, once the loop runs.
        loop_handle.insert_idle(|state| {
            state.apply_numlock();
            state.rini.refresh_kb_layout();
        });

        let cursor = CursorManager::new(&config.general.cursor_theme, config.general.cursor_size);
        let config_keep_awake = config.idle.keep_awake;
        let (theme_worker, cached_palette) = crate::theme::worker::ThemeWorker::new(&loop_handle, &config);
        let theme = crate::theme::Theme::new(cached_palette.unwrap_or_else(crate::theme::Palette::builtin), &config);
        let wallpapers = crate::render::wallpaper::Wallpapers::new(&loop_handle);
        crate::rinimenu::start(&loop_handle);
        let icons = crate::ui::icons::IconCache::new(&loop_handle);
        let locker = crate::ui::lock::Locker::new(&loop_handle);
        let media = crate::ui::media::Media::new(&loop_handle);
        let headless = matches!(backend, Backend::Headless(_));
        let real = matches!(backend, Backend::Udev(_));
        let loop_handle_for_art = loop_handle.clone();
        let loop_handle_for_clipboard = loop_handle.clone();
        let notify = &config.notifications;
        // The saved notifications, so ids go on from theirs.
        let history = crate::rinimenu::history::load();
        let first_id = history.live.next_id;
        let services = crate::services::Services::start(
            &loop_handle,
            crate::services::ServicesMode::from_env(headless),
            real,
            notify.enabled.then_some((notify.take_over, first_id)),
        );

        let mut rini = Rini {
            config,
            config_path,
            mod_override,
            display_handle: dh,
            loop_handle,
            loop_signal,
            socket_name,
            clock,
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            wlr_data_control_state,
            ext_data_control_state,
            session_lock_state,
            idle_notifier_state,
            idle_inhibit_state,
            idle_inhibitors: HashSet::new(),
            xdg_activation_state,
            fractional_scale_state,
            viewporter_state,
            presentation_state,
            keyboard_shortcuts_inhibit_state,
            cursor_shape_state,
            foreign_toplevel_list_state,
            single_pixel_buffer_state,
            dmabuf_state: DmabufState::new(),
            image_capture_source_state: ImageCaptureSourceState::new(),
            output_capture_source_state,
            toplevel_capture_source_state,
            image_copy_capture_state,
            capture: Default::default(),
            share_pick: None,
            syncobj_state: None,
            blocker_clients: Vec::new(),
            pacing_sweep: false,
            commit_wakeups: HashSet::new(),
            last_share: None,
            ext_workspace_state,
            foreign_toplevel_state,
            gamma_state,
            background_blur,
            output_management_state,
            seat,
            popups: PopupManager::default(),
            windows: Vec::new(),
            unmapped: Vec::new(),
            workspaces: Vec::new(),
            outputs: Vec::new(),
            focused_output: None,
            focus: FocusTarget::None,
            lock: LockState::Unlocked,
            monitors_active: true,
            next_id: 1,
            cursor,
            cursor_status: CursorImageStatus::default_named(),
            dnd_icon: None,
            suppressed_keys: HashSet::new(),
            key_repeat: None,
            gesture: GestureState::default(),
            swallowed_button: None,
            virtual_keymap_active: false,
            renderables: Renderables::default(),
            theme,
            theme_worker,
            wallpapers,
            sysinfo: Default::default(),
            procs: Default::default(),
            procs_worker: None,
            procs_generation: 0,
            launcher: Default::default(),
            placing: Default::default(),
            tray_images: Default::default(),
            tray_menu_buffers: Default::default(),
            ws_menu_buffers: Default::default(),
            rail: Default::default(),
            icons,
            locker,
            media,
            last_activity: std::time::Instant::now(),
            idle_timer: None,
            keep_awake: config_keep_awake,
            awake: Default::default(),
            input_changed: false,
            dragging: None,
            drag_arrange: None,
            cursor_override: None,
            hover_cursor: None,
            opacity_preview: None,
            kb_layout: (0, Vec::new()),
            input_devices: Vec::new(),
            kbd_dimmed: None,
            kbd_last_on: 0,
            swipe: None,
            freeze: None,
            freeze_generation: 0,
            night: Default::default(),
            touch: Default::default(),
            monitors_cx: Default::default(),
            sleep_requested: false,
            battery_slept: false,
            locked_hint: None,
            wake_grace_until: None,
            sleep_wait: None,
            rinimenu: crate::rinimenu::Rinimenu::new(),
            services,
            services_state: Default::default(),
            notify_popups: Default::default(),
            clipboard: crate::clipboard::Clipboard::new(&loop_handle_for_clipboard),
            art: crate::services::art::ArtCache::new(&loop_handle_for_art),
            weather: crate::services::weather::Weather::new(&loop_handle_for_art),
            config_writer: crate::config::edit::ConfigWriter::new(),
            config_echo: Vec::new(),
            pending_effects: Vec::new(),
            animations: Animations::default(),
            xwayland_display: None,
            pending_focus: None,
            pending_warp: None,
            followed_focus: None,
            focus_by_pointer: false,
            hover_window: None,
            interactions: Vec::new(),
            overlay: None,
            expanding: None,
            pending_spawn_targets: Vec::new(),
            pending_autostart: Vec::new(),
            ipc_subscribers: Vec::new(),
            ipc_last_snapshot: None,
        };
        rini.restore_history(history);
        rini.restore_clipboard();
        rini
    }

    pub fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn insert_client(&mut self, stream: std::os::unix::net::UnixStream) {
        if let Err(err) = self.display_handle.insert_client(stream, Arc::new(ClientState::default())) {
            warn!("error adding wayland client: {err}");
        }
    }

    pub fn output_state(&self, output: &Output) -> Option<&OutputState> {
        self.outputs.iter().find(|o| &o.output == output)
    }

    pub fn output_state_mut(&mut self, output: &Output) -> Option<&mut OutputState> {
        self.outputs.iter_mut().find(|o| &o.output == output)
    }

    pub fn queue_redraw(&mut self, output: &Output) {
        if let Some(os) = self.output_state_mut(output) {
            os.redraw = std::mem::take(&mut os.redraw).queue();
        }
    }

    pub fn queue_redraw_all(&mut self) {
        for os in &mut self.outputs {
            os.redraw = std::mem::take(&mut os.redraw).queue();
        }
    }

    /// Housekeeping that runs once per event-loop iteration.
    pub fn refresh(&mut self) {
        self.popups.cleanup();
        let before = self.idle_inhibitors.len();
        self.idle_inhibitors.retain(|s| s.is_alive());
        if self.idle_inhibitors.len() != before {
            self.refresh_awake();
            self.rearm_idle_timer();
        }
        // Idle-notify clients (other lockers) hold off while the screen is kept on.
        let inhibited = !self.idle_inhibitors.is_empty()
            || self.keep_awake.holds_display()
            || self.awake.hold.as_ref().is_some_and(|h| h.kind.holds_display());
        self.idle_notifier_state.set_is_inhibited(inhibited);
        self.sync_locked_hint();
        if let CursorImageStatus::Surface(surface) = &self.cursor_status
            && !surface.is_alive()
        {
            self.cursor_status = CursorImageStatus::default_named();
        }
        if self.dnd_icon.as_ref().is_some_and(|s| !s.is_alive()) {
            self.dnd_icon = None;
        }
        self.overlay_tick();
        self.refresh_focus();
        self.follow_focus_with_pointer();
        self.read_on_focus();
        self.watch_workspaces();
        self.update_fingerprint();
        self.ext_workspace_refresh();
        self.foreign_toplevel_refresh();
        self.capture_refresh();
        self.ipc_broadcast();
        self.image_copy_capture_state.cleanup();
        self.prune_render_caches();
    }

    fn queue_estimated_vblank_timer(&mut self, output: Output, target: Duration) {
        let Some(os) = self.output_state_mut(&output) else {
            return;
        };
        match std::mem::take(&mut os.redraw) {
            RedrawState::WaitingForEstimatedVBlank(token)
            | RedrawState::WaitingForEstimatedVBlankAndQueued(token) => {
                os.redraw = RedrawState::WaitingForEstimatedVBlank(token);
                return;
            }
            _ => (),
        }
        let now: Duration = self.clock.now().into();
        let mut delay = target.saturating_sub(now);
        if delay.is_zero() {
            let os = self.output_state(&output).unwrap();
            delay = os.frame_clock.refresh_interval().unwrap_or(Duration::from_micros(16_667));
        }
        let timer_output = output.clone();
        let token = self
            .loop_handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                state.rini.on_estimated_vblank(&timer_output);
                TimeoutAction::Drop
            })
            .expect("inserting a timer");
        if let Some(os) = self.output_state_mut(&output) {
            os.redraw = RedrawState::WaitingForEstimatedVBlank(token);
        }
    }

    fn on_estimated_vblank(&mut self, output: &Output) {
        let Some(os) = self.output_state_mut(output) else {
            return;
        };
        os.frame_callback_sequence = os.frame_callback_sequence.wrapping_add(1);
        match std::mem::replace(&mut os.redraw, RedrawState::Idle) {
            RedrawState::WaitingForEstimatedVBlankAndQueued(_) => {
                os.redraw = RedrawState::Queued;
                return;
            }
            RedrawState::WaitingForEstimatedVBlank(_) => (),
            other => {
                warn!("unexpected redraw state at estimated vblank: {other:?}");
            }
        }
        if os.animations_running {
            self.queue_redraw(output);
        } else {
            self.send_frame_callbacks(output);
        }
    }

    /// Called by the DRM backend on a real vblank of a submitted frame.
    pub fn on_vblank(&mut self, output: &Output, presentation_time: Duration) {
        let Some(os) = self.output_state_mut(output) else {
            return;
        };
        os.frame_clock.presented(presentation_time);
        // The locked frame is on screen now, not just submitted.
        if os.submitted_locked {
            os.lock_presented = true;
        }
        let redraw_needed = match std::mem::replace(&mut os.redraw, RedrawState::Idle) {
            RedrawState::WaitingForVBlank { redraw_needed } => redraw_needed,
            other => {
                warn!("unexpected redraw state at vblank: {other:?}");
                false
            }
        };
        if redraw_needed || os.animations_running {
            self.queue_redraw(output);
        } else {
            self.send_frame_callbacks(output);
        }
        self.check_sleep_wait();
    }

    /// Bookkeeping after a frame was handed to the display.
    pub fn frame_submitted(&mut self, output: &Output) {
        let locked = self.is_locked();
        let Some(os) = self.output_state_mut(output) else { return };
        os.submitted_locked = locked;
        let previous = std::mem::replace(&mut os.redraw, RedrawState::WaitingForVBlank { redraw_needed: false });
        // The client buffers of this frame are latched, so new commits wait for the next
        // vblank: frame callbacks can go out now.
        os.frame_callback_sequence = os.frame_callback_sequence.wrapping_add(1);
        if let RedrawState::WaitingForEstimatedVBlankAndQueued(token) | RedrawState::WaitingForEstimatedVBlank(token) =
            previous
        {
            self.loop_handle.remove(token);
        }
    }

    /// Sends frame callbacks to the surfaces shown on `output`, at most one per surface per
    /// refresh cycle, and none to surfaces that aren't visible.
    pub fn send_frame_callbacks(&mut self, output: &Output) {
        let Some(os) = self.output_state(output) else {
            return;
        };
        let sequence = os.frame_callback_sequence;
        let now = self.clock.now();
        let now_dur: Duration = now.into();

        // FIFO barriers released as their surface's cycle opens; their clients go on after.
        let released = std::cell::RefCell::new(Vec::new());
        let should_send = |surface: &WlSurface, states: &SurfaceData| {
            if surface_primary_scanout_output(surface, states).as_ref() != Some(output) {
                return None;
            }
            throttle(output, sequence, surface, states, &released)
        };
        // Thumbnails are drawn from offscreen copies, so their surfaces have no primary scanout
        // output; they get callbacks at the thumbnail rate instead.
        let thumbnail_interval =
            Duration::from_secs_f64(1.0 / f64::from(self.config.layout.stage.thumbnail_fps.max(1)));
        let thumb_send = |surface: &WlSurface, states: &SurfaceData| throttle(output, sequence, surface, states, &released);
        // Windows of an app playing media or in a call get one every refresh wherever they are
        // (in the strip, a hidden tab, another workspace), so their video keeps going.
        let playing = self.media_pids();
        // Windows a capture waits for a frame of get one every refresh too, wherever they are.
        let captured = self.capture_pending_windows();

        if self.output_lit(output) {
            let visible: Vec<WorkspaceId> = self.visible_workspaces_on(output);
            // Behind a blurred special workspace, windows are only seen through an offscreen
            // copy, so they're never anyone's scanout surface; they get a callback every frame
            // all the same (a film behind the scratchpad keeps playing smoothly).
            let blurred = self
                .output_state(output)
                .filter(|os| os.special.is_some_and(|ws| self.special_blur(ws) > 0))
                .map(|os| os.workspace);
            // Behind Alt+Tab's or Super+Tab's overlay, everything is seen through its blur.
            let veiled = self.overlay_shown_on(output) > 0.0;
            for id in self.window_ids_on_workspaces(&visible) {
                let behind_blur =
                    veiled || (blurred.is_some() && self.window(id).is_some_and(|w| Some(w.workspace) == blurred));
                let thumbnail_only = self.is_thumbnail_only(id);
                let on_stage = self.is_on_stage(id);
                let Some(mapped) = self.window_mut(id) else { continue };
                let plays = mapped.pid.is_some_and(|pid| playing.contains(&pid)) || captured.contains(&id);
                if behind_blur || (plays && !on_stage) {
                    mapped.window.send_frame(output, now, None, thumb_send);
                } else if thumbnail_only {
                    // At most at the thumbnail rate, and only when this output redraws anyway:
                    // without media, a window in the strip draws little.
                    let due = mapped
                        .last_thumbnail_frame
                        .is_none_or(|last| now_dur.saturating_sub(last) >= thumbnail_interval);
                    if due {
                        mapped.last_thumbnail_frame = Some(now_dur);
                        mapped.window.send_frame(output, now, None, thumb_send);
                    }
                } else {
                    mapped.window.send_frame(output, now, None, should_send);
                }
            }
            // Workspaces of this output that aren't shown: only windows playing media or in a
            // call, and ones a capture waits for.
            let hidden: Vec<WindowId> = self
                .windows
                .iter()
                .filter(|w| !visible.contains(&w.workspace))
                .filter(|w| {
                    let plays = w.pid.is_some_and(|pid| playing.contains(&pid));
                    (plays && self.workspace_output(w.workspace).as_ref() == Some(output))
                        || (captured.contains(&w.id) && self.captured_window_output_of(w.id).as_ref() == Some(output))
                })
                .map(|w| w.id)
                .collect();
            for id in hidden {
                if let Some(mapped) = self.window(id) {
                    mapped.window.send_frame(output, now, None, thumb_send);
                }
            }
            // Windows out of sight that the overlay shows: at the thumbnail rate, so their
            // pictures there stay live.
            let listed: Vec<WindowId> = self
                .overlay_windows_on(output)
                .into_iter()
                .filter(|id| self.window(*id).is_some_and(|w| !visible.contains(&w.workspace) && !w.pid.is_some_and(|pid| playing.contains(&pid))))
                .collect();
            for id in listed {
                let Some(mapped) = self.window_mut(id) else { continue };
                let due = mapped.last_thumbnail_frame.is_none_or(|last| now_dur.saturating_sub(last) >= thumbnail_interval);
                if due {
                    mapped.last_thumbnail_frame = Some(now_dur);
                    mapped.window.send_frame(output, now, None, thumb_send);
                }
            }
            for layer in layer_map_for_output(output).layers() {
                layer.send_frame(output, now, None, should_send);
            }
        }
        if let Some(lock) = self.output_state(output).and_then(|o| o.lock_surface.clone()) {
            smithay::desktop::utils::send_frames_surface_tree(lock.wl_surface(), output, now, None, should_send);
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor_status {
            smithay::desktop::utils::send_frames_surface_tree(surface, output, now, None, should_send);
        }
        if let Some(icon) = &self.dnd_icon {
            smithay::desktop::utils::send_frames_surface_tree(icon, output, now, None, should_send);
        }
        self.blocker_clients.extend(released.take());
    }

    /// The processes of the media players playing now (MPRIS).
    pub fn playing_pids(&self) -> Vec<u32> {
        self.services_state
            .players
            .iter()
            .filter(|p| p.status == crate::services::state::PlaybackStatus::Playing)
            .filter_map(|p| p.pid)
            .collect()
    }

    /// Records which output each visible surface is mostly shown on (for frame callbacks and
    /// fractional scale) from the element states of the last render.
    pub fn update_primary_scanout_output(&mut self, output: &Output, states: &RenderElementStates) {
        let update = |surface: &WlSurface, data: &SurfaceData| {
            let primary = update_surface_primary_scanout_output(
                surface,
                output,
                data,
                None,
                states,
                smithay::backend::renderer::element::default_primary_scanout_output_compare,
            );
            if let Some(primary) = primary {
                with_fractional_scale(data, |fs| {
                    fs.set_preferred_scale(primary.current_scale().fractional_scale());
                });
            }
        };
        for mapped in &self.windows {
            mapped.window.with_surfaces(update);
        }
        for layer in layer_map_for_output(output).layers() {
            layer.with_surfaces(update);
        }
        if let Some(lock) = self.output_state(output).and_then(|o| o.lock_surface.clone()) {
            smithay::wayland::compositor::with_surface_tree_downward(
                lock.wl_surface(),
                (),
                |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                |surface, data, _| update(surface, data),
                |_, _, _| true,
            );
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor_status {
            smithay::wayland::compositor::with_surface_tree_downward(
                surface,
                (),
                |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                |surface, data, _| update(surface, data),
                |_, _, _| true,
            );
        }
    }

    /// Tells clients which buffer formats can be scanned out directly on `output`.
    pub fn send_dmabuf_feedback(
        &self,
        output: &Output,
        render: &smithay::wayland::dmabuf::DmabufFeedback,
        scanout: &smithay::wayland::dmabuf::DmabufFeedback,
        states: &RenderElementStates,
    ) {
        use smithay::backend::renderer::element::utils::select_dmabuf_feedback;
        let select = |surface: &WlSurface, _: &SurfaceData| select_dmabuf_feedback(surface, states, render, scanout);
        for mapped in &self.windows {
            if self.showing_output(mapped.workspace).as_ref() == Some(output) {
                mapped.window.send_dmabuf_feedback(output, surface_primary_scanout_output, select);
            }
        }
        for layer in layer_map_for_output(output).layers() {
            layer.send_dmabuf_feedback(output, surface_primary_scanout_output, select);
        }
    }

    pub fn take_presentation_feedback(
        &mut self,
        output: &Output,
        states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);
        for mapped in &self.windows {
            mapped.window.take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
            );
        }
        for layer in layer_map_for_output(output).layers() {
            layer.take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
            );
        }
        if let Some(lock) = self.output_state(output).and_then(|o| o.lock_surface.clone()) {
            take_presentation_feedback_surface_tree(
                lock.wl_surface(),
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
            );
        }
        feedback
    }

    /// Confirms a pending lock once every output has shown a locked frame.
    pub fn maybe_confirm_lock(&mut self) {
        if !matches!(self.lock, LockState::Locking(_)) {
            return;
        }
        let all_locked = self.outputs.iter().all(|o| o.lock_rendered || o.lid_off) || !self.monitors_active;
        if all_locked
            && let LockState::Locking(locker) = std::mem::replace(&mut self.lock, LockState::Locked)
        {
            locker.lock();
            info!("session locked");
        }
    }

    pub fn is_locked(&self) -> bool {
        !matches!(self.lock, LockState::Unlocked)
    }

    pub fn pointer_location(&self) -> Point<f64, smithay::utils::Logical> {
        self.seat.get_pointer().map(|p| p.current_location()).unwrap_or_default()
    }

    pub fn apply_config(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.config, config);
        if self.config.idle.battery_sleep != old.idle.battery_sleep {
            self.check_battery_sleep();
        }
        // A mode chosen with the gear (or a rule) applies to what's on screen at once.
        let (notify, before) = (&self.config.notifications, &old.notifications);
        if notify.app != before.app || notify.rule != before.rule {
            self.reapply_modes();
        }
        // Mice and touchpads get changed settings once the loop gets to it (the backend has them).
        if self.config.input != old.input {
            self.input_changed = true;
        }
        let kb = &self.config.input.keyboard;
        let was = &old.input.keyboard;
        // Only a different keymap is made again (it starts over on the first layout).
        let keymap_changed = (&kb.rules, &kb.model, &kb.layout, &kb.variant, &kb.options)
            != (&was.rules, &was.model, &was.layout, &was.variant, &was.options);
        if (kb.repeat_rate, kb.repeat_delay) != (was.repeat_rate, was.repeat_delay)
            && let Some(keyboard) = self.seat.get_keyboard()
        {
            keyboard.change_repeat_info(kb.repeat_rate, kb.repeat_delay);
        }
        if kb.numlock && !was.numlock {
            self.loop_handle.insert_idle(|state| state.apply_numlock());
        }
        if keymap_changed && self.seat.get_keyboard().is_some() {
            let xkb = XkbConfig {
                rules: &kb.rules,
                model: &kb.model,
                layout: &kb.layout,
                variant: &kb.variant,
                options: (!kb.options.is_empty()).then(|| kb.options.clone()),
            };
            // `set_xkb_config` needs `&mut State`; defer it to an idle callback.
            let xkb_owned = (
                xkb.rules.to_string(),
                xkb.model.to_string(),
                xkb.layout.to_string(),
                xkb.variant.to_string(),
                xkb.options.clone(),
            );
            self.loop_handle.insert_idle(move |state| {
                let Some(keyboard) = state.rini.seat.get_keyboard() else { return };
                let config = XkbConfig {
                    rules: &xkb_owned.0,
                    model: &xkb_owned.1,
                    layout: &xkb_owned.2,
                    variant: &xkb_owned.3,
                    options: xkb_owned.4.clone(),
                };
                let (active, layouts) = state.rini.kb_layout.clone();
                if let Err(err) = keyboard.set_xkb_config(state, config) {
                    warn!("bad keyboard config: {err:?}");
                }
                state.apply_numlock();
                // The same layouts (an option changed, say): the one in use stays in use.
                if active > 0 && crate::input::xkb::configured_layouts(&xkb_owned.2) == layouts {
                    state.keyboard_layout(crate::config::action::LayoutCmd::Index(active as u32));
                }
                state.rini.refresh_kb_layout();
            });
        }
        if self.config.general.cursor_theme != old.general.cursor_theme
            || self.config.general.cursor_size != old.general.cursor_size
        {
            self.cursor = CursorManager::new(&self.config.general.cursor_theme, self.config.general.cursor_size);
        }
        let blur = self.config.decoration.window_blur > 0;
        if blur != (old.decoration.window_blur > 0) {
            self.background_blur.set_enabled(blur);
        }
        let default_tiling = self.config.layout.default.clone();
        for ws in &mut self.workspaces {
            ws.strip.set_tiling(&default_tiling);
            if let WorkspaceKind::Special(name) = &ws.kind {
                ws.has_strip = self.config.special(name).strip;
            }
        }
        if self.config.ui.icon_theme != old.ui.icon_theme {
            self.icons.clear();
        }
        self.theme.update(None, &self.config);
        self.request_theme();
        if self.config.weather() != old.weather() {
            self.refresh_weather();
        }
        if self.config.plugins != old.plugins {
            self.sync_externals();
        }
        // The startup level only applies when it changed in the file; runtime changes stay.
        if self.config.idle.keep_awake != old.idle.keep_awake {
            self.set_keep_awake(self.config.idle.keep_awake);
        } else if self.config.idle.lock_before_sleep != old.idle.lock_before_sleep {
            self.apply_keep_awake();
        }
        self.animations.configure(&self.config.animations);
        self.rearm_idle_timer();
        self.rearm_night_timer();
        self.arrange_all();
        self.refresh_menu();
        self.queue_redraw_all();
    }
}

fn throttle(
    output: &Output,
    sequence: u32,
    surface: &WlSurface,
    states: &SurfaceData,
    released: &std::cell::RefCell<Vec<Client>>,
) -> Option<Output> {
    #[derive(Default)]
    struct LastFrame(std::cell::RefCell<Option<(Output, u32)>>);
    let last = states.data_map.get_or_insert(LastFrame::default);
    let mut last = last.0.borrow_mut();
    if let Some((last_output, last_sequence)) = &*last
        && last_output == output
        && *last_sequence == sequence
    {
        return None;
    }
    *last = Some((output.clone(), sequence));
    // A new cycle: the frame before has had its turn, so a FIFO barrier lets the next one in.
    crate::pacing::release_fifo(surface, states, released);
    Some(output.clone())
}

