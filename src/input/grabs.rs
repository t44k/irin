//! Interactive move and resize of floating windows.

use smithay::input::Seat;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, Focus, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use crate::state::State;
use crate::wm::WindowId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl From<xdg_toplevel::ResizeEdge> for Edges {
    fn from(edge: xdg_toplevel::ResizeEdge) -> Self {
        use xdg_toplevel::ResizeEdge as E;
        Edges {
            top: matches!(edge, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edge, E::Bottom | E::BottomLeft | E::BottomRight),
            left: matches!(edge, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edge, E::Right | E::TopRight | E::BottomRight),
        }
    }
}

enum Kind {
    Move { initial: Point<i32, Logical> },
    Resize { edges: Edges, initial: Rectangle<i32, Logical> },
}

pub struct WindowGrab {
    start_data: GrabStartData<State>,
    id: WindowId,
    kind: Kind,
}

/// Makes a tiled window float where it currently is, so it can be dragged.
fn ensure_floating(state: &mut State, id: WindowId) -> Option<Rectangle<i32, Logical>> {
    let lb = &mut state.oppas;
    let mapped = lb.window(id)?;
    if mapped.fullscreen {
        return None;
    }
    let floating = mapped.floating;
    // Moved or resized by hand: the window rules leave it be from now on.
    lb.placed_by_hand(id);
    if !floating {
        let rect = lb.placement(id)?.rect.to_i32_round();
        if let Some(w) = lb.window_mut(id) {
            w.float_rect = Some(rect);
        }
        lb.toggle_floating(id);
    }
    lb.window(id)?.float_rect
}

pub fn start_move(state: &mut State, seat: &Seat<State>, id: WindowId, serial: Serial) {
    let Some(pointer) = seat.get_pointer() else { return };
    if !pointer.has_grab(serial) {
        return;
    }
    let Some(start_data) = pointer.grab_start_data() else { return };
    let Some(rect) = ensure_floating(state, id) else { return };
    let grab = WindowGrab { start_data, id, kind: Kind::Move { initial: rect.loc } };
    pointer.set_grab(state, grab, serial, Focus::Clear);
}

pub fn start_resize(state: &mut State, seat: &Seat<State>, id: WindowId, serial: Serial, edges: Edges) {
    let Some(pointer) = seat.get_pointer() else { return };
    if !pointer.has_grab(serial) {
        return;
    }
    let Some(start_data) = pointer.grab_start_data() else { return };
    if !state.oppas.window(id).is_some_and(|w| w.floating) {
        return;
    }
    let Some(rect) = state.oppas.window(id).and_then(|w| w.float_rect) else { return };
    begin_resize(state, id);
    let grab = WindowGrab { start_data, id, kind: Kind::Resize { edges, initial: rect } };
    pointer.set_grab(state, grab, serial, Focus::Clear);
}

fn compositor_start_data(state: &State, button: u32) -> GrabStartData<State> {
    let pointer = state.oppas.seat.get_pointer().unwrap();
    GrabStartData { focus: None, button, location: pointer.current_location() }
}

pub fn start_move_with_button(state: &mut State, id: WindowId, button: u32, serial: Serial) {
    let Some(rect) = ensure_floating(state, id) else { return };
    let start_data = compositor_start_data(state, button);
    let pointer = state.oppas.seat.get_pointer().unwrap();
    let grab = WindowGrab { start_data, id, kind: Kind::Move { initial: rect.loc } };
    pointer.set_grab(state, grab, serial, Focus::Clear);
}

pub fn start_resize_with_button(
    state: &mut State,
    id: WindowId,
    button: u32,
    serial: Serial,
    pos: Point<f64, Logical>,
) {
    if !state.oppas.window(id).is_some_and(|w| w.floating) {
        return;
    }
    let Some(rect) = state.oppas.window(id).and_then(|w| w.float_rect) else { return };
    // Resize from the corner nearest to the pointer.
    let center = rect.to_f64().loc + rect.to_f64().size.downscale(2.0).to_point();
    let edges = Edges {
        left: pos.x < center.x,
        right: pos.x >= center.x,
        top: pos.y < center.y,
        bottom: pos.y >= center.y,
    };
    begin_resize(state, id);
    let start_data = compositor_start_data(state, button);
    let pointer = state.oppas.seat.get_pointer().unwrap();
    let grab = WindowGrab { start_data, id, kind: Kind::Resize { edges, initial: rect } };
    pointer.set_grab(state, grab, serial, Focus::Clear);
}

fn begin_resize(state: &mut State, id: WindowId) {
    if let Some(mapped) = state.oppas.window(id) {
        mapped.toplevel().with_pending_state(|s| s.states.set(xdg_toplevel::State::Resizing));
    }
}

impl WindowGrab {
    fn update(&self, state: &mut State, location: Point<f64, Logical>) {
        let delta = (location - self.start_data.location).to_i32_round::<i32>();
        let lb = &mut state.oppas;
        let Some(mapped) = lb.window(self.id) else { return };
        let ws = mapped.workspace;
        let new_rect = match &self.kind {
            Kind::Move { initial } => {
                let size = mapped.float_rect.map(|r| r.size).unwrap_or_default();
                Rectangle::new(*initial + delta, size)
            }
            Kind::Resize { edges, initial } => {
                let (min, max) = with_states(mapped.toplevel().wl_surface(), |states| {
                    let mut cached = states.cached_state.get::<SurfaceCachedState>();
                    let current = cached.current();
                    (current.min_size, current.max_size)
                });
                let clamp = |v: i32, lo: i32, hi: i32| {
                    let v = v.max(lo.max(50));
                    if hi > 0 { v.min(hi) } else { v }
                };
                let mut w = initial.size.w;
                let mut h = initial.size.h;
                if edges.left {
                    w -= delta.x;
                } else if edges.right {
                    w += delta.x;
                }
                if edges.top {
                    h -= delta.y;
                } else if edges.bottom {
                    h += delta.y;
                }
                let w = clamp(w, min.w, max.w);
                let h = clamp(h, min.h, max.h);
                let mut loc = initial.loc;
                if edges.left {
                    loc.x = initial.loc.x + initial.size.w - w;
                }
                if edges.top {
                    loc.y = initial.loc.y + initial.size.h - h;
                }
                Rectangle::new(loc, Size::from((w, h)))
            }
        };
        if let Some(w) = lb.window_mut(self.id) {
            w.float_rect = Some(new_rect);
        }
        lb.arrange_workspace(ws);
    }

    fn finish(&self, state: &mut State) {
        let lb = &mut state.oppas;
        if let Kind::Resize { .. } = self.kind
            && let Some(mapped) = lb.window(self.id)
        {
            let toplevel = mapped.toplevel().clone();
            toplevel.with_pending_state(|s| s.states.unset(xdg_toplevel::State::Resizing));
            toplevel.send_pending_configure();
        }
        // Re-focus whatever is under the pointer now.
        lb.refresh_focus();
    }
}

impl PointerGrab<State> for WindowGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        self.update(data, event.location);
    }

    fn relative_motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, None, event);
    }

    fn button(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, event: &ButtonEvent) {
        handle.button(data, event);
        if !handle.current_pressed().contains(&self.start_data.button) || handle.current_pressed().is_empty() {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, details: AxisFrame) {
        handle.axis(data, details)
    }

    fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GestureSwipeBeginEvent) {
        h.gesture_swipe_begin(d, e)
    }

    fn gesture_swipe_update(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GestureSwipeUpdateEvent) {
        h.gesture_swipe_update(d, e)
    }

    fn gesture_swipe_end(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GestureSwipeEndEvent) {
        h.gesture_swipe_end(d, e)
    }

    fn gesture_pinch_begin(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GesturePinchBeginEvent) {
        h.gesture_pinch_begin(d, e)
    }

    fn gesture_pinch_update(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GesturePinchUpdateEvent) {
        h.gesture_pinch_update(d, e)
    }

    fn gesture_pinch_end(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GesturePinchEndEvent) {
        h.gesture_pinch_end(d, e)
    }

    fn gesture_hold_begin(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GestureHoldBeginEvent) {
        h.gesture_hold_begin(d, e)
    }

    fn gesture_hold_end(&mut self, d: &mut State, h: &mut PointerInnerHandle<'_, State>, e: &GestureHoldEndEvent) {
        h.gesture_hold_end(d, e)
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut State) {
        self.finish(data);
    }
}
