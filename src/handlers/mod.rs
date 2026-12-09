//! smithay handler traits that don't need a module of their own.

mod compositor;
mod layer_shell;
mod session_lock;
mod xdg_shell;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::input::{Event, InputEvent, KeyState, KeyboardKeyEvent};
use smithay::delegate_dispatch2;
use smithay::desktop::{PopupKind, PopupManager};
use smithay::input::dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source};
use smithay::input::keyboard::{FilterResult, LedState};
use smithay::input::pointer::{CursorImageStatus, Focus, PointerHandle};
use smithay::input::tablet::TabletSeatHandler;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{get_parent, with_states};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelListHandler, ForeignToplevelListState};
use smithay::wayland::fractional_scale::{FractionalScaleHandler, with_fractional_scale};
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface as ImPopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{PointerConstraintsHandler, with_pointer_constraint};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::selection::data_device::{
    DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::{ext_data_control, wlr_data_control};
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::text_input::TextInputActivation;
use smithay::wayland::virtual_keyboard::{VirtualKeyboardBackend, VirtualKeyboardHandler, VirtualKeyboardSpecialEvent};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use tracing::warn;

use crate::state::State;

delegate_dispatch2!(State);

impl smithay::wayland::security_context::SecurityContextHandler for State {
    /// A sandbox (Flatpak) made a socket for its app: clients connecting through it are marked
    /// with the sandbox, which keeps the privileged globals out of their sight.
    fn context_created(
        &mut self,
        source: smithay::wayland::security_context::SecurityContextListenerSource,
        context: smithay::wayland::security_context::SecurityContext,
    ) {
        let inserted = self.rini.loop_handle.insert_source(source, move |stream, _, state| {
            let client = crate::state::ClientState { security_context: Some(context.clone()), ..Default::default() };
            if let Err(err) = state.rini.display_handle.insert_client(stream, std::sync::Arc::new(client)) {
                tracing::warn!("couldn't add a sandboxed client: {err}");
            }
        });
        if let Err(err) = inserted {
            tracing::warn!("couldn't listen on a sandbox's socket: {err}");
        }
    }
}

impl smithay::wayland::drm_syncobj::DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut smithay::wayland::drm_syncobj::DrmSyncobjState> {
        self.rini.syncobj_state.as_mut()
    }
}

/// What a window says it shows (wp_content_type): a game if any of its surfaces says so, else
/// video, else nothing in particular.
pub fn window_content_type(window: &smithay::desktop::Window) -> &'static str {
    use smithay::reexports::wayland_protocols::wp::content_type::v1::server::wp_content_type_v1::Type;
    use smithay::wayland::content_type::ContentTypeSurfaceCachedState;
    let Some(surface) = smithay::wayland::seat::WaylandFocus::wl_surface(window) else { return "none" };
    let mut found = "none";
    smithay::wayland::compositor::with_surface_tree_downward(
        &surface,
        (),
        |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
        |_, states, _| {
            let kind = match states.cached_state.get::<ContentTypeSurfaceCachedState>().current().content_type() {
                Type::Game => "game",
                Type::Video => "video",
                Type::Photo => "photo",
                _ => "none",
            };
            if kind == "game" || (kind == "video" && found != "game") || (kind == "photo" && found == "none") {
                found = kind;
            }
        },
        |_, _, _| true,
    );
    found
}

impl crate::state::Rini {
    /// Whether on-demand VRR is wanted on `output`: a fullscreen window shows (not mid-slide,
    /// not under an overlay or the lock), or the focused window on it says it's a game or a
    /// video.
    pub fn vrr_wanted(&self, output: &smithay::output::Output) -> bool {
        if self.is_locked() || self.overlay_shown_on(output) > 0.0 {
            return false;
        }
        let Some(os) = self.output_state(output) else { return false };
        let top = os.special.unwrap_or(os.workspace);
        let sliding = self.animations.workspace_slide(output).is_some() || self.animations.special_slide(output).is_some();
        if !sliding && self.workspace(top).is_some_and(|w| w.set().fullscreen.is_some()) {
            return true;
        }
        self.focused_window()
            .and_then(|id| self.window(id))
            .filter(|w| self.workspace_output(w.workspace).as_ref() == Some(output) && self.is_on_stage(w.id))
            .is_some_and(|w| matches!(window_content_type(&w.window), "game" | "video"))
    }

    /// Offers explicit sync (linux-drm-syncobj) through `device`, when its driver can turn sync
    /// points into eventfds: Vulkan and GL clients (games, browsers) then hand over each frame
    /// with a timeline point instead of the buffer's implicit fence.
    pub fn enable_explicit_sync(&mut self, device: smithay::backend::drm::DrmDeviceFd) {
        use smithay::wayland::drm_syncobj::{DrmSyncobjState, supports_syncobj_eventfd};
        if self.syncobj_state.is_some() || !supports_syncobj_eventfd(&device) {
            return;
        }
        self.syncobj_state = Some(DrmSyncobjState::new::<State>(&self.display_handle, device));
        tracing::info!("explicit sync (linux-drm-syncobj) on");
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.rini.shm_state
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.rini.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.rini.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.rini.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        // Called with the pointer's lock held (from inside `PointerHandle::motion`): asking the
        // pointer anything here, like its location, would deadlock.
        self.rini.cursor_status = image;
        self.rini.queue_redraw_all();
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, led_state: LedState) {
        self.backend.update_led_state(led_state);
    }
}

impl TabletSeatHandler for State {
    type ToolFocus = WlSurface;
}

impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.rini.data_device_state
    }
}

impl WaylandDndGrabHandler for State {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        self.rini.dnd_icon = icon;
        match type_ {
            GrabType::Pointer => {
                let pointer = seat.get_pointer().unwrap();
                let Some(start_data) = pointer.grab_start_data() else { return };
                let grab = DnDGrab::new_pointer(&self.rini.display_handle, start_data, source, seat);
                pointer.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => {
                let Some(touch) = seat.get_touch() else { return };
                let Some(start_data) = touch.grab_start_data() else { return };
                let grab = DnDGrab::new_touch(&self.rini.display_handle, start_data, source, seat);
                touch.set_grab(self, grab, serial);
            }
        }
    }
}

impl DndGrabHandler for State {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: Point<f64, Logical>,
    ) {
        self.rini.dnd_icon = None;
        self.rini.queue_redraw_all();
    }
}

impl SelectionHandler for State {
    /// The copy rini holds as the clipboard.
    type SelectionUserData = std::sync::Arc<crate::clipboard::Payload>;

    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        if ty == SelectionTarget::Clipboard {
            match source {
                Some(source) => self.rini.clipboard_copied(source.mime_types()),
                None => self.rini.clipboard_cleared(),
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        payload: &Self::SelectionUserData,
    ) {
        if ty == SelectionTarget::Clipboard {
            self.rini.clipboard_send(&mime_type, fd, payload);
        }
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.rini.primary_selection_state
    }
}

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut wlr_data_control::DataControlState {
        &mut self.rini.wlr_data_control_state
    }
}

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut ext_data_control::DataControlState {
        &mut self.rini.ext_data_control_state
    }
}

impl OutputHandler for State {}

impl XdgDecorationHandler for State {
    // Windows are tiled and get a compositor border, so ask clients not to draw decorations.
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecorationMode::ServerSide));
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecorationMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecorationMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn decoration_destroyed(&mut self, _toplevel: ToplevelSurface) {}
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let output = self
            .rini
            .window_for_surface(&root)
            .and_then(|id| self.rini.window(id))
            .and_then(|w| self.rini.workspace_output(w.workspace))
            .or_else(|| self.rini.active_output());
        if let Some(output) = output {
            with_states(&surface, |states| {
                with_fractional_scale(states, |fs| {
                    fs.set_preferred_scale(output.current_scale().fractional_scale());
                });
            });
        }
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.rini.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // Tokens tied to a recent input event of ours are valid; others are still issued, but
        // activating with them only marks the window urgent.
        let Some((serial, seat)) = data.serial else {
            return true;
        };
        if Seat::from_resource(&seat).as_ref() != Some(&self.rini.seat) {
            return false;
        }
        let keyboard = self.rini.seat.get_keyboard().and_then(|k| k.last_enter());
        let pointer = self.rini.seat.get_pointer().and_then(|p| p.last_enter());
        let _ = [keyboard, pointer].into_iter().flatten().any(|last| serial.is_no_older_than(&last));
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        let Some(id) = self.rini.window_for_surface(&surface) else { return };
        let recent = token_data.timestamp.elapsed().as_secs() < 10;
        // Tokens handed out with a notification's action count as the click they came from.
        let ours = self.rini.notify_popups.tokens.iter().any(|t| *t == *token);
        let from_user = token_data.serial.is_some() || ours;
        if recent && from_user {
            self.rini.focus_window(id);
        } else if let Some(w) = self.rini.window_mut(id) {
            w.urgent = true;
        }
    }
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.rini.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if pointer.current_focus().as_ref() == Some(surface) {
            with_pointer_constraint(surface, pointer, |constraint| {
                if let Some(constraint) = constraint {
                    constraint.activate();
                }
            });
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active()));
        if !active {
            return;
        }
        let Some(id) = self.rini.window_for_surface(surface) else { return };
        let Some(placement) = self.rini.placement(id) else { return };
        let Some(mapped) = self.rini.window(id) else { return };
        let origin = placement.rect.loc - mapped.window.geometry().loc.to_f64();
        pointer.set_location(origin + location);
    }
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.rini.idle_notifier_state
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        let media = self.rini.media_pids();
        self.rini.idle_inhibitors.insert(surface);
        self.rini.media_maybe_changed(media);
        self.rini.rearm_idle_timer();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        let media = self.rini.media_pids();
        self.rini.idle_inhibitors.remove(&surface);
        self.rini.media_maybe_changed(media);
        self.rini.rearm_idle_timer();
    }
}

impl TextInputActivation for State {}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: ImPopupSurface) {
        if let Err(err) = self.rini.popups.track_popup(PopupKind::from(surface)) {
            warn!("failed to track input method popup: {err}");
        }
    }

    fn dismiss_popup(&mut self, surface: ImPopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    fn popup_repositioned(&mut self, _surface: ImPopupSurface) {}

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.rini
            .window_for_surface(parent)
            .and_then(|id| self.rini.window(id))
            .map(|w| w.window.geometry())
            .unwrap_or_default()
    }
}

impl VirtualKeyboardHandler for State {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        let Some(keyboard) = self.rini.seat.get_keyboard() else { return };
        match event {
            InputEvent::DeviceAdded { device }
            | InputEvent::Special(VirtualKeyboardSpecialEvent::KeymapChanged { device }) => {
                if let Some(keymap) = device.keymap() {
                    match keyboard.set_keymap_from_keymap_file(self, keymap) {
                        Ok(()) => self.rini.virtual_keymap_active = true,
                        Err(err) => warn!("failed to apply virtual keyboard keymap: {err:?}"),
                    }
                }
            }
            InputEvent::Keyboard { event } => {
                // Injected keys go straight to the focused client, never to compositor binds.
                let serial = SERIAL_COUNTER.next_serial();
                let state: KeyState = event.state();
                keyboard.input::<(), _>(self, event.key_code(), state, serial, event.time(), |_, _, _| {
                    FilterResult::Forward
                });
            }
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            }) => {
                keyboard.with_xkb_state(self, |mut context| {
                    context.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group)
                });
            }
            _ => (),
        }
        self.rini.note_activity();
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.rini.foreign_toplevel_list_state
    }
}

impl crate::state::Rini {
    pub fn queue_redraw_pointer_output(&mut self) {
        let pos = self.pointer_location();
        match self.output_under(pos) {
            Some(output) => self.queue_redraw(&output),
            None => self.queue_redraw_all(),
        }
    }

    /// The output of a hidden window whose app plays media or is in a call: it gets frame
    /// callbacks there all the same, and its commits must keep that output's frame clock going.
    pub fn media_window_output(&self, root: &WlSurface) -> Option<Output> {
        let mapped = self.window(self.window_for_surface(root)?)?;
        let pid = mapped.pid?;
        if !self.media_pids().contains(&pid) {
            return None;
        }
        self.workspace_output(mapped.workspace)
    }

    /// The output a surface tree (window, layer, lock or popup root) is shown on.
    pub fn output_for_root(&self, root: &WlSurface) -> Option<Output> {
        if let Some(id) = self.window_for_surface(root) {
            return self.window(id).and_then(|w| self.showing_output(w.workspace));
        }
        for os in &self.outputs {
            let map = smithay::desktop::layer_map_for_output(&os.output);
            if map.layer_for_surface(root, smithay::desktop::WindowSurfaceType::TOPLEVEL).is_some() {
                return Some(os.output.clone());
            }
            if os.lock_surface.as_ref().is_some_and(|l| l.wl_surface() == root) {
                return Some(os.output.clone());
            }
        }
        None
    }
}
