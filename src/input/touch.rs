//! Touchscreens. A finger on an app's window or layer surface goes to it as touch (wl_touch).
//! On oppas's own things (the rail, the menu island, the hub, the launcher, tab bars), and
//! while the pointer is grabbed (an app's popup menu), the first finger acts as the mouse: a tap
//! clicks, a drag moves the pointer (hub sliders follow it), and over the hub's or the
//! launcher's lists it scrolls them instead.
//!
//! Each touchscreen is on one monitor (`[[input.device]] output`, else the built-in panel, else
//! the first), and a monitor's touch can be turned off (`[[output]] touch = false`).
//!
//! Three fingers (or as many as a `[[gesture]]` names) coming down together make a swipe: what
//! they were doing is cancelled, and when they lift, the way they went runs its gesture, as on a
//! touchpad.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Device, DeviceCapability, Event, InputBackend, InputEvent, InputTime,
    TouchEvent, TouchSlot,
};
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::output::Output;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use super::{HitOwner, PointerHit};
use crate::config::output_matches;
use crate::state::{Oppas, State};
use crate::wm::output_geometry;

const BTN_LEFT: u32 = 0x110;
/// How far (logical px) a finger acting as the mouse moves before it scrolls instead of clicking.
const SCROLL_SLOP: f64 = 10.0;
/// The fingers of a swipe come down within this time of the first.
const SWIPE_GATHER: Duration = Duration::from_millis(300);
/// How far (logical px) the fingers of a swipe move, together, for it to count.
const SWIPE_DISTANCE: f64 = 80.0;

/// Fingers swiping together.
#[derive(Debug, Clone)]
struct Swipe {
    fingers: u32,
    /// Where they came down together (the middle of them).
    start: Point<f64, Logical>,
    /// Each finger's last place, kept after it lifts.
    last: HashMap<TouchSlot, Point<f64, Logical>>,
    /// The ones still down.
    down: HashSet<TouchSlot>,
    /// Once it's clear which way it goes: whether the workspaces or boards follow it (and
    /// whether that's sideways), or it runs its gesture when the fingers lift.
    moving: Option<(bool, bool)>,
    /// How far along its axis the workspaces or boards have been moved so far.
    fed: f64,
}

fn middle(points: impl Iterator<Item = Point<f64, Logical>>) -> Point<f64, Logical> {
    let (sum, n) = points.fold((Point::from((0.0, 0.0)), 0.0), |(sum, n), p| (sum + p, n + 1.0));
    if n > 0.0 { Point::from((sum.x / n, sum.y / n)) } else { sum }
}

/// The way a swipe went, if it went far enough.
fn swipe_direction(moved: Point<f64, Logical>) -> Option<crate::config::action::Direction> {
    use crate::config::action::Direction;
    if moved.x.hypot(moved.y) < SWIPE_DISTANCE {
        return None;
    }
    Some(if moved.x.abs() >= moved.y.abs() {
        if moved.x < 0.0 { Direction::Left } else { Direction::Right }
    } else if moved.y < 0.0 {
        Direction::Up
    } else {
        Direction::Down
    })
}

/// The finger acting as the mouse.
#[derive(Debug, Clone, Copy)]
struct Emulated {
    slot: TouchSlot,
    start: Point<f64, Logical>,
    last: Point<f64, Logical>,
    /// It turned into a scroll (sideways or not), of the hub or the launcher.
    scroll: Option<Scroll>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scroll {
    Panel { sideways: bool },
    Launcher,
}

#[derive(Default)]
pub struct TouchState {
    /// Touchscreens by device id, with their names.
    pub devices: HashMap<String, String>,
    /// The monitor each finger came down on.
    slots: HashMap<TouchSlot, Output>,
    /// Fingers whose touches go to a client.
    real: HashSet<TouchSlot>,
    /// Touch events went to clients since the last frame.
    pending_frame: bool,
    emulated: Option<Emulated>,
    /// Fingers left out: on a monitor with touch off, waking the screens, or a second finger
    /// while one acts as the mouse.
    ignored: HashSet<TouchSlot>,
    /// The pointer is hidden until the mouse moves.
    pub hide_cursor: bool,
    /// Every finger down and where (for swipes), and when the first of them came down.
    points: HashMap<TouchSlot, Point<f64, Logical>>,
    first_down: Option<Instant>,
    swipe: Option<Swipe>,
}

/// The monitor a touchscreen is on, as an index into `outputs` (connector names and
/// descriptions): `configured` (`[[input.device]] output`) if it's connected, else the built-in
/// panel, else the first.
pub fn touch_output_index(configured: Option<&str>, outputs: &[(String, String)], lid_output: Option<&str>) -> Option<usize> {
    if let Some(matcher) = configured
        && let Some(index) = outputs.iter().position(|(name, desc)| output_matches(matcher, name, desc))
    {
        return Some(index);
    }
    outputs
        .iter()
        .position(|(name, _)| crate::power::lid::is_panel(name, lid_output))
        .or((!outputs.is_empty()).then_some(0))
}

/// Where on `output` (global logical coordinates) a touchscreen's position is, the monitor
/// turned as it is.
fn touch_position<B: InputBackend>(event: &impl AbsolutePositionEvent<B>, output: &Output) -> Point<f64, Logical> {
    let geo = output_geometry(output);
    let transform = output.current_transform();
    let size = transform.invert().transform_size(geo.size);
    transform.transform_point_in(event.position_transformed(size), &size.to_f64()) + geo.loc.to_f64()
}

impl Oppas {
    /// The monitor the touchscreen named `device` is on.
    pub fn touch_output(&self, device: &str) -> Option<Output> {
        let outputs: Vec<(String, String)> = self
            .outputs
            .iter()
            .map(|o| (o.output.name(), crate::backend::udev::output_description(&o.output)))
            .collect();
        let configured = self.config.device_config(device).and_then(|d| d.output.as_deref());
        let index = touch_output_index(configured, &outputs, self.config.idle.lid_output.as_deref())?;
        Some(self.outputs[index].output.clone())
    }

    /// Whether touch on `output` is used (`[[output]] touch`).
    pub fn touch_enabled(&self, output: &Output) -> bool {
        self.config.output_touch(&output.name(), &crate::backend::udev::output_description(output))
    }

    /// The pointer shows again: the mouse moved.
    pub fn show_cursor(&mut self) {
        if std::mem::take(&mut self.touch.hide_cursor) {
            self.queue_redraw_all();
        }
    }
}

impl State {
    /// Touchscreens coming and going: the seat has touch while there's one.
    pub(super) fn touch_device_changed<B: InputBackend>(&mut self, device: &B::Device, added: bool) {
        if added {
            if !device.has_capability(DeviceCapability::Touch) {
                return;
            }
            self.oppas.touch.devices.insert(device.id(), device.name());
            self.ensure_touch();
        } else {
            if self.oppas.touch.devices.remove(&device.id()).is_none() {
                return;
            }
            if self.oppas.touch.devices.is_empty() {
                self.touch_cancel();
                let mut seat = self.oppas.seat.clone();
                seat.remove_touch();
            }
        }
        // The Monitors page lists them.
        self.oppas.rearm_night_timer();
    }

    /// Gives the seat touch, if it hasn't got it yet.
    pub(super) fn ensure_touch(&mut self) {
        if self.oppas.seat.get_touch().is_none() {
            let mut seat = self.oppas.seat.clone();
            seat.add_touch();
        }
    }

    /// Touch events from a monitor with touch off, or of fingers left out: used up here, before
    /// they count as someone being there.
    pub(super) fn touch_filtered<B: InputBackend>(&mut self, event: &InputEvent<B>) -> bool {
        match event {
            InputEvent::TouchDown { event } => {
                let output = self.oppas.touch_output(&event.device().name());
                if output.as_ref().is_some_and(|o| self.oppas.touch_enabled(o)) {
                    return false;
                }
                self.oppas.touch.ignored.insert(event.slot());
                true
            }
            InputEvent::TouchMotion { event } => self.oppas.touch.ignored.contains(&event.slot()),
            InputEvent::TouchUp { event } => self.oppas.touch.ignored.remove(&event.slot()),
            _ => false,
        }
    }

    pub(super) fn on_touch_down<B: InputBackend>(&mut self, event: B::TouchDownEvent, screens_were_off: bool) {
        let slot = event.slot();
        // You can't see what you'd tap on a dark screen.
        if screens_were_off {
            self.oppas.touch.ignored.insert(slot);
            return;
        }
        let Some(output) = self.oppas.touch_output(&event.device().name()) else { return };
        let pos = touch_position::<B>(&event, &output);
        self.touch_down(slot, pos, event.time());
    }

    pub(super) fn on_touch_motion<B: InputBackend>(&mut self, event: B::TouchMotionEvent) {
        let slot = event.slot();
        let Some(output) = self.oppas.touch.slots.get(&slot).cloned() else { return };
        let pos = touch_position::<B>(&event, &output);
        self.touch_motion(slot, pos, event.time());
    }

    /// A finger down at `pos` (global logical coordinates).
    pub fn touch_down(&mut self, slot: TouchSlot, pos: Point<f64, Logical>, time: InputTime) {
        let lb = &mut self.oppas;
        let Some(output) = lb.output_under(pos) else { return };
        // Its moves are read on this monitor, whatever happens to it.
        lb.touch.slots.insert(slot, output.clone());
        if !lb.touch.hide_cursor {
            lb.touch.hide_cursor = true;
            lb.queue_redraw_all();
        }
        if self.swipe_finger_down(slot, pos, time) {
            return;
        }
        let lb = &mut self.oppas;
        // While a finger acts as the mouse, the others are left out.
        if lb.touch.emulated.is_some() {
            lb.touch.ignored.insert(slot);
            return;
        }
        let pointer = lb.seat.get_pointer().unwrap();
        // The hub, a tray menu and the launcher are modal (an overlay surface, slurp, is above
        // them); an app's popup menu grabs the pointer: the mouse handles them.
        let modal = !lb.overlay_at(pos)
            && (lb.oppmenu.panel.is_open() || lb.tray_menu_open() || lb.launcher.output.is_some() || lb.overlay_open());
        let hit = lb.hit_test(pos);
        let touch = lb.seat.get_touch();
        // Once a finger is on a client, the others go there too.
        let to_client = !lb.touch.real.is_empty() || (!modal && !pointer.is_grabbed() && matches!(hit, PointerHit::Surface { .. }));
        if let Some(touch) = touch
            && to_client
        {
            let focus = match hit {
                PointerHit::Surface { surface, origin, owner } => {
                    if let HitOwner::Window(id) = owner {
                        lb.note_interaction(id);
                    }
                    if lb.touch.real.is_empty() {
                        lb.focus_owner(&owner);
                        lb.focus_by_pointer = true;
                        lb.focused_output = Some(output);
                    }
                    Some((surface, origin))
                }
                _ => None,
            };
            lb.touch.real.insert(slot);
            lb.touch.pending_frame = true;
            touch.down(self, focus, &DownEvent { slot, location: pos, serial: SERIAL_COUNTER.next_serial(), time });
            self.apply_pending_focus();
            return;
        }
        lb.touch.emulated = Some(Emulated { slot, start: pos, last: pos, scroll: None });
        let under = lb.pointer_focus(pos);
        self.pointer_moved_to(pos, under, SERIAL_COUNTER.next_serial(), time);
        self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
    }

    /// A finger moved to `pos`.
    pub fn touch_motion(&mut self, slot: TouchSlot, pos: Point<f64, Logical>, time: InputTime) {
        let lb = &mut self.oppas;
        if let Some(point) = lb.touch.points.get_mut(&slot) {
            *point = pos;
        }
        if let Some(swipe) = lb.touch.swipe.as_mut().filter(|s| s.down.contains(&slot)) {
            swipe.last.insert(slot, pos);
            self.touch_swipe_moved();
            return;
        }
        if lb.touch.ignored.contains(&slot) {
            return;
        }
        if lb.touch.real.contains(&slot) {
            let Some(touch) = lb.seat.get_touch() else { return };
            lb.touch.pending_frame = true;
            // The focus stays the one it came down on.
            touch.motion(self, None, &MotionEvent { slot, location: pos, time });
            return;
        }
        let Some(emulated) = lb.touch.emulated.as_mut().filter(|e| e.slot == slot) else { return };
        let delta = pos - emulated.last;
        emulated.last = pos;
        let moved = pos - emulated.start;
        let (start, mut scroll) = (emulated.start, emulated.scroll);
        // Far enough from where it came down, over a list (and not dragging a slider): a scroll.
        if scroll.is_none() && !lb.oppmenu.panel.dragging() && moved.x.hypot(moved.y) > SCROLL_SLOP {
            let sideways = moved.x.abs() > moved.y.abs();
            scroll = if lb.panel_hit(start) && lb.panel_can_drag_scroll(start, sideways) {
                Some(Scroll::Panel { sideways })
            } else if lb.launcher_hit(start).is_some() && !sideways {
                Some(Scroll::Launcher)
            } else {
                None
            };
            if scroll.is_some() {
                lb.touch.emulated.as_mut().unwrap().scroll = scroll;
                lb.panel_cancel_press();
            }
        }
        match scroll {
            Some(Scroll::Panel { sideways }) => {
                lb.panel_drag_scroll(start, if sideways { delta.x } else { delta.y }, sideways);
            }
            // The launcher scrolls by rows (15 units each, as for a wheel click).
            Some(Scroll::Launcher) => lb.launcher_axis(-delta.y * 15.0 / crate::ui::launcher::ROW_H),
            None => {
                let under = lb.pointer_focus(pos);
                self.pointer_moved_to(pos, under, SERIAL_COUNTER.next_serial(), time);
            }
        }
    }

    /// A finger lifted.
    pub fn touch_up(&mut self, slot: TouchSlot, time: InputTime) {
        let lb = &mut self.oppas;
        lb.touch.slots.remove(&slot);
        lb.touch.points.remove(&slot);
        if lb.touch.points.is_empty() {
            lb.touch.first_down = None;
        }
        if lb.touch.swipe.as_ref().is_some_and(|s| s.down.contains(&slot)) {
            self.swipe_finger_up(slot, time);
            return;
        }
        let lb = &mut self.oppas;
        if lb.touch.ignored.remove(&slot) {
            return;
        }
        if lb.touch.real.remove(&slot) {
            let Some(touch) = lb.seat.get_touch() else { return };
            lb.touch.pending_frame = true;
            touch.up(self, &UpEvent { slot, serial: SERIAL_COUNTER.next_serial(), time });
            return;
        }
        if lb.touch.emulated.is_some_and(|e| e.slot == slot) {
            lb.touch.emulated = None;
            // After a scroll the press was let go of, so this clicks nothing.
            self.pointer_button(BTN_LEFT, ButtonState::Released, time);
        }
    }

    /// The end of a group of touch events.
    pub fn touch_frame(&mut self) {
        if std::mem::take(&mut self.oppas.touch.pending_frame)
            && let Some(touch) = self.oppas.seat.get_touch()
        {
            touch.frame(self);
        }
    }

    /// Calls off the touches clients have (`wl_touch.cancel`).
    fn cancel_client_touches(&mut self, time: InputTime) {
        let lb = &mut self.oppas;
        let real: Vec<(TouchSlot, Point<f64, Logical>)> =
            lb.touch.real.drain().filter_map(|slot| Some((slot, *lb.touch.points.get(&slot)?))).collect();
        lb.touch.pending_frame = false;
        let Some(touch) = lb.seat.get_touch() else { return };
        if real.is_empty() {
            return;
        }
        // Smithay sends a cancel only in place of a frame: each finger's place again first.
        for (slot, location) in real {
            touch.motion(self, None, &MotionEvent { slot, location, time });
        }
        touch.cancel(self);
    }

    /// The touchscreen gave up on the touches under way.
    pub fn touch_cancel(&mut self) {
        self.cancel_client_touches(InputTime::now());
        let lb = &mut self.oppas;
        lb.touch.ignored.clear();
        lb.touch.slots.clear();
        lb.touch.points.clear();
        lb.touch.first_down = None;
        if lb.touch.swipe.take().is_some_and(|s| matches!(s.moving, Some((true, _)))) {
            lb.swipe_end(true);
        }
        if self.oppas.touch.emulated.take().is_some() {
            self.oppas.panel_cancel_press();
            self.pointer_button(BTN_LEFT, ButtonState::Released, InputTime::now());
        }
    }

    /// Notes a finger coming down, for swipes: true when it's part of one now (and so used up).
    fn swipe_finger_down(&mut self, slot: TouchSlot, pos: Point<f64, Logical>, time: InputTime) -> bool {
        let lb = &mut self.oppas;
        let now = Instant::now();
        if lb.touch.points.is_empty() {
            lb.touch.first_down = Some(now);
        }
        lb.touch.points.insert(slot, pos);
        let fingers = lb.touch.points.len() as u32;
        let gathering = lb.touch.first_down.is_some_and(|first| now - first <= SWIPE_GATHER);
        let configured = |lb: &Oppas, n: u32| n >= 3 && lb.config.compiled.gestures.iter().any(|g| g.fingers == n);
        if let Some(swipe) = &mut lb.touch.swipe {
            // A swipe under way takes the fingers that join it; enough of them soon enough make
            // it a swipe with more fingers.
            swipe.last.insert(slot, pos);
            swipe.down.insert(slot);
            if gathering && fingers > swipe.fingers && configured(lb, fingers) {
                let swipe = lb.touch.swipe.as_mut().unwrap();
                swipe.fingers = fingers;
                swipe.start = middle(swipe.last.values().copied());
            }
            return true;
        }
        if !gathering || !configured(lb, fingers) {
            return false;
        }
        // The fingers came down together: whatever they started is called off.
        let slots: Vec<TouchSlot> = lb.touch.points.keys().copied().collect();
        self.cancel_client_touches(time);
        let lb = &mut self.oppas;
        for slot in &slots {
            lb.touch.ignored.remove(slot);
        }
        let emulated = lb.touch.emulated.take().is_some();
        lb.touch.swipe = Some(Swipe {
            fingers,
            start: middle(lb.touch.points.values().copied()),
            last: lb.touch.points.clone(),
            down: slots.into_iter().collect(),
            moving: None,
            fed: 0.0,
        });
        if emulated {
            lb.panel_cancel_press();
            self.pointer_button(BTN_LEFT, ButtonState::Released, time);
        }
        true
    }

    /// A swipe's fingers moved: once it's clear which way, the workspaces or boards follow them,
    /// a screen's width (or height) to one (when that's what its gesture does).
    fn touch_swipe_moved(&mut self) {
        let lb = &mut self.oppas;
        let Some(swipe) = &lb.touch.swipe else { return };
        let moved = middle(swipe.last.values().copied()) - swipe.start;
        let (moving, fed, fingers, start) = (swipe.moving, swipe.fed, swipe.fingers, swipe.start);
        let (sideways, started) = match moving {
            Some((true, sideways)) => (sideways, true),
            Some((false, _)) => return,
            None if moved.x.hypot(moved.y) >= SCROLL_SLOP => {
                let sideways = moved.x.abs() >= moved.y.abs();
                let started = match (crate::wm::swipe::swipe_axis(&lb.config, fingers, sideways), lb.output_under(start)) {
                    (Some((axis, sign)), Some(output)) => {
                        let size = output_geometry(&output).size;
                        let distance = f64::from(if sideways { size.w } else { size.h });
                        lb.swipe_begin(output, axis, sign, distance)
                    }
                    _ => false,
                };
                if let Some(swipe) = &mut lb.touch.swipe {
                    swipe.moving = Some((started, sideways));
                }
                if !started {
                    return;
                }
                (sideways, true)
            }
            None => return,
        };
        if started {
            let along = if sideways { moved.x } else { moved.y };
            if let Some(swipe) = &mut lb.touch.swipe {
                swipe.fed = along;
            }
            lb.swipe_update(along - fed);
        }
    }

    /// A finger of a swipe lifted; with the last of them, the swipe runs its gesture.
    fn swipe_finger_up(&mut self, slot: TouchSlot, time: InputTime) {
        let lb = &mut self.oppas;
        let Some(swipe) = lb.touch.swipe.as_mut() else { return };
        swipe.down.remove(&slot);
        if !swipe.down.is_empty() {
            return;
        }
        let swipe = lb.touch.swipe.take().unwrap();
        if matches!(swipe.moving, Some((true, _))) {
            lb.swipe_end(false);
            return;
        }
        let moved = middle(swipe.last.values().copied()) - swipe.start;
        let Some(direction) = swipe_direction(moved) else { return };
        let action = lb
            .config
            .compiled
            .gestures
            .iter()
            .find(|g| g.fingers == swipe.fingers && g.direction == direction)
            .map(|g| g.action.clone());
        if let Some(action) = action {
            self.do_action(action, time);
        }
    }

    /// `touch tap|down|move|up`: a finger as from a touchscreen, at global coordinates.
    pub fn touch_test(&mut self, kind: crate::config::action::TouchCmd) {
        use crate::config::action::TouchCmd;
        self.ensure_touch();
        let time = InputTime::now();
        let slot = |id: u32| TouchSlot::from(Some(id));
        let allowed = |state: &State, x: f64, y: f64| {
            state.oppas.output_under((x, y).into()).is_some_and(|o| state.oppas.touch_enabled(&o))
        };
        match kind {
            TouchCmd::Tap(x, y) => {
                if allowed(self, x, y) {
                    self.touch_down(slot(0), (x, y).into(), time);
                    self.touch_frame();
                    self.touch_up(slot(0), time);
                    self.touch_frame();
                }
            }
            TouchCmd::Down(id, x, y) => {
                if allowed(self, x, y) {
                    self.touch_down(slot(id), (x, y).into(), time);
                } else {
                    self.oppas.touch.ignored.insert(slot(id));
                }
                self.touch_frame();
            }
            TouchCmd::Move(id, x, y) => {
                self.touch_motion(slot(id), (x, y).into(), time);
                self.touch_frame();
            }
            TouchCmd::Up(id) => {
                self.touch_up(slot(id), time);
                self.touch_frame();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outputs(names: &[&str]) -> Vec<(String, String)> {
        names.iter().map(|n| (n.to_string(), format!("Maker {n} 123"))).collect()
    }

    #[test]
    fn swipes_need_distance_and_take_the_main_way() {
        use crate::config::action::Direction;
        assert_eq!(swipe_direction(Point::from((30.0, 40.0))), None);
        assert_eq!(swipe_direction(Point::from((-120.0, 30.0))), Some(Direction::Left));
        assert_eq!(swipe_direction(Point::from((10.0, 200.0))), Some(Direction::Down));
        assert_eq!(swipe_direction(Point::from((0.0, -90.0))), Some(Direction::Up));
        let m = middle([Point::from((0.0, 0.0)), Point::from((30.0, 0.0)), Point::from((0.0, 30.0))].into_iter());
        assert_eq!((m.x, m.y), (10.0, 10.0));
    }

    #[test]
    fn touchscreens_find_their_monitor() {
        // The built-in panel, wherever it is in the list.
        assert_eq!(touch_output_index(None, &outputs(&["DP-3", "eDP-1"]), None), Some(1));
        // Else the first.
        assert_eq!(touch_output_index(None, &outputs(&["DP-3", "HDMI-A-1"]), None), Some(0));
        assert_eq!(touch_output_index(None, &[], None), None);
        // Configured by connector or description; an absent one falls back.
        assert_eq!(touch_output_index(Some("HDMI-A-1"), &outputs(&["eDP-1", "HDMI-A-1"]), None), Some(1));
        assert_eq!(touch_output_index(Some("desc:maker hdmi"), &outputs(&["eDP-1", "HDMI-A-1"]), None), Some(1));
        assert_eq!(touch_output_index(Some("DP-9"), &outputs(&["DP-3", "eDP-1"]), None), Some(1));
        // `[idle] lid_output` says which is the panel.
        assert_eq!(touch_output_index(None, &outputs(&["eDP-1", "DP-3"]), Some("DP-3")), Some(1));
    }
}
