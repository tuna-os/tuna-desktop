//! The pointer's implicit grab: a held button keeps the pointer on the
//! surface it was pressed on.
//!
//! Smithay's `ClickGrab` also keeps where that surface was at the press, so
//! a window that moves while the button is down (Mosaic's springs, #2035)
//! gets coordinates it is no longer at. Mutter transforms every event by
//! where the actor is then (`meta_wayland_pointer_get_relative_coordinates`).
//! This grab does too: the window manager puts the origin of the held
//! surface in [`State::held_focus`] before each motion.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, ClickGrab, Focus, GestureHoldBeginEvent, GestureHoldEndEvent,
    GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
    GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab,
    PointerHandle, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Serial};

use crate::State;

type Target = Option<(WlSurface, Point<f64, Logical>)>;

/// Buttons down: the pointer keeps to the surface of the first press until
/// the last is up.
pub struct HeldGrab {
    /// The press, its surface where that was then.
    start_data: GrabStartData<State>,
    /// The surface where the client last heard of it.
    focus: Target,
}

impl HeldGrab {
    /// Take over from Smithay's grab for the press `serial` that just
    /// opened it; nothing when another grab has the pointer.
    pub fn take_over(state: &mut State, pointer: &PointerHandle<State>, serial: Serial) {
        let opened = pointer
            .with_grab(|by, grab| {
                (by == serial && grab.is::<ClickGrab<State>>()).then(|| grab.start_data().clone())
            })
            .flatten();
        if let Some(start_data) = opened {
            let focus = start_data.focus.clone();
            let grab = Self { start_data, focus };
            pointer.set_grab(state, grab, serial, Focus::Keep);
        }
    }

    /// The surface a button is held on, if any.
    pub fn surface(pointer: &PointerHandle<State>) -> Option<WlSurface> {
        pointer
            .with_grab(|_, grab| {
                let held = grab.downcast_ref::<Self>()?;
                held.focus.as_ref().map(|(surface, _)| surface.clone())
            })
            .flatten()
    }
}

impl PointerGrab<State> for HeldGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Target,
        event: &MotionEvent,
    ) {
        if let (Some((surface, origin)), Some((held, at))) =
            (data.held_focus.take(), self.focus.as_mut())
        {
            if surface == *held {
                *at = origin;
            }
        }
        handle.motion(data, self.focus.clone(), event);
    }

    fn relative_motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        focus: Target,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, data, event.serial, event.time, false);
        }
    }

    fn axis(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut State) {}
}
