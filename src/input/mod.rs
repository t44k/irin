//! Input handling, shared by the libinput (DRM) and winit (nested) backends.

mod actions;
pub mod grabs;
mod keyboard;
mod pointer;

use smithay::backend::input::{
    AbsolutePositionEvent, Event, GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent,
    InputBackend, InputEvent, TouchEvent,
};
use smithay::input::keyboard::Keycode;
use smithay::input::pointer::{
    GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent as PointerPinchUpdate, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent as PointerSwipeUpdate,
};
use smithay::reexports::calloop::RegistrationToken;
use smithay::utils::SERIAL_COUNTER;

pub use pointer::PointerHit;

use crate::config::action::Direction;
use crate::state::State;

pub struct KeyRepeat {
    pub keycode: Keycode,
    pub token: RegistrationToken,
}

#[derive(Debug, Default)]
pub struct GestureState {
    swipe: Option<Swipe>,
}

#[derive(Debug)]
struct Swipe {
    fingers: u32,
    dx: f64,
    dy: f64,
    /// Swipes with a compositor gesture for this finger count are not sent to clients.
    captured: bool,
}

/// Distance (logical px) a captured swipe needs to trigger its action.
const SWIPE_THRESHOLD: f64 = 60.0;

impl State {
    pub fn process_input_event<B: InputBackend>(&mut self, event: InputEvent<B>) {
        // Closing the lid is not someone at the keyboard (opening it is, see `on_lid`).
        let is_activity = !matches!(
            event,
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. } | InputEvent::SwitchToggle { .. }
        );
        if is_activity {
            self.lebedia.idle_notifier_state.notify_activity(&self.lebedia.seat);
            self.lebedia.last_activity = std::time::Instant::now();
            self.wake_monitors();
        }

        match event {
            InputEvent::Keyboard { event } => self.on_keyboard::<B>(event),
            InputEvent::PointerMotion { event } => self.on_pointer_motion::<B>(event),
            InputEvent::PointerMotionAbsolute { event } => self.on_pointer_motion_absolute::<B>(event),
            InputEvent::PointerButton { event } => self.on_pointer_button::<B>(event),
            InputEvent::PointerAxis { event } => self.on_pointer_axis::<B>(event),
            InputEvent::GestureSwipeBegin { event } => self.on_swipe_begin::<B>(event),
            InputEvent::GestureSwipeUpdate { event } => self.on_swipe_update::<B>(event),
            InputEvent::GestureSwipeEnd { event } => self.on_swipe_end::<B>(event),
            InputEvent::GesturePinchBegin { event } => {
                let pointer = self.lebedia.seat.get_pointer().unwrap();
                let ev = GesturePinchBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    fingers: event.fingers(),
                };
                pointer.gesture_pinch_begin(self, &ev);
            }
            InputEvent::GesturePinchUpdate { event } => {
                let pointer = self.lebedia.seat.get_pointer().unwrap();
                let ev = PointerPinchUpdate {
                    time: event.time(),
                    delta: event.delta(),
                    scale: event.scale(),
                    rotation: event.rotation(),
                };
                pointer.gesture_pinch_update(self, &ev);
            }
            InputEvent::GesturePinchEnd { event } => {
                let pointer = self.lebedia.seat.get_pointer().unwrap();
                let ev = GesturePinchEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    cancelled: event.cancelled(),
                };
                pointer.gesture_pinch_end(self, &ev);
            }
            InputEvent::GestureHoldBegin { event } => {
                let pointer = self.lebedia.seat.get_pointer().unwrap();
                let ev = GestureHoldBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    fingers: event.fingers(),
                };
                pointer.gesture_hold_begin(self, &ev);
            }
            InputEvent::GestureHoldEnd { event } => {
                let pointer = self.lebedia.seat.get_pointer().unwrap();
                let ev = GestureHoldEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    cancelled: event.cancelled(),
                };
                pointer.gesture_hold_end(self, &ev);
            }
            InputEvent::TouchDown { event } => self.on_touch_down::<B>(event),
            InputEvent::TouchMotion { event } => self.on_touch_motion::<B>(event),
            InputEvent::TouchUp { event } => {
                if let Some(touch) = self.lebedia.seat.get_touch() {
                    let ev = smithay::input::touch::UpEvent {
                        slot: event.slot(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                    };
                    touch.up(self, &ev);
                }
            }
            InputEvent::TouchFrame { .. } => {
                if let Some(touch) = self.lebedia.seat.get_touch() {
                    touch.frame(self);
                }
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = self.lebedia.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            InputEvent::SwitchToggle { event } => {
                use smithay::backend::input::{Switch, SwitchState, SwitchToggleEvent};
                if event.switch() == Some(Switch::Lid) {
                    self.on_lid(event.state() == SwitchState::On);
                }
            }
            _ => (),
        }

        self.apply_pending_focus();
        self.apply_pending_warp();
    }

    fn on_swipe_begin<B: InputBackend>(&mut self, event: B::GestureSwipeBeginEvent) {
        let fingers = event.fingers();
        let captured = self.lebedia.config.compiled.gestures.iter().any(|g| g.fingers == fingers);
        self.lebedia.gesture.swipe = Some(Swipe { fingers, dx: 0.0, dy: 0.0, captured });
        if !captured {
            let pointer = self.lebedia.seat.get_pointer().unwrap();
            let ev = GestureSwipeBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                fingers,
            };
            pointer.gesture_swipe_begin(self, &ev);
        }
    }

    fn on_swipe_update<B: InputBackend>(&mut self, event: B::GestureSwipeUpdateEvent) {
        let delta = event.delta();
        let captured = match &mut self.lebedia.gesture.swipe {
            Some(swipe) => {
                swipe.dx += delta.x;
                swipe.dy += delta.y;
                swipe.captured
            }
            None => false,
        };
        if !captured {
            let pointer = self.lebedia.seat.get_pointer().unwrap();
            let ev = PointerSwipeUpdate { time: event.time(), delta };
            pointer.gesture_swipe_update(self, &ev);
        }
    }

    fn on_swipe_end<B: InputBackend>(&mut self, event: B::GestureSwipeEndEvent) {
        let Some(swipe) = self.lebedia.gesture.swipe.take() else { return };
        if !swipe.captured {
            let pointer = self.lebedia.seat.get_pointer().unwrap();
            let ev = GestureSwipeEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                cancelled: event.cancelled(),
            };
            pointer.gesture_swipe_end(self, &ev);
            return;
        }
        if event.cancelled() || swipe.dx.hypot(swipe.dy) < SWIPE_THRESHOLD {
            return;
        }
        let direction = if swipe.dx.abs() >= swipe.dy.abs() {
            if swipe.dx < 0.0 { Direction::Left } else { Direction::Right }
        } else if swipe.dy < 0.0 {
            Direction::Up
        } else {
            Direction::Down
        };
        let action = self
            .lebedia
            .config
            .compiled
            .gestures
            .iter()
            .find(|g| g.fingers == swipe.fingers && g.direction == direction)
            .map(|g| g.action.clone());
        if let Some(action) = action {
            self.do_action(action, event.time());
        }
    }

    fn on_touch_down<B: InputBackend>(&mut self, event: B::TouchDownEvent) {
        let Some(touch) = self.lebedia.seat.get_touch() else { return };
        let Some(output) = self.lebedia.active_output() else { return };
        let geo = crate::wm::output_geometry(&output);
        let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
        let under = match self.lebedia.hit_test(pos) {
            PointerHit::Surface { surface, origin, .. } => Some((surface, origin)),
            _ => None,
        };
        let ev = smithay::input::touch::DownEvent {
            slot: event.slot(),
            location: pos,
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time(),
        };
        touch.down(self, under, &ev);
    }

    fn on_touch_motion<B: InputBackend>(&mut self, event: B::TouchMotionEvent) {
        let Some(touch) = self.lebedia.seat.get_touch() else { return };
        let Some(output) = self.lebedia.active_output() else { return };
        let geo = crate::wm::output_geometry(&output);
        let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
        let under = match self.lebedia.hit_test(pos) {
            PointerHit::Surface { surface, origin, .. } => Some((surface, origin)),
            _ => None,
        };
        let ev = smithay::input::touch::MotionEvent { slot: event.slot(), location: pos, time: event.time() };
        touch.motion(self, under, &ev);
    }
}
