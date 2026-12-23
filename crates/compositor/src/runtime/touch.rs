//! The runtime's side of touchscreens (P-DS-04, #345): GNOME Shell 51's
//! stage gestures (`crate::touch_gesture`) see every touch first, and a
//! recognized one claims the fingers from clients (`wl_touch.cancel`);
//! the compositor-drawn overview previews take touch as Shell actors do.

use smithay::utils::{Logical, Point, Size};
use tuna_shell_control::OskGesturePhase;

use crate::touch_gesture::{Allowed, Gesture, Output, TouchGestures};
use crate::touchpad_swipe::Orientation;
use crate::windows::ManagerInput;

use super::{Runtime, SwipeTarget};

/// `BTN_LEFT`: the overview previews' press.
const OVERVIEW_BUTTON: u32 = 0x110;
/// GNOME's `TOUCHPAD_BASE_WIDTH`: the touchpad units the workspace swipe
/// follows (`workspace_slide`).
const TOUCHPAD_BASE_WIDTH: f64 = crate::workspace_slide::TOUCHPAD_BASE_WIDTH;
/// GNOME's `TOUCHPAD_BASE_HEIGHT`: the touchpad units the overview swipe
/// follows.
const TOUCHPAD_BASE_HEIGHT: f64 = crate::touchpad_swipe::TOUCHPAD_BASE_HEIGHT;

#[derive(Debug, Default)]
pub(super) struct RuntimeTouch {
    gestures: TouchGestures,
    /// The touch slot working the overview previews as a primary press.
    overview: Option<u32>,
    overview_swipes: u64,
    workspace_swipes: u64,
    osk_edge_drags: u64,
    strip_swipes: u64,
    last: Option<Gesture>,
    /// The latest touch event's time (the input clock): the swipe
    /// trackers' velocity history must stay on one clock.
    time: u32,
}

impl Runtime {
    /// Which gestures the action mode allows now.
    fn touch_gestures_allowed(&self) -> Allowed {
        let normal = !self.is_locked() && !self.overlay.visible;
        let osk_shown = self
            .state
            .panel_surfaces()
            .iter()
            .any(|record| record.namespace == tuna_shell_control::OSK_NAMESPACE);
        Allowed {
            overview_swipe: normal,
            workspace_swipe: normal && !self.control.overview_open(),
            osk_edge_drag: normal && !osk_shown,
            // A touchpad swipe already under way keeps its tracker.
            strip_swipe: normal
                && !self.control.overview_open()
                && self.manager.session_mode() == crate::windows::SessionMode::Scroll
                && matches!(self.swipe_target, SwipeTarget::None),
        }
    }

    /// Feed one touch event to the gestures; returns whether a gesture
    /// owns it (nothing else hears it).
    pub(super) fn touch_gesture_input(&mut self, input: &ManagerInput) -> bool {
        let allowed = self.touch_gestures_allowed();
        if matches!(
            input,
            ManagerInput::TouchDown { .. }
                | ManagerInput::TouchMotion { .. }
                | ManagerInput::TouchUp { .. }
                | ManagerInput::TouchCancel { .. }
        ) {
            self.touch.time = super::input_time(input) as u32;
        }
        let outputs = match *input {
            ManagerInput::TouchDown { slot, pos, time } => {
                let monitors: Vec<_> = self
                    .state
                    .hot_corner_outputs()
                    .into_iter()
                    .map(|(rect, _)| rect)
                    .collect();
                let outputs = self
                    .touch
                    .gestures
                    .down(slot, pos, time, &monitors, allowed);
                if allowed.strip_swipe && self.manager.touch_lands_on_top_bar(&self.state, pos) {
                    self.touch.gestures.arm_top_bar(slot, allowed);
                }
                outputs
            }
            ManagerInput::TouchMotion { slot, pos, time } => {
                self.touch.gestures.motion(slot, pos, time, allowed)
            }
            ManagerInput::TouchUp { slot, time } => self.touch.gestures.up(slot, time),
            ManagerInput::TouchCancel { time } => self.touch.gestures.cancel(time),
            ManagerInput::TouchFrame { .. } => Vec::new(),
            _ => return false,
        };
        self.apply_touch_gestures(outputs);
        self.touch.gestures.claimed().is_some()
            && !matches!(input, ManagerInput::TouchCancel { .. })
    }

    fn apply_touch_gestures(&mut self, outputs: Vec<Output>) {
        let size = self.state.primary_size();
        for output in outputs {
            match output {
                Output::Claim(gesture) => {
                    self.manager.claim_touches(&mut self.state);
                    self.cancel_touch_overview();
                    self.touch.last = Some(gesture);
                    match gesture {
                        Gesture::OverviewSwipe => self.touch.overview_swipes += 1,
                        Gesture::WorkspaceSwipe => self.touch.workspace_swipes += 1,
                        Gesture::OskEdgeDrag => self.touch.osk_edge_drags += 1,
                        Gesture::StripSwipe => self.touch.strip_swipes += 1,
                    }
                    // The recognizer already committed the axis
                    // (Clutter.PanGesture), so the tracker starts at once,
                    // without the touchpad's drag threshold, at the time
                    // of the event that claimed.
                    let time = self.touch.time;
                    match gesture {
                        Gesture::OverviewSwipe => {
                            self.begin_swipe_target(Orientation::Vertical, time)
                        }
                        Gesture::WorkspaceSwipe => {
                            self.begin_swipe_target(Orientation::Horizontal, time)
                        }
                        Gesture::OskEdgeDrag => {}
                        // The touchpad's tuning would move the view off
                        // the finger.
                        Gesture::StripSwipe => {
                            let tuning = crate::strip_swipe::SwipeTuning::default();
                            self.swipe_target =
                                if self
                                    .manager
                                    .strip_swipe_begin(&mut self.state, time, tuning)
                                {
                                    SwipeTarget::Strip
                                } else {
                                    SwipeTarget::None
                                };
                        }
                    }
                }
                Output::PanUpdate { delta, time } => {
                    let rtl = self.input_settings.right_to_left;
                    let strip_units = self.manager.strip_touch_units(&self.state);
                    if let Some(gesture) = self.touch.last {
                        if let Some(step) = touch_swipe_step(gesture, delta, size, strip_units, rtl)
                        {
                            self.update_swipe_target(step, time);
                        }
                    }
                }
                Output::PanEnd { cancelled, time } => self.end_swipe_target(time, cancelled),
                Output::EdgeProgress { distance } => self
                    .control
                    .queue_osk_gesture(OskGesturePhase::Progress { distance }),
                Output::EdgeActivate => self.control.queue_osk_gesture(OskGesturePhase::Activate),
                Output::EdgeCancel => self.control.queue_osk_gesture(OskGesturePhase::Cancel),
            }
        }
    }

    /// The lock engaged or released: every touch is taken from whoever
    /// had it, and recognized gestures cancel.
    pub(super) fn reset_touch_ownership(&mut self) {
        self.manager.claim_touches(&mut self.state);
        self.cancel_touch_overview();
        let time = self.touch.time;
        let outputs = self.touch.gestures.cancel(time);
        self.apply_touch_gestures(outputs);
    }

    /// A touch outside every shell surface in the overview works the
    /// compositor-drawn previews and workspace cards as a primary press
    /// would (GNOME's previews are Clutter actors taking touch through
    /// their gestures). Returns whether the event was consumed.
    pub(super) fn touch_overview_input(&mut self, input: &ManagerInput) -> bool {
        match *input {
            ManagerInput::TouchDown { slot, pos, time } => {
                if self.touch.overview.is_some()
                    || !self.control.overview_open()
                    || self.state.client_dnd_active()
                    || self.manager.touch_lands_on_client(&self.state, pos)
                {
                    return false;
                }
                self.touch.overview = Some(slot);
                self.overview_touch_motion(pos, time);
                self.on_manager_input(ManagerInput::Button {
                    button: OVERVIEW_BUTTON,
                    pressed: true,
                    time,
                });
                true
            }
            ManagerInput::TouchMotion { slot, pos, time } if self.touch.overview == Some(slot) => {
                self.overview_touch_motion(pos, time);
                true
            }
            ManagerInput::TouchUp { slot, time } if self.touch.overview == Some(slot) => {
                self.touch.overview = None;
                self.on_manager_input(ManagerInput::Button {
                    button: OVERVIEW_BUTTON,
                    pressed: false,
                    time,
                });
                true
            }
            ManagerInput::TouchCancel { .. } => {
                self.cancel_touch_overview();
                false
            }
            _ => false,
        }
    }

    fn overview_touch_motion(&mut self, pos: Point<f64, Logical>, time: u32) {
        if self.magnifier.config().active() {
            // Already mapped through the zoom: the view must not chase it.
            self.magnifier.hold_pointer((pos.x, pos.y));
        }
        self.on_manager_input(ManagerInput::Motion { pos, time });
    }

    /// The overview press a touch was working is cancelled: a preview
    /// drag goes back, and the press is released without a click.
    fn cancel_touch_overview(&mut self) {
        if self.touch.overview.take().is_none() {
            return;
        }
        if let Some((_, _, dragging)) = self.overview_drag.take() {
            if dragging {
                self.overview_motion
                    .drag_snap_back(self.input_settings.motion);
            }
        }
        let time = crate::state::system_millis() as u32;
        self.on_manager_input(ManagerInput::Button {
            button: OVERVIEW_BUTTON,
            pressed: false,
            time,
        });
    }

    /// The state file's touch record.
    pub(super) fn touch_diagnostics(&self) -> serde_json::Value {
        let mut doc = self.manager.touch_introspect(&self.state);
        doc["gestures"] = serde_json::json!({
            "overview_swipe": self.touch.overview_swipes,
            "workspace_swipe": self.touch.workspace_swipes,
            "osk_edge_drag": self.touch.osk_edge_drags,
            "strip_swipe": self.touch.strip_swipes,
        });
        doc["last_gesture"] = serde_json::json!(self.touch.last.map(Gesture::name));
        doc["overview_press"] = serde_json::json!(self.touch.overview.is_some());
        doc
    }
}

/// swipeTracker.js `TouchSwipeGesture`: the tracker step for a pan of
/// `delta` logical pixels under `gesture` on a `size` primary monitor.
/// The fingers' motion negated (natural scrolling plays no part), over
/// the screen as the tracker's distance, in touchpad units so the
/// trackers' base distances move 1:1 with the fingers. Horizontal
/// trackers negate once more right-to-left (swipeTracker.js:593-595).
/// The strip's tracker takes `strip_units` per pixel instead
/// ([`crate::windows::WindowManager::strip_touch_units`]).
/// `None` for a gesture that drives no tracker.
fn touch_swipe_step(
    gesture: Gesture,
    delta: Point<f64, Logical>,
    size: Size<i32, Logical>,
    strip_units: f64,
    rtl: bool,
) -> Option<f64> {
    let sideways = |step: f64| Some(if rtl { -step } else { step });
    match gesture {
        Gesture::OverviewSwipe => Some(-delta.y * TOUCHPAD_BASE_HEIGHT / f64::from(size.h.max(1))),
        Gesture::WorkspaceSwipe => {
            let width = f64::from(size.w + crate::workspace_slide::WORKSPACE_SPACING).max(1.0);
            sideways(-delta.x * TOUCHPAD_BASE_WIDTH / width)
        }
        Gesture::StripSwipe => sideways(-delta.x * strip_units),
        Gesture::OskEdgeDrag => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_pans_move_gnomes_trackers_with_the_fingers() {
        let size = Size::from((1024, 768));
        let p = |x: f64, y: f64| Point::<f64, Logical>::from((x, y));
        // Fingers up the whole screen height: the overview's whole step,
        // opening (GNOME's sign), whatever natural scrolling says.
        assert_eq!(
            touch_swipe_step(Gesture::OverviewSwipe, p(0.0, -768.0), size, 1.0, false),
            Some(TOUCHPAD_BASE_HEIGHT)
        );
        assert_eq!(
            touch_swipe_step(Gesture::OverviewSwipe, p(0.0, 384.0), size, 1.0, false),
            Some(-TOUCHPAD_BASE_HEIGHT / 2.0)
        );
        // Fingers left one workspace pitch: the next workspace, whole;
        // right-to-left reverses it.
        let pitch = f64::from(1024 + crate::workspace_slide::WORKSPACE_SPACING);
        assert_eq!(
            touch_swipe_step(Gesture::WorkspaceSwipe, p(-pitch, 0.0), size, 1.0, false),
            Some(TOUCHPAD_BASE_WIDTH)
        );
        assert_eq!(
            touch_swipe_step(Gesture::WorkspaceSwipe, p(-pitch, 0.0), size, 1.0, true),
            Some(-TOUCHPAD_BASE_WIDTH)
        );
        assert_eq!(
            touch_swipe_step(Gesture::OskEdgeDrag, p(0.0, -90.0), size, 1.0, false),
            None
        );
    }

    #[test]
    fn the_strip_stays_under_a_touch_from_the_top_bar() {
        let p = |x: f64, y: f64| Point::<f64, Logical>::from((x, y));
        // A finger across the whole work area moves the view by its
        // width: the strip tracker's 1200 units (`strip_touch_units`).
        let step = |delta, rtl| {
            touch_swipe_step(
                Gesture::StripSwipe,
                delta,
                Size::from((1024, 768)),
                1200.0 / 1000.0,
                rtl,
            )
        };
        assert_eq!(step(p(-1000.0, 0.0), false), Some(1200.0));
        assert_eq!(step(p(500.0, 0.0), false), Some(-600.0));
        // `update_swipe_target` undoes the right-to-left flip.
        assert_eq!(step(p(-1000.0, 0.0), true), Some(-1200.0));
    }
}
