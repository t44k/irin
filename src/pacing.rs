//! Presentation pacing for clients: wp_fifo barriers and wp_commit_timing deadlines.
//!
//! A FIFO client (Vulkan's FIFO present mode, a browser's) commits a frame that waits until the
//! one before it has been shown. The barrier it waits on is released when the surface's next
//! frame-callback cycle opens on its output: after a render, at a vblank, at an estimated one.
//! A commit for a given time is applied by the frame that would show it. A surface out of sight
//! isn't held up forever (the protocol lets it run free): a sweep lets it on once a second.
//!
//! Releasing a blocker means asking smithay to look at the client's blocked commits again,
//! which mustn't happen inside surface traversals: the clients go in a list, handled once the
//! loop's work is done.

use std::cell::RefCell;
use std::time::Duration;

use smithay::desktop::layer_map_for_output;
use smithay::desktop::utils::{surface_primary_scanout_output, with_surfaces_surface_tree};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{Monotonic, Time};
use smithay::wayland::commit_timing::CommitTimerBarrierStateUserData;
use smithay::wayland::compositor::{CompositorHandler, SurfaceData, with_states};
use smithay::wayland::fifo::FifoBarrierCachedState;

use crate::state::{Oppas, State};

/// How often surfaces out of sight are let on.
const SWEEP: Duration = Duration::from_secs(1);

/// Releases `surface`'s FIFO barrier, if it set one; its client goes in `released`.
pub fn release_fifo(surface: &WlSurface, states: &SurfaceData, released: &RefCell<Vec<Client>>) {
    let barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();
    if let Some(barrier) = barrier {
        barrier.signal();
        if let Some(client) = surface.client() {
            released.borrow_mut().push(client);
        }
    }
}

/// Releases `surface`'s commits timed up to `until`; its client goes in `released`. Returns its
/// next deadline after that.
fn release_timers(surface: &WlSurface, states: &SurfaceData, until: Duration, released: &RefCell<Vec<Client>>) -> Option<Duration> {
    let timers = states.data_map.get::<CommitTimerBarrierStateUserData>()?;
    let mut timers = timers.lock().unwrap();
    if timers.signal_until(Time::<Monotonic>::from(until))
        && let Some(client) = surface.client()
    {
        released.borrow_mut().push(client);
    }
    timers.next_deadline().map(|t| Time::<Monotonic>::from(t).into())
}

/// When to wake up so that a commit timed for `deadline` makes the frame before it, at
/// `refresh` per frame: a refresh early, now at the latest.
pub fn commit_timer_delay(deadline: Duration, now: Duration, refresh: Duration) -> Duration {
    deadline.saturating_sub(now).saturating_sub(refresh)
}

impl Oppas {
    /// Every surface `output` draws: the windows on its workspaces up, its layers, its lock
    /// surface, the cursor and a dragged icon.
    fn for_each_output_surface(&self, output: &Output, mut f: impl FnMut(&WlSurface, &SurfaceData)) {
        for id in self.window_ids_on_workspaces(&self.visible_workspaces_on(output)) {
            if let Some(mapped) = self.window(id) {
                mapped.window.with_surfaces(&mut f);
            }
        }
        for layer in layer_map_for_output(output).layers() {
            layer.with_surfaces(&mut f);
        }
        if let Some(lock) = self.output_state(output).and_then(|o| o.lock_surface.clone()) {
            with_surfaces_surface_tree(lock.wl_surface(), &mut f);
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor_status {
            with_surfaces_surface_tree(surface, &mut f);
        }
        if let Some(icon) = &self.dnd_icon {
            with_surfaces_surface_tree(icon, &mut f);
        }
    }

    /// Before rendering `output` for presentation at `target`: the commits timed for it are let
    /// in, so this frame shows them.
    pub fn release_commit_timers(&mut self, output: &Output, target: Duration) {
        let released = RefCell::new(Vec::new());
        self.for_each_output_surface(output, |surface, states| {
            release_timers(surface, states, target, &released);
        });
        self.blocker_clients.extend(released.into_inner());
    }

    /// After rendering `output`: a wake-up a refresh before the next timed commit on it.
    pub fn schedule_commit_wakeup(&mut self, output: &Output) {
        let mut next: Option<Duration> = None;
        self.for_each_output_surface(output, |_, states| {
            let deadline = states
                .data_map
                .get::<CommitTimerBarrierStateUserData>()
                .and_then(|t| t.lock().unwrap().next_deadline())
                .map(|t| Time::<Monotonic>::from(t).into());
            if let Some(deadline) = deadline {
                next = Some(next.map_or(deadline, |n: Duration| n.min(deadline)));
            }
        });
        let Some(deadline) = next else { return };
        let name = output.name();
        if !self.commit_wakeups.insert(name.clone()) {
            return;
        }
        let refresh = output
            .current_mode()
            .map_or(Duration::from_millis(16), |m| Duration::from_secs_f64(1000.0 / f64::from(m.refresh.max(1))));
        let now: Duration = self.clock.now().into();
        let delay = commit_timer_delay(deadline, now, refresh);
        let _ = self.loop_handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
            state.oppas.commit_wakeups.remove(&name);
            if let Some(output) = state.oppas.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == name) {
                state.oppas.queue_redraw(&output);
            }
            TimeoutAction::Drop
        });
    }

    /// After a commit of `surface`: a FIFO barrier set by a surface that isn't drawn would hold
    /// its next frame forever; the sweep lets it on.
    pub fn note_pacing_commit(&mut self, surface: &WlSurface) {
        if self.pacing_sweep {
            return;
        }
        let waits = with_states(surface, |states| {
            let barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.is_some();
            barrier && surface_primary_scanout_output(surface, states).is_none()
        });
        if !waits {
            return;
        }
        self.pacing_sweep = true;
        let _ = self.loop_handle.insert_source(Timer::from_duration(SWEEP), |_, _, state| {
            state.oppas.pacing_sweep = false;
            state.oppas.sweep_hidden();
            TimeoutAction::Drop
        });
    }

    /// Lets on the surfaces that aren't drawn anywhere: their FIFO barriers and the commits
    /// timed until now.
    fn sweep_hidden(&mut self) {
        let released = RefCell::new(Vec::new());
        let now: Duration = self.clock.now().into();
        for mapped in &self.windows {
            mapped.window.with_surfaces(|surface, states| {
                if surface_primary_scanout_output(surface, states).is_none() {
                    release_fifo(surface, states, &released);
                    release_timers(surface, states, now, &released);
                }
            });
        }
        self.blocker_clients.extend(released.into_inner());
    }
}

impl State {
    /// Lets smithay apply the commits that waited on blockers released meanwhile.
    pub fn flush_blocker_clients(&mut self) {
        if self.oppas.blocker_clients.is_empty() {
            return;
        }
        let clients = std::mem::take(&mut self.oppas.blocker_clients);
        let mut seen = std::collections::HashSet::new();
        let dh = self.oppas.display_handle.clone();
        for client in clients {
            if seen.insert(client.id()) {
                self.client_compositor_state(&client).blocker_cleared(self, &dh);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_commit_makes_the_frame_before_it() {
        let ms = Duration::from_millis;
        // Due in 50 ms at 60 Hz: wake 16.7 ms early.
        assert_eq!(commit_timer_delay(ms(1050), ms(1000), Duration::from_micros(16_667)), Duration::from_micros(33_333));
        // Due within a refresh, or past: now.
        assert_eq!(commit_timer_delay(ms(1010), ms(1000), ms(16)), Duration::ZERO);
        assert_eq!(commit_timer_delay(ms(900), ms(1000), ms(16)), Duration::ZERO);
    }
}
