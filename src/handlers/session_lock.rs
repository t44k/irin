use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::utils::Size;
use smithay::wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker};

use crate::state::{LockState, State};
use crate::wm::output_geometry;

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.oppas.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        let lb = &mut self.oppas;
        tracing::info!("locking session");
        if lb.is_internally_locked() {
            // The built-in lock screen is up; dropping the locker tells the client it's finished.
            tracing::info!("already locked by the built-in lock screen");
            return;
        }
        if matches!(lb.lock, LockState::Locked) {
            // A new locker replacing one that died: the screen is already locked.
            confirmation.lock();
            return;
        }
        lb.lock = LockState::Locking(confirmation);
        lb.close_launcher();
        lb.close_panel();
        for os in &mut lb.outputs {
            os.lock_rendered = false;
        }
        if lb.outputs.is_empty() {
            lb.maybe_confirm_lock();
        }
        lb.queue_redraw_all();
    }

    fn unlock(&mut self) {
        let lb = &mut self.oppas;
        tracing::info!("unlocking session");
        lb.lock = LockState::Unlocked;
        for os in &mut lb.outputs {
            os.lock_surface = None;
        }
        lb.unlocked_by_user();
        lb.queue_redraw_all();
        lb.refresh_focus();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let lb = &mut self.oppas;
        let Some(output) = Output::from_resource(&output) else { return };
        let size = output_geometry(&output).size;
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((size.w.max(1) as u32, size.h.max(1) as u32)));
        });
        surface.send_configure();
        if let Some(os) = lb.output_state_mut(&output) {
            os.lock_surface = Some(surface);
        }
        lb.queue_redraw(&output);
        lb.refresh_focus();
    }
}
