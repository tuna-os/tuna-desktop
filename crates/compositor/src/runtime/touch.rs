//! The runtime's side of touchscreens (P-DS-04, #345): GNOME Shell 51's
//! stage gestures (`crate::touch_gesture`) see every touch first, and a
//! recognized one claims the fingers from clients (`wl_touch.cancel`);
//! the compositor-drawn overview previews take touch as Shell actors do,
//! and as niri's (`touch_overview_grab.rs`) in scroll mode. The pointer is
//! hidden while a finger works the screen.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point, Size};
use tuna_shell_control::OskGesturePhase;

use crate::touch_gesture::{Allowed, Gesture, Output, TouchGestures};
use crate::touchpad_swipe::Orientation;
use crate::windows::ManagerInput;

use super::{Runtime, SwipeSource, SwipeTarget};

/// `BTN_LEFT`: the overview previews' press.
const OVERVIEW_BUTTON: u32 = 0x110;
/// How long a finger rests on a preview before it holds it: Clutter's
/// `long-press-duration`, and niri's `INTERACTIVE_MOVE_THRESHOLD`.
const HOLD: Duration = crate::background_menu::LONG_PRESS;
/// How far a finger goes before it is no tap: niri's, from libadwaita.
const SCROLL_THRESHOLD: f64 = crate::touch_gesture::PAN_BEGIN_THRESHOLD;
/// GNOME's `TOUCHPAD_BASE_HEIGHT`: the touchpad units the overview swipe
/// follows.
const TOUCHPAD_BASE_HEIGHT: f64 = crate::touchpad_swipe::TOUCHPAD_BASE_HEIGHT;

/// What a finger on the compositor-drawn overview is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// A tap so far. On a window it holds it at `hold`.
    Tap { hold: Option<Instant> },
    /// It rested on a window: lifting does nothing, so GNOME's close button
    /// stays to be tapped, and moving drags the window.
    Held,
    /// It works the previews as a held primary press.
    Drag,
    /// It scrolls scroll mode's column of workspaces.
    Scroll { last_y: f64 },
    /// It went off without meaning anything.
    Ignored,
}

#[derive(Debug, Clone, Copy)]
struct OverviewTouch {
    slot: u32,
    start: Point<f64, Logical>,
    phase: Phase,
}

/// What a finger that left where it was put down begins, `(dx, dy)` from
/// there. GNOME drags a window at once (`St.DndStartGesture` without a
/// timeout). In niri's overview (`niri`) a finger scrolls, and drags only
/// the window it rested on; sideways scrolls nothing here, as on a touchpad.
fn overview_drag_phase(
    phase: Phase,
    (dx, dy): (f64, f64),
    on_window: bool,
    niri: bool,
) -> Option<Phase> {
    let travel = dx.hypot(dy);
    match phase {
        Phase::Held => (travel > crate::overview::DRAG_THRESHOLD).then_some(Phase::Drag),
        Phase::Tap { .. } if niri => (travel >= SCROLL_THRESHOLD).then_some({
            if dy.abs() >= dx.abs() {
                Phase::Scroll { last_y: 0.0 }
            } else {
                Phase::Ignored
            }
        }),
        Phase::Tap { .. } => (travel > crate::overview::DRAG_THRESHOLD).then_some({
            if on_window {
                Phase::Drag
            } else {
                Phase::Ignored
            }
        }),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub(super) struct RuntimeTouch {
    gestures: TouchGestures,
    /// The finger working the overview.
    overview: Option<OverviewTouch>,
    /// The axis and touchpad units per logical pixel of the running pan.
    pan: Option<(Orientation, f64)>,
    /// A finger was the last thing to point (Mutter's
    /// `update_pointer_visibility_from_event`, niri's
    /// `PointerVisibility::Disabled`).
    hides_pointer: bool,
    /// The pointer input under way stands for a finger.
    synthesizing: bool,
    unfullscreen_drags: u64,
    overview_scrolls: u64,
    overview_holds: u64,
    overview_swipes: u64,
    workspace_swipes: u64,
    osk_edge_drags: u64,
    strip_swipes: u64,
    last: Option<Gesture>,
    /// The latest touch event's time (the input clock): the swipe
    /// trackers' velocity history must stay on one clock.
    time: u32,
}

impl RuntimeTouch {
    pub(super) fn hides_pointer(&self) -> bool {
        self.hides_pointer
    }

    /// A touch hides the pointer, and what a mouse or touchpad does shows
    /// it again.
    pub(super) fn note_pointer_visibility(&mut self, input: &ManagerInput) {
        match input {
            ManagerInput::TouchDown { .. } | ManagerInput::TouchMotion { .. } => {
                self.hides_pointer = true;
            }
            ManagerInput::Motion { .. }
            | ManagerInput::RelativeMotion { .. }
            | ManagerInput::Button { .. }
            | ManagerInput::Axis { .. }
            | ManagerInput::SwipeBegin { .. }
            | ManagerInput::PinchBegin { .. }
            | ManagerInput::HoldBegin { .. }
                if !self.synthesizing =>
            {
                self.hides_pointer = false;
            }
            _ => {}
        }
    }

    /// When the finger resting on a window of the overview holds it.
    pub(super) fn overview_deadline(&self) -> Option<Instant> {
        match self.overview?.phase {
            Phase::Tap { hold } => hold,
            _ => None,
        }
    }
}

impl Runtime {
    /// Which gestures the action mode allows now.
    fn touch_gestures_allowed(&self) -> Allowed {
        let session = !self.is_locked() && !self.overlay.visible;
        // The login screen has no overview or workspaces.
        let normal = session && super::session_has_overview(self.greeter);
        let overview = self.control.overview_open();
        // A swipe already under way (a touchpad's, or one finger's in the
        // overview) keeps its tracker.
        let pans = normal && matches!(self.swipe_target, SwipeTarget::None);
        let scroll = self.manager.session_mode() == crate::windows::SessionMode::Scroll;
        let osk_shown = self
            .state
            .panel_surfaces()
            .iter()
            .any(|record| record.namespace == tuna_shell_control::OSK_NAMESPACE);
        Allowed {
            overview_swipe: pans,
            // The app grid and the search results are over the
            // workspaces, and the grid turns its own pages.
            workspace_swipe: pans
                && !(overview && (self.overview_app_grid || self.overview_search)),
            osk_edge_drag: session && !osk_shown,
            unfullscreen_edge_drag: normal
                && !overview
                && self
                    .manager
                    .model()
                    .focused()
                    .is_some_and(|id| self.manager.is_fullscreen(id)),
            strip_swipe: pans && !overview && scroll,
            four_fingers: scroll && self.strip_swipe_niri,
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
        for output in outputs {
            match output {
                Output::Claim(gesture) => {
                    let fingers = self.touch.gestures.points() as u32;
                    let at = self.touch.gestures.first_point().unwrap_or_default();
                    self.manager.claim_touches(&mut self.state);
                    self.cancel_touch_overview();
                    self.touch.last = Some(gesture);
                    // The recognizer already committed the axis
                    // (Clutter.PanGesture), so the tracker starts at once,
                    // without the touchpad's drag threshold, at the time
                    // of the event that claimed.
                    match gesture {
                        Gesture::OverviewSwipe => {
                            self.begin_touch_pan(Orientation::Vertical, fingers, at)
                        }
                        Gesture::WorkspaceSwipe => {
                            self.begin_touch_pan(Orientation::Horizontal, fingers, at)
                        }
                        Gesture::OskEdgeDrag => self.touch.osk_edge_drags += 1,
                        Gesture::UnfullscreenEdgeDrag => self.touch.unfullscreen_drags += 1,
                        Gesture::StripSwipe => {
                            self.touch.strip_swipes += 1;
                            let begun = self.manager.strip_touch_swipe_begin(
                                &mut self.state,
                                self.touch.time,
                                crate::strip_swipe::SwipeTuning::default(),
                            );
                            self.swipe_target = if begun {
                                SwipeTarget::Strip
                            } else {
                                SwipeTarget::None
                            };
                            self.follow_touch_pan(Orientation::Horizontal);
                        }
                    }
                }
                Output::PanUpdate { delta, time } => {
                    if let Some((axis, units)) = self.touch.pan {
                        let rtl = self.input_settings.right_to_left;
                        self.update_swipe_target(touch_swipe_step(axis, delta, units, rtl), time);
                    }
                }
                Output::PanEnd { cancelled, time } => {
                    self.touch.pan = None;
                    self.end_swipe_target(time, cancelled);
                }
                // The top edge's drag shows nothing on its way
                // (windowManager.js only hears its `end`).
                Output::EdgeProgress { .. } | Output::EdgeCancel
                    if self.touch.last == Some(Gesture::UnfullscreenEdgeDrag) => {}
                Output::EdgeActivate if self.touch.last == Some(Gesture::UnfullscreenEdgeDrag) => {
                    if let Some(id) = self.manager.model().focused() {
                        if self.manager.is_fullscreen(id) {
                            self.manager.set_fullscreen(&mut self.state, id, false);
                        }
                    }
                }
                Output::EdgeProgress { distance } => self
                    .control
                    .queue_osk_gesture(OskGesturePhase::Progress { distance }),
                Output::EdgeActivate => self.control.queue_osk_gesture(OskGesturePhase::Activate),
                Output::EdgeCancel => self.control.queue_osk_gesture(OskGesturePhase::Cancel),
            }
        }
    }

    /// Three or four fingers panned along `axis` at `at`: the tracker the
    /// same touchpad swipe drives follows them.
    fn begin_touch_pan(&mut self, axis: Orientation, fingers: u32, at: Point<f64, Logical>) {
        let source = SwipeSource::Touch { fingers, at };
        self.begin_swipe_target(source, axis, self.touch.time);
        // What it became is what is told of: scroll mode maps the pans.
        match self.swipe_target {
            SwipeTarget::None => {}
            SwipeTarget::Overview { .. } => self.touch.overview_swipes += 1,
            SwipeTarget::Workspaces | SwipeTarget::OverviewWorkspaces => {
                self.touch.last = Some(Gesture::WorkspaceSwipe);
                self.touch.workspace_swipes += 1;
            }
            SwipeTarget::Strip => {
                self.touch.last = Some(Gesture::StripSwipe);
                self.touch.strip_swipes += 1;
            }
        }
        self.follow_touch_pan(axis);
    }

    /// The tracker that just began follows the fingers along `axis`.
    fn follow_touch_pan(&mut self, axis: Orientation) {
        let size = self.state.primary_size();
        let strip = self.manager.strip_touch_units(&self.state);
        self.touch.pan =
            touch_swipe_units(&self.swipe_target, axis, size, strip).map(|units| (axis, units));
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
    /// compositor-drawn previews and workspace cards (GNOME's previews are
    /// Clutter actors taking touch through their gestures). A tap acts as
    /// the finger lifts, as a `Clutter.ClickGesture` does, so the first of
    /// three fingers or one that scrolls presses nothing. Returns whether
    /// the event was consumed.
    pub(super) fn touch_overview_input(&mut self, input: &ManagerInput) -> bool {
        let held = self.touch.overview;
        match *input {
            ManagerInput::TouchDown { slot, pos, time } => {
                if held.is_some()
                    || !self.control.overview_open()
                    || self.state.client_dnd_active()
                    || self.manager.touch_lands_on_client(&self.state, pos)
                {
                    return false;
                }
                // The pointer goes along: what is under it shows its title
                // and close button.
                self.overview_touch_motion(pos, time);
                self.touch.overview = Some(OverviewTouch {
                    slot,
                    start: pos,
                    phase: Phase::Tap {
                        hold: self.preview_at(pos).then(|| Instant::now() + HOLD),
                    },
                });
                true
            }
            ManagerInput::TouchMotion { slot, pos, time }
                if held.is_some_and(|touch| touch.slot == slot) =>
            {
                self.tick_touch_overview(Instant::now());
                self.touch_overview_motion(pos, time);
                true
            }
            ManagerInput::TouchUp { slot, time }
                if held.is_some_and(|touch| touch.slot == slot) =>
            {
                self.tick_touch_overview(Instant::now());
                self.touch_overview_up(time);
                true
            }
            ManagerInput::TouchCancel { .. } => {
                self.cancel_touch_overview();
                false
            }
            _ => false,
        }
    }

    /// Whether a window's preview is at `pos`.
    fn preview_at(&self, pos: Point<f64, Logical>) -> bool {
        !self.overview_search
            && matches!(
                crate::overview::hit(&self.overview_layout(), pos),
                crate::overview::OverviewHit::Window(_)
            )
    }

    /// The finger on a window of the overview has rested long enough.
    pub(super) fn tick_touch_overview(&mut self, now: Instant) {
        if !self.touch.overview_deadline().is_some_and(|due| due <= now) {
            return;
        }
        if let Some(touch) = &mut self.touch.overview {
            touch.phase = Phase::Held;
            self.touch.overview_holds += 1;
        }
    }

    fn touch_overview_motion(&mut self, pos: Point<f64, Logical>, time: u32) {
        let Some(touch) = self.touch.overview else {
            return;
        };
        if !self.control.overview_open() {
            // It closed under the finger, whose rest means nothing now.
            self.cancel_touch_overview();
            self.touch.overview = Some(OverviewTouch {
                phase: Phase::Ignored,
                ..touch
            });
            return;
        }
        let travel = (pos.x - touch.start.x, pos.y - touch.start.y);
        // The app grid is over the workspaces: nothing to scroll there.
        let niri = self.manager.session_mode() == crate::windows::SessionMode::Scroll
            && self.strip_swipe_niri
            && !self.overview_app_grid
            && !self.overview_search;
        let on_window = || self.preview_at(touch.start);
        let mut phase = touch.phase;
        match overview_drag_phase(phase, travel, on_window(), niri) {
            Some(Phase::Drag) => {
                // The press the finger stands for began where it did.
                self.overview_touch_motion(touch.start, time);
                self.overview_touch_button(true, time);
                phase = Phase::Drag;
            }
            Some(Phase::Scroll { .. }) => phase = self.begin_touch_scroll(touch.start, time),
            Some(next) => phase = next,
            None => {}
        }
        match &mut phase {
            Phase::Scroll { last_y } => {
                let delta = Point::from((0.0, pos.y - *last_y));
                *last_y = pos.y;
                if let Some((axis, units)) = self.touch.pan {
                    self.update_swipe_target(touch_swipe_step(axis, delta, units, false), time);
                }
            }
            Phase::Tap { .. } | Phase::Drag => self.overview_touch_motion(pos, time),
            Phase::Held | Phase::Ignored => {}
        }
        self.touch.overview = Some(OverviewTouch { phase, ..touch });
    }

    /// One finger scrolls the column of workspaces, which stays under it
    /// (niri's `TouchOverviewGrab`).
    fn begin_touch_scroll(&mut self, start: Point<f64, Logical>, time: u32) -> Phase {
        if self.swipe_over_secondary(start) || !matches!(self.swipe_target, SwipeTarget::None) {
            return Phase::Ignored;
        }
        let pitch = card_pitch(&self.overview_layout());
        self.overview_workspace_swipe_begin(time, TOUCHPAD_BASE_HEIGHT);
        self.swipe_target = SwipeTarget::OverviewWorkspaces;
        self.touch.pan = Some((Orientation::Vertical, TOUCHPAD_BASE_HEIGHT / pitch));
        self.touch.overview_scrolls += 1;
        Phase::Scroll { last_y: start.y }
    }

    fn touch_overview_up(&mut self, time: u32) {
        let Some(touch) = self.touch.overview.take() else {
            return;
        };
        match touch.phase {
            Phase::Tap { .. } if self.control.overview_open() => {
                self.overview_touch_button(true, time);
                self.overview_touch_button(false, time);
            }
            Phase::Drag => self.overview_touch_button(false, time),
            Phase::Scroll { .. } => {
                self.touch.pan = None;
                self.end_swipe_target(time, false);
            }
            Phase::Tap { .. } | Phase::Held | Phase::Ignored => {}
        }
    }

    fn overview_touch_motion(&mut self, pos: Point<f64, Logical>, time: u32) {
        if self.magnifier.config().active() {
            // Already mapped through the zoom: the view must not chase it.
            self.magnifier.hold_pointer((pos.x, pos.y));
        }
        self.overview_touch_input(ManagerInput::Motion { pos, time });
    }

    fn overview_touch_button(&mut self, pressed: bool, time: u32) {
        self.overview_touch_input(ManagerInput::Button {
            button: OVERVIEW_BUTTON,
            pressed,
            time,
        });
    }

    /// Pointer input standing for a finger: the pointer stays hidden.
    fn overview_touch_input(&mut self, input: ManagerInput) {
        self.touch.synthesizing = true;
        self.on_manager_input(input);
        self.touch.synthesizing = false;
    }

    /// What a touch was doing in the overview is cancelled: a preview drag
    /// goes back, the press is released without a click, and a scroll
    /// returns to where it began.
    fn cancel_touch_overview(&mut self) {
        let Some(touch) = self.touch.overview.take() else {
            return;
        };
        let time = self.state.input_time_ms();
        match touch.phase {
            Phase::Drag => {
                if let Some((_, _, dragging)) = self.overview_drag.take() {
                    if dragging {
                        self.overview_motion
                            .drag_snap_back(self.input_settings.motion);
                    }
                }
                self.overview_touch_button(false, time);
            }
            Phase::Scroll { .. } => {
                self.touch.pan = None;
                self.end_swipe_target(self.touch.time, true);
            }
            Phase::Tap { .. } | Phase::Held | Phase::Ignored => {}
        }
    }

    /// The state file's touch record.
    pub(super) fn touch_diagnostics(&self) -> serde_json::Value {
        let mut doc = self.manager.touch_introspect(&self.state);
        doc["gestures"] = serde_json::json!({
            "overview_swipe": self.touch.overview_swipes,
            "workspace_swipe": self.touch.workspace_swipes,
            "osk_edge_drag": self.touch.osk_edge_drags,
            "strip_swipe": self.touch.strip_swipes,
            "unfullscreen_edge_drag": self.touch.unfullscreen_drags,
            "overview_scroll": self.touch.overview_scrolls,
            "overview_hold": self.touch.overview_holds,
        });
        doc["last_gesture"] = serde_json::json!(self.touch.last.map(Gesture::name));
        doc["overview_press"] = serde_json::json!(self.touch.overview.is_some());
        doc["hides_pointer"] = serde_json::json!(self.touch.hides_pointer);
        doc
    }
}

/// How far apart the workspaces of the overview's column are, in logical
/// pixels.
fn card_pitch(layout: &crate::overview::OverviewLayout) -> f64 {
    let y = |card: &crate::overview::WorkspaceCard| f64::from(card.rect.loc.y);
    let Some((active, others)) = layout.cards.split_first() else {
        return TOUCHPAD_BASE_HEIGHT;
    };
    others
        .iter()
        .map(|card| (y(card) - y(active)).abs())
        .filter(|pitch| *pitch >= 1.0)
        .min_by(f64::total_cmp)
        .unwrap_or_else(|| f64::from(active.rect.size.h.max(1)))
}

/// The touchpad units `target`'s tracker takes for each logical pixel of a
/// pan along `axis`, so that it moves 1:1 with the fingers: the screen is
/// the tracker's distance (swipeTracker.js `TouchSwipeGesture`). The strip's
/// takes `strip_units` ([`crate::windows::WindowManager::strip_touch_units`]).
/// `None` when nothing moves.
fn touch_swipe_units(
    target: &SwipeTarget,
    axis: Orientation,
    size: Size<i32, Logical>,
    strip_units: f64,
) -> Option<f64> {
    use crate::workspace_slide::{Axis, TOUCHPAD_BASE_WIDTH, WORKSPACE_GESTURE_MOVEMENT};
    let (w, h) = (size.w.max(1), size.h.max(1));
    Some(match (target, axis) {
        (SwipeTarget::None, _) => return None,
        (SwipeTarget::Overview { .. }, _)
        | (SwipeTarget::OverviewWorkspaces, Orientation::Vertical) => {
            TOUCHPAD_BASE_HEIGHT / f64::from(h)
        }
        (SwipeTarget::OverviewWorkspaces, Orientation::Horizontal) => {
            TOUCHPAD_BASE_WIDTH / f64::from(w)
        }
        (SwipeTarget::Workspaces, Orientation::Horizontal) => {
            TOUCHPAD_BASE_WIDTH / f64::from(Axis::Horizontal.distance((w, h)))
        }
        (SwipeTarget::Workspaces, Orientation::Vertical) => {
            WORKSPACE_GESTURE_MOVEMENT / f64::from(Axis::Vertical.distance((w, h)))
        }
        (SwipeTarget::Strip, _) => strip_units,
    })
}

/// swipeTracker.js `TouchSwipeGesture`: the tracker step for a pan of
/// `delta` logical pixels along `axis`, at `units` a pixel
/// ([`touch_swipe_units`]). The fingers' motion negated (natural scrolling
/// plays no part). Horizontal trackers negate once more right-to-left
/// (swipeTracker.js:593-595).
fn touch_swipe_step(axis: Orientation, delta: Point<f64, Logical>, units: f64, rtl: bool) -> f64 {
    match axis {
        Orientation::Vertical => -delta.y * units,
        Orientation::Horizontal if rtl => delta.x * units,
        Orientation::Horizontal => -delta.x * units,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_slide::{TOUCHPAD_BASE_WIDTH, WORKSPACE_GESTURE_MOVEMENT};

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        (x, y).into()
    }

    /// The step of `target`'s tracker for fingers panning `delta` on a
    /// 1024x768 screen with a 1000 px strip view.
    fn step(target: SwipeTarget, axis: Orientation, delta: (f64, f64), rtl: bool) -> f64 {
        let units = touch_swipe_units(&target, axis, (1024, 768).into(), 1.2).unwrap();
        touch_swipe_step(axis, delta.into(), units, rtl)
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    #[test]
    fn touch_pans_move_gnomes_trackers_with_the_fingers() {
        use Orientation::{Horizontal, Vertical};
        // Fingers up the whole screen height: the overview's whole step,
        // opening (GNOME's sign), whatever natural scrolling says.
        let overview = || SwipeTarget::Overview { travel: 0.0 };
        near(
            step(overview(), Vertical, (0.0, -768.0), false),
            TOUCHPAD_BASE_HEIGHT,
        );
        near(
            step(overview(), Vertical, (0.0, 384.0), false),
            -TOUCHPAD_BASE_HEIGHT / 2.0,
        );
        // Fingers left one workspace pitch: the next workspace, whole;
        // right-to-left reverses it.
        let pitch = f64::from(1024 + crate::workspace_slide::WORKSPACE_SPACING);
        let slide = || SwipeTarget::Workspaces;
        near(
            step(slide(), Horizontal, (-pitch, 0.0), false),
            TOUCHPAD_BASE_WIDTH,
        );
        near(
            step(slide(), Horizontal, (-pitch, 0.0), true),
            -TOUCHPAD_BASE_WIDTH,
        );
        // The overview's workspaces go one on for the screen's width.
        let cards = || SwipeTarget::OverviewWorkspaces;
        near(
            step(cards(), Horizontal, (-1024.0, 0.0), false),
            TOUCHPAD_BASE_WIDTH,
        );
        // Scroll mode's are a column, and the next one is below.
        near(
            step(slide(), Vertical, (0.0, -845.0), false),
            WORKSPACE_GESTURE_MOVEMENT,
        );
        near(
            step(cards(), Vertical, (0.0, -768.0), true),
            TOUCHPAD_BASE_HEIGHT,
        );
        assert_eq!(
            touch_swipe_units(&SwipeTarget::None, Horizontal, (1024, 768).into(), 1.0),
            None
        );
    }

    #[test]
    fn the_strip_stays_under_a_touch_from_the_top_bar() {
        // A finger across the whole work area moves the view by its
        // width: the strip tracker's 1200 units (`strip_touch_units`).
        let step = |delta, rtl| step(SwipeTarget::Strip, Orientation::Horizontal, delta, rtl);
        near(step((-1000.0, 0.0), false), 1200.0);
        near(step((500.0, 0.0), false), -600.0);
        // `update_swipe_target` undoes the right-to-left flip.
        near(step((-1000.0, 0.0), true), -1200.0);
    }

    #[test]
    fn a_finger_on_the_overview_drags_at_once_or_scrolls_in_scroll_mode() {
        let tap = Phase::Tap { hold: None };
        let begins = |phase, by, on_window, niri| overview_drag_phase(phase, by, on_window, niri);
        // GNOME: a window goes with the finger, and beside one it is no tap.
        assert_eq!(begins(tap, (5.0, 5.0), true, false), None);
        assert_eq!(begins(tap, (9.0, 0.0), true, false), Some(Phase::Drag));
        assert_eq!(begins(tap, (0.0, 9.0), false, false), Some(Phase::Ignored));
        // niri: up and down scrolls, on a window or beside it.
        assert_eq!(begins(tap, (0.0, 15.0), true, true), None);
        for on_window in [true, false] {
            assert!(matches!(
                begins(tap, (4.0, -20.0), on_window, true),
                Some(Phase::Scroll { .. })
            ));
            assert_eq!(
                begins(tap, (20.0, 4.0), on_window, true),
                Some(Phase::Ignored)
            );
        }
        // A window the finger rested on goes with it in both.
        for niri in [true, false] {
            assert_eq!(begins(Phase::Held, (3.0, 3.0), true, niri), None);
            assert_eq!(
                begins(Phase::Held, (0.0, 9.0), true, niri),
                Some(Phase::Drag)
            );
        }
        assert_eq!(begins(Phase::Ignored, (90.0, 90.0), true, true), None);
    }

    #[test]
    fn a_touch_hides_the_pointer_until_a_mouse_or_touchpad_moves() {
        let mut touch = RuntimeTouch::default();
        let motion = ManagerInput::Motion {
            pos: p(1.0, 1.0),
            time: 0,
        };
        assert!(!touch.hides_pointer());
        touch.note_pointer_visibility(&ManagerInput::TouchDown {
            slot: 0,
            pos: p(1.0, 1.0),
            time: 0,
        });
        assert!(touch.hides_pointer());
        // Input that stands for the finger, and lifting it, change nothing.
        touch.synthesizing = true;
        touch.note_pointer_visibility(&motion);
        touch.synthesizing = false;
        touch.note_pointer_visibility(&ManagerInput::TouchUp { slot: 0, time: 1 });
        assert!(touch.hides_pointer());
        touch.note_pointer_visibility(&motion);
        assert!(!touch.hides_pointer());
    }
}
