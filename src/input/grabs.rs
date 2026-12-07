//! Interactive move and resize of floating windows, and dragging the splits between tiles.

use smithay::input::Seat;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, Focus, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use crate::layout::tiling::SplitHandle;
use crate::state::State;
use crate::wm::{WindowId, WorkspaceId};

/// Something on a workspace being dragged by hand: its windows follow without easing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dragging {
    pub ws: WorkspaceId,
}

impl Edges {
    /// The cursor for resizing from these edges.
    pub fn cursor(self) -> CursorIcon {
        match (self.top, self.bottom, self.left, self.right) {
            (true, _, true, _) | (_, true, _, true) => CursorIcon::NwseResize,
            (true, _, _, true) | (_, true, true, _) => CursorIcon::NeswResize,
            (_, _, true, _) | (_, _, _, true) => CursorIcon::EwResize,
            _ => CursorIcon::NsResize,
        }
    }
}

/// A drag starts on `id`'s workspace, with this cursor.
fn begin_drag(state: &mut State, id: WindowId, cursor: CursorIcon) {
    let lb = &mut state.oppas;
    if let Some(ws) = lb.window(id).map(|w| w.workspace) {
        lb.dragging = Some(Dragging { ws });
    }
    lb.cursor_override = Some(cursor);
}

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
    let (ws, app_id, title) = (mapped.workspace, mapped.app_id.clone(), mapped.title.clone());
    // Moved or resized by hand: the window rules leave it be from now on.
    lb.placed_by_hand(id);
    if !floating {
        // Dragged out of its tile: as big as it was, or the rules' optimal size around the
        // pointer.
        let tile = lb.placement(id)?.rect.to_i32_round();
        let area = lb.workspace_output(ws).and_then(|o| lb.output_state(&o)).map(|o| o.work_area).unwrap_or(tile);
        let rect = match lb.rule_float_size(&app_id, &title, area.size) {
            Some(size) => {
                let pointer = lb.seat.get_pointer().map(|p| p.current_location()).unwrap_or_default().to_i32_round::<i32>();
                Rectangle::new(pointer - Point::from((size.w / 2, size.h / 2)), size)
            }
            None => tile,
        };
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
    begin_drag(state, id, CursorIcon::Grabbing);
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
    begin_drag(state, id, edges.cursor());
    let grab = WindowGrab { start_data, id, kind: Kind::Resize { edges, initial: rect } };
    pointer.set_grab(state, grab, serial, Focus::Clear);
}

fn compositor_start_data(state: &State, button: u32) -> GrabStartData<State> {
    let pointer = state.oppas.seat.get_pointer().unwrap();
    GrabStartData { focus: None, button, location: pointer.current_location() }
}

pub fn start_move_with_button(state: &mut State, id: WindowId, button: u32, serial: Serial) {
    let Some(rect) = ensure_floating(state, id) else { return };
    begin_drag(state, id, CursorIcon::Grabbing);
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
    start_resize_edges(state, id, button, serial, edges);
}

/// Resizes a floating window from `edges` (grabbed just outside them, or the corner nearest the
/// pointer with Mod+right-drag).
pub fn start_resize_edges(state: &mut State, id: WindowId, button: u32, serial: Serial, edges: Edges) {
    if !state.oppas.window(id).is_some_and(|w| w.floating) {
        return;
    }
    let Some(rect) = state.oppas.window(id).and_then(|w| w.float_rect) else { return };
    state.oppas.placed_by_hand(id);
    begin_resize(state, id);
    begin_drag(state, id, edges.cursor());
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
        if lb.window(self.id).and_then(|w| w.float_rect) == Some(new_rect) {
            return;
        }
        if let Some(w) = lb.window_mut(self.id) {
            w.float_rect = Some(new_rect);
        }
        match self.kind {
            // A move only changes where it's drawn (clients don't know where they are): no
            // arrange until it's let go.
            Kind::Move { .. } => lb.set_float_placement(self.id, new_rect.to_f64()),
            // A resize is arranged (and configured) once per pass of events.
            Kind::Resize { .. } => lb.drag_arrange = Some(ws),
        }
    }

    fn finish(&self, state: &mut State) {
        let lb = &mut state.oppas;
        lb.dragging = None;
        lb.cursor_override = None;
        lb.drag_arrange = None;
        if let Some(ws) = lb.window(self.id).map(|w| w.workspace) {
            lb.arrange_workspace(ws);
        }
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

/// Dragging the lines between tiles: each split's line follows the pointer (both ways where two
/// lines cross), the tiles on both sides resizing.
pub struct SplitGrab {
    start_data: GrabStartData<State>,
    ws: WorkspaceId,
    /// Each split, and how far its line was from the pointer when taken.
    handles: Vec<(SplitHandle, f64)>,
}

pub fn start_split(state: &mut State, ws: WorkspaceId, handles: Vec<SplitHandle>, button: u32, serial: Serial, pos: Point<f64, Logical>) {
    let gap = state.oppas.config.layout.gaps_in;
    let Some(workspace) = state.oppas.workspace(ws) else { return };
    let tiling = &workspace.set().tiling;
    let taken: Vec<(SplitHandle, f64)> = handles
        .into_iter()
        .filter_map(|h| {
            let line = h.line(tiling.ratio_at(&h.path)?, gap);
            let offset = line - if h.horizontal { pos.x } else { pos.y };
            Some((h, offset))
        })
        .collect();
    if taken.is_empty() {
        return;
    }
    let cursor = crate::input::pointer::gap_cursor(&taken.iter().map(|(h, _)| h.clone()).collect::<Vec<_>>());
    let lb = &mut state.oppas;
    lb.dragging = Some(Dragging { ws });
    lb.cursor_override = Some(cursor);
    let start_data = compositor_start_data(state, button);
    let pointer = state.oppas.seat.get_pointer().unwrap();
    pointer.set_grab(state, SplitGrab { start_data, ws, handles: taken }, serial, Focus::Clear);
}

/// Mod+right-drag on a tile: the lines beside it toward the pointer (its right or left edge, its
/// bottom or top one) follow the pointer, so that corner of the tile does.
pub fn start_tile_resize(state: &mut State, id: WindowId, button: u32, serial: Serial, pos: Point<f64, Logical>) {
    let lb = &state.oppas;
    let Some(ws) = lb.window(id).map(|w| w.workspace) else { return };
    let Some(rect) = lb.placement(id).map(|p| p.rect) else { return };
    let Some(workspace) = lb.workspace(ws) else { return };
    let (gap, area) = (lb.config.layout.gaps_in, workspace.tiling_area);
    let tiling = &workspace.set().tiling;
    let (right, bottom) = (pos.x >= rect.loc.x + rect.size.w / 2.0, pos.y >= rect.loc.y + rect.size.h / 2.0);
    let inside_y = pos.y.clamp(rect.loc.y + 1.0, rect.loc.y + rect.size.h - 1.0);
    let inside_x = pos.x.clamp(rect.loc.x + 1.0, rect.loc.x + rect.size.w - 1.0);
    let x = if right { rect.loc.x + rect.size.w + gap / 2.0 } else { rect.loc.x - gap / 2.0 };
    let y = if bottom { rect.loc.y + rect.size.h + gap / 2.0 } else { rect.loc.y - gap / 2.0 };
    let mut handles: Vec<SplitHandle> = tiling.splits_at(area, gap, (x, inside_y).into(), 1.0).into_iter().filter(|h| h.horizontal).collect();
    handles.extend(tiling.splits_at(area, gap, (inside_x, y).into(), 1.0).into_iter().filter(|h| !h.horizontal));
    start_split(state, ws, handles, button, serial, pos);
}

impl SplitGrab {
    fn update(&self, state: &mut State, location: Point<f64, Logical>) {
        let lb = &mut state.oppas;
        let gap = lb.config.layout.gaps_in;
        let Some(workspace) = lb.workspace_mut(self.ws) else { return };
        let tiling = &mut workspace.set_mut().tiling;
        let mut changed = false;
        for (handle, offset) in &self.handles {
            let line = if handle.horizontal { location.x } else { location.y } + offset;
            let ratio = handle.ratio_for(line, gap);
            if tiling.ratio_at(&handle.path).is_some_and(|r| (r - ratio).abs() > 1e-4) {
                changed |= tiling.set_ratio(&handle.path, ratio);
            }
        }
        if changed {
            lb.drag_arrange = Some(self.ws);
        }
    }

    fn finish(&self, state: &mut State) {
        let lb = &mut state.oppas;
        lb.dragging = None;
        lb.cursor_override = None;
        lb.drag_arrange = None;
        lb.arrange_workspace(self.ws);
        lb.refresh_focus();
    }
}

/// The parts of a `PointerGrab` that just pass events on.
macro_rules! pass_through {
    () => {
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
    };
}

impl PointerGrab<State> for SplitGrab {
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

    pass_through!();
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

    pass_through!();
}
