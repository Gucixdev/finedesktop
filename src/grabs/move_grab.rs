//! Move grab is the state of a composer during which the client window is being dragged around.
//!
//! eg. Usually whenever a user clicks on the app's titlebar and starts dragging, the compositors
//! enters a MoveSurfaceGrab state.

use crate::Desktop;
use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab,
        PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
};

/// The smallest an X11 window can be dragged to.
const MIN_W: i32 = 80;
const MIN_H: i32 = 40;

pub struct MoveSurfaceGrab {
    pub start_data: PointerGrabStartData<Desktop>,
    pub window: Window,
    pub initial_window_location: Point<i32, Logical>,
    /// An X11 window that is being resized, not moved: the edges that follow the pointer and the rectangle it started with.
    pub resize: Option<(crate::grabs::resize_grab::ResizeEdge, smithay::utils::Rectangle<i32, Logical>)>,
}

impl PointerGrab<Desktop> for MoveSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus
        handle.motion(data, None, event);

        let delta = event.location - self.start_data.location;
        if let Some((edges, start)) = self.resize {
            // an X11 window: the size is the program's to take, so ask for the rectangle the pointer draws
            let (dx, dy) = (delta.x.round() as i32, delta.y.round() as i32);
            let mut r = start;
            if edges.contains(crate::grabs::resize_grab::ResizeEdge::LEFT) {
                r.size.w = (start.size.w - dx).max(MIN_W);
                r.loc.x = start.loc.x + start.size.w - r.size.w;
            } else if edges.contains(crate::grabs::resize_grab::ResizeEdge::RIGHT) {
                r.size.w = (start.size.w + dx).max(MIN_W);
            }
            if edges.contains(crate::grabs::resize_grab::ResizeEdge::TOP) {
                r.size.h = (start.size.h - dy).max(MIN_H);
                r.loc.y = start.loc.y + start.size.h - r.size.h;
            } else if edges.contains(crate::grabs::resize_grab::ResizeEdge::BOTTOM) {
                r.size.h = (start.size.h + dy).max(MIN_H);
            }
            data.sizes.insert(Desktop::win_info(&self.window).0, (r.size.w, r.size.h));
            if let Some(x) = self.window.x11_surface() {
                let _ = x.configure(r);
            }
            data.space.map_element(self.window.clone(), r.loc, true);
            return;
        }
        let new_location = (self.initial_window_location.to_f64() + delta).to_i32_round();
        data.space.map_element(self.window.clone(), new_location, true);
        data.place_x11(&self.window, (new_location.x, new_location.y));
    }

    fn relative_motion(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);

        // an X11 program may start the move with another button: the grab lasts while any button is down
        if handle.current_pressed().is_empty() {
            // No more buttons are pressed, release the grab.
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        details: AxisFrame,
    ) {
        handle.axis(data, details)
    }

    fn frame(&mut self, data: &mut Desktop, handle: &mut PointerInnerHandle<'_, Desktop>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event)
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event)
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event)
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event)
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event)
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event)
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event)
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut Desktop,
        handle: &mut PointerInnerHandle<'_, Desktop>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event)
    }

    fn start_data(&self) -> &PointerGrabStartData<Desktop> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut Desktop) {}
}
