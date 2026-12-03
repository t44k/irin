use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window, WindowSurfaceType,
    find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output,
};
use smithay::input::Seat;
use smithay::input::pointer::Focus;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::{wl_output, wl_seat};
use smithay::utils::{Rectangle, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};

use crate::input::grabs;
use crate::state::State;
use crate::wm::{Unmapped, output_geometry};

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.oppas.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // The initial configure goes out on the first commit, once the app id is known.
        let window = Window::new_wayland_window(surface);
        self.oppas.unmapped.push(Unmapped { window, target: None });
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let lb = &mut self.oppas;
        lb.unmapped.retain(|u| u.window.toplevel() != Some(&surface));
        if let Some(id) = lb.window_for_surface(surface.wl_surface()) {
            lb.unmap_window(id);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        if let Err(err) = self.oppas.popups.track_popup(PopupKind::from(surface)) {
            tracing::warn!("failed to track popup: {err}");
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        let Some(id) = self.oppas.window_for_surface(surface.wl_surface()) else { return };
        grabs::start_move(self, &seat, id, serial);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        let Some(id) = self.oppas.window_for_surface(surface.wl_surface()) else { return };
        grabs::start_resize(self, &seat, id, serial, edges.into());
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else { return };
        let Ok(mut grab) = self.oppas.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial) || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<wl_output::WlOutput>) {
        let lb = &mut self.oppas;
        match lb.window_for_surface(surface.wl_surface()) {
            Some(id) => lb.set_fullscreen(id, true),
            None => {
                if let Some(u) = lb.unmapped.iter_mut().find(|u| u.window.toplevel() == Some(&surface))
                    && let Some(target) = &mut u.target
                {
                    target.fullscreen = true;
                }
                surface.with_pending_state(|s| s.states.set(xdg_toplevel::State::Fullscreen));
                if surface.is_initial_configure_sent() {
                    surface.send_pending_configure();
                }
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        let lb = &mut self.oppas;
        if let Some(id) = lb.window_for_surface(surface.wl_surface()) {
            lb.set_fullscreen(id, false);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        let lb = &mut self.oppas;
        match lb.window_for_surface(surface.wl_surface()) {
            Some(id) if lb.config.general.allow_client_maximize => lb.set_maximized(id, true),
            // The request must be answered with a configure even when it changes nothing.
            _ if surface.is_initial_configure_sent() => {
                surface.send_configure();
            }
            _ => (),
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        let lb = &mut self.oppas;
        match lb.window_for_surface(surface.wl_surface()) {
            Some(id) if lb.window(id).is_some_and(|w| w.maximized) => lb.set_maximized(id, false),
            _ if surface.is_initial_configure_sent() => {
                surface.send_configure();
            }
            _ => (),
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.ids_changed(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.ids_changed(&surface);
    }
}

impl State {
    fn ids_changed(&mut self, surface: &ToplevelSurface) {
        let lb = &mut self.oppas;
        let Some(id) = lb.window_for_surface(surface.wl_surface()) else { return };
        let (app_id, title) = {
            let mapped = lb.window(id).unwrap();
            crate::wm::ops::toplevel_ids(&mapped.window)
        };
        if let Some(mapped) = lb.window_mut(id) {
            mapped.app_id = app_id;
            mapped.title = title;
        }
        // The rules looked before it had these, maybe (Chromium names its pop-outs late).
        lb.recheck_rules(id);
    }

    /// Keeps popups on screen: the target area is the output their root is shown on.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let lb = &self.oppas;
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else { return };

        // Root position in global coordinates, and the output it is on.
        let (root_origin, output): (smithay::utils::Point<i32, smithay::utils::Logical>, Option<Output>) =
            if let Some(id) = lb.window_for_surface(&root) {
                let rect = lb.placement(id).map(|p| p.rect.loc.to_i32_round()).unwrap_or_default();
                let output = lb.window(id).and_then(|w| lb.workspace_output(w.workspace));
                (rect, output)
            } else {
                let mut found = None;
                for os in &lb.outputs {
                    let map = layer_map_for_output(&os.output);
                    if let Some(layer) = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                        && let Some(geo) = map.layer_geometry(layer)
                    {
                        found = Some((output_geometry(&os.output).loc + geo.loc, Some(os.output.clone())));
                        break;
                    }
                }
                match found {
                    Some(found) => found,
                    None => return,
                }
            };
        let Some(output) = output else { return };
        let mut target: Rectangle<i32, smithay::utils::Logical> = output_geometry(&output);
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= root_origin;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
