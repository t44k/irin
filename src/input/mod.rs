//! Input handling, shared by the libinput (DRM) and winit (nested) backends.

mod actions;
pub mod grabs;
mod keyboard;
pub mod pointer;
pub mod touch;
pub mod xkb;

use smithay::backend::input::{
    Event, GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent,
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

pub use pointer::{HitOwner, PointerHit};

use crate::config::action::Direction;
use crate::state::State;

/// What an input device is, as the Input page lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Touchpad,
}

/// A keyboard, mouse or touchpad plugged in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
}

/// What a device with these capabilities is: a pointer that also does gestures is a touchpad
/// (libinput gives only those gestures), one that doesn't a mouse; else a keyboard, if it is one.
pub fn device_kind(keyboard: bool, pointer: bool, gesture: bool) -> Option<DeviceKind> {
    match (pointer, gesture, keyboard) {
        (true, true, _) => Some(DeviceKind::Touchpad),
        (true, false, _) => Some(DeviceKind::Mouse),
        (false, _, true) => Some(DeviceKind::Keyboard),
        _ => None,
    }
}

impl State {
    /// Keyboards, mice and touchpads coming and going, for the Input page.
    fn input_device_changed<B: InputBackend>(&mut self, device: &B::Device, added: bool) {
        use smithay::backend::input::{Device, DeviceCapability as C};
        let id = device.id();
        self.oppas.input_devices.retain(|d| d.id != id);
        if added {
            let kind = device_kind(device.has_capability(C::Keyboard), device.has_capability(C::Pointer), device.has_capability(C::Gesture));
            if let Some(kind) = kind {
                self.oppas.input_devices.push(InputDevice { id, name: device.name(), kind });
            }
        }
        self.oppas.refresh_panel();
    }
}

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
    /// Once it's clear which way it goes: whether it moves the workspaces or boards under the
    /// fingers (sideways: along x), or runs its gesture when it ends.
    moving: Option<(bool, bool)>,
}

/// Distance (logical px) a captured swipe needs to trigger its action.
const SWIPE_THRESHOLD: f64 = 60.0;
/// How far a swipe goes before it's clear which way.
const SWIPE_DECIDE: f64 = 12.0;

impl State {
    pub fn process_input_event<B: InputBackend>(&mut self, event: InputEvent<B>) {
        // Touch on a monitor with touch off is nobody there.
        if self.touch_filtered(&event) {
            return;
        }
        // Closing the lid is not someone at the keyboard (opening it is, see `on_lid`).
        let is_activity = !matches!(
            event,
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. } | InputEvent::SwitchToggle { .. }
        );
        let screens_were_off = !self.oppas.monitors_active;
        if is_activity {
            self.oppas.note_activity();
            // Someone at the keyboard (not an app saying so): its backlight comes back.
            self.oppas.kbd_backlight_wake();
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
                let pointer = self.oppas.seat.get_pointer().unwrap();
                let ev = GesturePinchBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    fingers: event.fingers(),
                };
                pointer.gesture_pinch_begin(self, &ev);
            }
            InputEvent::GesturePinchUpdate { event } => {
                let pointer = self.oppas.seat.get_pointer().unwrap();
                let ev = PointerPinchUpdate {
                    time: event.time(),
                    delta: event.delta(),
                    scale: event.scale(),
                    rotation: event.rotation(),
                };
                pointer.gesture_pinch_update(self, &ev);
            }
            InputEvent::GesturePinchEnd { event } => {
                let pointer = self.oppas.seat.get_pointer().unwrap();
                let ev = GesturePinchEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    cancelled: event.cancelled(),
                };
                pointer.gesture_pinch_end(self, &ev);
            }
            InputEvent::GestureHoldBegin { event } => {
                let pointer = self.oppas.seat.get_pointer().unwrap();
                let ev = GestureHoldBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    fingers: event.fingers(),
                };
                pointer.gesture_hold_begin(self, &ev);
            }
            InputEvent::GestureHoldEnd { event } => {
                let pointer = self.oppas.seat.get_pointer().unwrap();
                let ev = GestureHoldEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time: event.time(),
                    cancelled: event.cancelled(),
                };
                pointer.gesture_hold_end(self, &ev);
            }
            InputEvent::TouchDown { event } => self.on_touch_down::<B>(event, screens_were_off),
            InputEvent::TouchMotion { event } => self.on_touch_motion::<B>(event),
            InputEvent::TouchUp { event } => self.touch_up(event.slot(), event.time()),
            InputEvent::TouchFrame { .. } => self.touch_frame(),
            InputEvent::TouchCancel { .. } => self.touch_cancel(),
            InputEvent::DeviceAdded { device } => {
                self.input_device_changed::<B>(&device, true);
                self.touch_device_changed::<B>(&device, true);
            }
            InputEvent::DeviceRemoved { device } => {
                self.input_device_changed::<B>(&device, false);
                self.touch_device_changed::<B>(&device, false);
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
        let captured = self.oppas.config.compiled.gestures.iter().any(|g| g.fingers == fingers);
        self.oppas.gesture.swipe = Some(Swipe { fingers, dx: 0.0, dy: 0.0, captured, moving: None });
        if !captured {
            let pointer = self.oppas.seat.get_pointer().unwrap();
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
        let captured = match &mut self.oppas.gesture.swipe {
            Some(swipe) => {
                swipe.dx += delta.x;
                swipe.dy += delta.y;
                swipe.captured
            }
            None => false,
        };
        if captured {
            self.swipe_moved(delta.x, delta.y);
            return;
        }
        if !captured {
            let pointer = self.oppas.seat.get_pointer().unwrap();
            let ev = PointerSwipeUpdate { time: event.time(), delta };
            pointer.gesture_swipe_update(self, &ev);
        }
    }

    /// A captured swipe moved: once it's clear which way, the workspaces or boards follow it
    /// (when that's what its gesture does).
    fn swipe_moved(&mut self, dx: f64, dy: f64) {
        let lb = &mut self.oppas;
        let Some(swipe) = &mut lb.gesture.swipe else { return };
        match swipe.moving {
            Some((true, sideways)) => lb.swipe_update(if sideways { dx } else { dy }),
            Some((false, _)) => {}
            None if swipe.dx.hypot(swipe.dy) >= SWIPE_DECIDE => {
                let sideways = swipe.dx.abs() >= swipe.dy.abs();
                let (fingers, so_far) = (swipe.fingers, if sideways { swipe.dx } else { swipe.dy });
                let started = match (crate::wm::swipe::swipe_axis(&lb.config, fingers, sideways), lb.active_output()) {
                    (Some((axis, sign)), Some(output)) => lb.swipe_begin(output, axis, sign, crate::wm::swipe::TOUCHPAD_DISTANCE),
                    _ => false,
                };
                if let Some(swipe) = &mut lb.gesture.swipe {
                    swipe.moving = Some((started, sideways));
                }
                if started {
                    lb.swipe_update(so_far);
                }
            }
            None => {}
        }
    }

    fn on_swipe_end<B: InputBackend>(&mut self, event: B::GestureSwipeEndEvent) {
        let Some(swipe) = self.oppas.gesture.swipe.take() else { return };
        if matches!(swipe.moving, Some((true, _))) {
            self.oppas.swipe_end(event.cancelled());
            return;
        }
        if !swipe.captured {
            let pointer = self.oppas.seat.get_pointer().unwrap();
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
            .oppas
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
}
