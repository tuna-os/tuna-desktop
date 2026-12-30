//! GNOME 51's workspace switch animation (`workspaceAnimation.js`,
//! `swipeTracker.js`).
//!
//! Workspaces sit side by side, one output width plus 100px apart. A
//! switch moves the view along that strip: 250 ms `EASE_OUT_CUBIC` from
//! wherever it is drawn now, so a second key press mid-flight carries on
//! from the current offset instead of jumping back. A three-finger swipe
//! drags the view with the fingers; on release GNOME projects the
//! finger velocity onto the strip, picks the workspace it lands on and
//! finishes in 100-400 ms depending on how fast the fingers were moving.
//!
//! The model switches workspace at once (focus and input follow without
//! waiting); only the drawn position of each workspace's windows trails
//! it. Nothing is reconfigured: the offset is applied at render time.
//! Under a fade-only motion policy a key switch keeps the workspaces in
//! place and crossfades over the same timeline (#523); with motion off it
//! is instant. A swipe slides under every policy: GNOME's swipe paths
//! never consult Reduced Motion, and with animations off only the release
//! is instant (`animationUtils.js:23-33`). Under a right-to-left text
//! direction the strip runs right to left, the next workspace on the left
//! (`workspaceAnimation.js:247,287-317` at 51.0); slots keep counting in
//! workspace order and only the drawn offsets mirror. Swipe phases also publish the
//! strip position for the shell's Activities dots
//! ([`WorkspaceSlide::take_progress`]).
//! Scroll mode times the key switch from its own settings
//! ([`WorkspaceSlide::set_switch_animation`], #2025): niri's spring by
//! default (#3540), an easing or none. On the vertical axis (scroll mode) a spring or
//! `off` switch animation also drives a swipe's release from the
//! fingers' velocity; GNOME's horizontal swipe and `easing` keep GNOME's
//! timing.
//! Scroll mode also stacks workspaces vertically, as niri does (ADR 0016):
//! each motion runs on the [`Axis`] it started on until it settles.
//! Times are animation-clock time ([`crate::animation_clock`]).

use std::collections::VecDeque;
use std::time::Duration;

use crate::animation_settings::{Animation, Curve, Track};
use tuna_shell_control::MotionPolicy;

/// `WINDOW_ANIMATION_TIME`: the keyboard switch.
pub const SWITCH_MS: f64 = 250.0;
/// `WORKSPACE_SPACING`: the gap between neighbouring workspaces.
pub const WORKSPACE_SPACING: i32 = 100;
/// The gap between workspaces stacked vertically, as a share of the
/// output's height (niri's `workspace_gap`).
const VERTICAL_GAP: f64 = 0.1;
/// `TOUCHPAD_BASE_WIDTH`: finger travel that moves one whole workspace
/// sideways.
pub const TOUCHPAD_BASE_WIDTH: f64 = 400.0;
/// niri's `WORKSPACE_GESTURE_MOVEMENT`: finger travel that moves one whole
/// workspace in scroll mode's vertical stack (ADR 0016).
pub const WORKSPACE_GESTURE_MOVEMENT: f64 = 300.0;
/// `EVENT_HISTORY_THRESHOLD_MS`: the window the release velocity is
/// measured over.
const HISTORY_MS: u32 = 150;
const MIN_SWIPE_MS: f64 = 100.0;
const MAX_SWIPE_MS: f64 = 400.0;
const VELOCITY_THRESHOLD: f64 = 0.6;
const DECELERATION: f64 = 0.997;
const VELOCITY_CURVE_THRESHOLD: f64 = 2.0;
const DECELERATION_PARABOLA_MULTIPLIER: f64 = 0.35;
/// The derivative of ease-out-cubic at 0: a release keeps its speed.
const DURATION_MULTIPLIER: f64 = 3.0;
const ANIMATION_BASE_VELOCITY: f64 = 0.002;
/// `EPSILON`: a swipe beginning this close to a workspace began on it.
const SNAP_EPSILON: f64 = 0.005;
/// Finished motions kept for the state snapshot.
const HISTORY_LEN: usize = 8;

/// How far the view moves past the first or last workspace, in slots
/// (workspaces), at the peak of the keyboard bump. Under 4% of a slot:
/// about 80px on a 1920px output.
pub const EDGE_BUMP_SLOTS: f64 = 0.04;
/// The keyboard bump's length before `adjustAnimationTime`.
pub const BUMP_MS: f64 = 300.0;
/// The most a swipe stretches the strip past an edge, in slots, however
/// far the fingers go.
pub const EDGE_STRETCH_SLOTS: f64 = 0.12;
/// How far past a bound the fingers' own position may run (slots), so
/// coming back needs travel proportional to going out.
const EDGE_REACH_SLOTS: f64 = 2.0;

/// The keyboard bump at the first or last workspace (gnome-shell!2537,
/// unmerged): the view's distance past the edge in slots, `t` through
/// the bump (0..1). A half sine, so it leaves and returns smoothly; it
/// is exactly 0 outside `0 < t < 1` and never exceeds
/// [`EDGE_BUMP_SLOTS`].
pub fn edge_bump(t: f64) -> f64 {
    if t.is_nan() || t <= 0.0 || t >= 1.0 {
        return 0.0;
    }
    (EDGE_BUMP_SLOTS * (std::f64::consts::PI * t).sin()).clamp(0.0, EDGE_BUMP_SLOTS)
}

/// The resistance clamp for a swipe past the first or last workspace
/// (gnome-shell!2539, unmerged): how far the view is drawn past the edge
/// for fingers `excess` slots past it. It starts at the fingers' own
/// speed and stiffens towards [`EDGE_STRETCH_SLOTS`], which it never
/// reaches.
pub fn edge_stretch(excess: f64) -> f64 {
    if excess.is_nan() || excess <= 0.0 {
        return 0.0;
    }
    EDGE_STRETCH_SLOTS * excess / (excess + EDGE_STRETCH_SLOTS)
}

/// Clutter's `EASE_OUT_CUBIC`.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    t * t * t + 1.0
}

/// The way the workspaces are laid out for one motion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Axis {
    /// GNOME's row, mirrored under a right-to-left text direction.
    #[default]
    Horizontal,
    /// niri's stack, the next workspace below (ADR 0016).
    Vertical,
}

impl Axis {
    /// Logical pixels from one workspace to the next on an output of
    /// `(width, height)`.
    pub fn distance(self, (width, height): (i32, i32)) -> i32 {
        match self {
            Axis::Horizontal => width + WORKSPACE_SPACING,
            Axis::Vertical => height + (f64::from(height) * VERTICAL_GAP).round() as i32,
        }
    }

    /// Touchpad units of finger travel from one workspace to the next.
    fn swipe_distance(self) -> f64 {
        match self {
            Axis::Horizontal => TOUCHPAD_BASE_WIDTH,
            Axis::Vertical => WORKSPACE_GESTURE_MOVEMENT,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Axis::Horizontal => "horizontal",
            Axis::Vertical => "vertical",
        }
    }
}

/// What a motion that is about to start runs along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlidePath {
    /// The primary output's logical `(width, height)`.
    pub output: (i32, i32),
    /// The axis of a motion that starts now; one already running keeps
    /// its own.
    pub axis: Axis,
}

/// How the switch is shown under a motion policy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Motion {
    Slide,
    /// Fade-only (reduced motion): crossfade in place.
    Fade,
    Off,
}

impl Motion {
    pub fn of(policy: MotionPolicy) -> Self {
        if policy.allows_motion() {
            Motion::Slide
        } else if policy.allows_fades() {
            Motion::Fade
        } else {
            Motion::Off
        }
    }

    fn name(self) -> &'static str {
        match self {
            Motion::Slide => "slide",
            Motion::Fade => "fade",
            Motion::Off => "off",
        }
    }
}

/// GNOME's `adjustAnimationTime` for `ms`.
fn scaled(policy: MotionPolicy, ms: f64) -> Duration {
    Duration::from_secs_f64(policy.adjust_ms(ms).max(0.0) / 1000.0)
}

/// Recent finger deltas (`EventHistory`): the release velocity is their
/// sum over the last 150 ms, in px/ms.
#[derive(Debug, Default, Clone)]
pub struct SwipeHistory {
    samples: VecDeque<(u32, f64)>,
}

impl SwipeHistory {
    fn trim(&mut self, time: u32) {
        let threshold = time.saturating_sub(HISTORY_MS);
        while self.samples.front().is_some_and(|(t, _)| *t < threshold) {
            self.samples.pop_front();
        }
    }

    pub fn append(&mut self, time: u32, delta: f64) {
        self.trim(time);
        self.samples.push_back((time, delta));
    }

    /// Velocity at `time` (px/ms); zero without two samples in range.
    pub fn velocity(&mut self, time: u32) -> f64 {
        self.trim(time);
        let (Some(first), Some(last)) = (self.samples.front(), self.samples.back()) else {
            return 0.0;
        };
        if self.samples.len() < 2 || first.0 == last.0 {
            return 0.0;
        }
        let period = f64::from(last.0 - first.0);
        self.samples.iter().skip(1).map(|(_, d)| d).sum::<f64>() / period
    }
}

/// Where a released swipe settles and how long it takes to get there
/// (`_getEndProgress` and `_endGesture` for a touchpad). Positions are
/// workspace slots; `velocity` is px/ms along the strip.
pub fn swipe_release(
    progress: f64,
    initial: f64,
    slots: usize,
    velocity: f64,
    cancelled: bool,
) -> (f64, f64) {
    swipe_release_over(
        progress,
        initial,
        slots,
        velocity,
        cancelled,
        TOUCHPAD_BASE_WIDTH,
    )
}

/// [`swipe_release`] for a gesture whose whole step is `distance`
/// touchpad units (the overview's vertical `TOUCHPAD_BASE_HEIGHT`).
pub fn swipe_release_over(
    progress: f64,
    initial: f64,
    slots: usize,
    velocity: f64,
    cancelled: bool,
    distance: f64,
) -> (f64, f64) {
    let last = slots.saturating_sub(1) as f64;
    let bounds = ((initial - 1.0).max(0.0), (initial + 1.0).min(last));
    release_within(
        progress, initial, bounds, slots, velocity, cancelled, distance,
    )
}

/// `_getBounds` for a swipe that began at `progress` on a strip of
/// `slots`: one workspace either side of the closest one, or of the two
/// it lay between when the fingers caught a switch mid-flight
/// (swipeTracker.js:547-565).
pub fn swipe_bounds(progress: f64, slots: usize) -> (f64, f64) {
    let last = slots.saturating_sub(1) as f64;
    let closest = progress.round().clamp(0.0, last);
    let (prev, next) = if (closest - progress).abs() < SNAP_EPSILON {
        (closest, closest)
    } else {
        (progress.floor(), progress.ceil())
    };
    ((prev - 1.0).max(0.0), (next + 1.0).min(last))
}

/// [`swipe_release_over`] within explicit `bounds` (`_getEndProgress`
/// and `_endGesture`, swipeTracker.js:601-658).
#[allow(clippy::too_many_arguments)]
pub(crate) fn release_within(
    progress: f64,
    initial: f64,
    (low, high): (f64, f64),
    slots: usize,
    velocity: f64,
    cancelled: bool,
    distance: f64,
) -> (f64, f64) {
    let last = slots.saturating_sub(1) as f64;
    let closest = |p: f64| p.round().clamp(0.0, last);
    let end = if cancelled {
        initial
    } else if velocity.abs() < VELOCITY_THRESHOLD {
        closest(progress)
    } else {
        let slope = DECELERATION / (1.0 - DECELERATION) / 1000.0;
        let speed = velocity.abs();
        let travel = if speed > VELOCITY_CURVE_THRESHOLD {
            let c = slope / 2.0 / DECELERATION_PARABOLA_MULTIPLIER;
            let x = speed - VELOCITY_CURVE_THRESHOLD + c;
            slope * VELOCITY_CURVE_THRESHOLD + DECELERATION_PARABOLA_MULTIPLIER * x * x
                - DECELERATION_PARABOLA_MULTIPLIER * c * c
        } else {
            speed * slope
        };
        let pos = (progress + travel * velocity.signum()).clamp(low, high);
        // `_findPointForProjection`: a projection that stays on the
        // starting workspace still moves one in the swipe's direction.
        let (prev, next) = (pos.floor(), pos.ceil());
        if velocity > 0.0 && prev == initial {
            next
        } else if velocity < 0.0 && next == initial {
            prev
        } else {
            closest(pos)
        }
    };
    let mut speed = velocity / distance.max(1.0);
    if (end - progress) * speed <= 0.0 {
        speed = ANIMATION_BASE_VELOCITY;
    }
    let points = (progress - end).abs().ceil().max(1.0);
    let max = MAX_SWIPE_MS * (1.0 + points).log2();
    let mut duration = ((progress - end) / speed * DURATION_MULTIPLIER).abs();
    if duration > 0.0 {
        duration = duration.clamp(MIN_SWIPE_MS, max);
    }
    (end, duration)
}

/// One switch, for the state snapshot and the proofs.
#[derive(Debug, Clone, PartialEq)]
pub struct SlideRecord {
    pub from: u32,
    pub to: u32,
    pub motion: Motion,
    pub gesture: bool,
    /// The last planned duration (after any retarget).
    pub duration_ms: f64,
    /// Start to settle, retargets included.
    pub elapsed_ms: f64,
    pub frames: u32,
    pub retargets: u32,
    /// Whether any drawn frame moved against the direction of travel.
    pub reversed: bool,
    /// The release velocity of a swipe (px/ms).
    pub velocity: f64,
    /// A bump at an edge: 1 past the last workspace, -1 before the first,
    /// 0 for an ordinary switch.
    pub edge: i32,
    started: Duration,
}

impl SlideRecord {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "from": self.from,
            "to": self.to,
            "motion": self.motion.name(),
            "gesture": self.gesture,
            "duration_ms": self.duration_ms.round(),
            "elapsed_ms": self.elapsed_ms.round(),
            "frames": self.frames,
            "retargets": self.retargets,
            "reversed": self.reversed,
            "velocity": self.velocity,
            "edge": self.edge,
        })
    }
}

/// How an eased motion covers its way: a track from 0 to 1 sampled over
/// `length` of its own seconds, whatever the wall duration.
#[derive(Debug, Clone, Copy)]
struct Pace {
    track: Track,
    length: f64,
}

impl Pace {
    /// `curve` over the whole duration.
    fn eased(curve: Curve) -> Self {
        let easing = Animation::Easing {
            seconds: 1.0,
            curve,
        };
        Self {
            track: Track::new(easing, 0.0, 1.0, 0.0),
            length: 1.0,
        }
    }

    /// Progress `t` (0..1) through the duration.
    fn at(&self, t: f64) -> f64 {
        if t >= 1.0 {
            1.0
        } else {
            self.track.value_at(t * self.length)
        }
    }
}

#[derive(Debug, Clone)]
enum Phase {
    Idle,
    Easing {
        from: f64,
        to: f64,
        start: Duration,
        duration: Duration,
        pace: Pace,
    },
    /// The keyboard bump: the view runs past an edge and returns.
    Bump {
        base: f64,
        direction: f64,
        start: Duration,
        duration: Duration,
    },
    Following {
        progress: f64,
        /// Where the fingers are, which past an edge runs beyond the
        /// drawn `progress` (see [`edge_stretch`]).
        raw: f64,
        /// The closest workspace slot when the fingers went down.
        initial: f64,
        /// `_getBounds(initialProgress)`: how far the fingers may drag.
        bounds: (f64, f64),
        history: SwipeHistory,
    },
}

/// The workspace strip's drawn position and its motion.
#[derive(Debug, Clone)]
pub struct WorkspaceSlide {
    /// Workspace ids in order while a motion runs: drawn top to bottom on
    /// the vertical axis, else left to right, or right to left under
    /// `right_to_left`.
    strip: Vec<u32>,
    /// The primary output's logical size.
    output: (i32, i32),
    /// The running motion's axis, fixed from its start until it settles.
    axis: Axis,
    policy: MotionPolicy,
    phase: Phase,
    /// The active workspace when last observed.
    seen: Option<u32>,
    last_value: Option<f64>,
    /// The time the current frame draws at.
    frame: Option<Duration>,
    record: Option<SlideRecord>,
    finished: VecDeque<SlideRecord>,
    /// The motion began under the fingers: it slides under every motion
    /// policy (GNOME's swipe paths never consult Reduced Motion, and with
    /// animations off only the release is instant).
    gesture: bool,
    /// The strip position (fractional workspace id) and settle time (ms)
    /// to tell the shell, from the latest swipe phase.
    progress_out: Option<(f64, f64)>,
    /// `org.tuna.shell.workspaces edge-feedback`.
    edge_feedback: bool,
    /// The shell's text direction is right-to-left.
    right_to_left: bool,
    /// The key switch's animation, and how many seconds Reduced Motion's
    /// crossfade takes in place of a spring.
    switch: (Animation, f64),
}

impl Default for WorkspaceSlide {
    fn default() -> Self {
        Self {
            strip: Vec::new(),
            output: (0, 0),
            axis: Axis::default(),
            policy: MotionPolicy::default(),
            phase: Phase::Idle,
            seen: None,
            last_value: None,
            frame: None,
            record: None,
            finished: VecDeque::new(),
            gesture: false,
            progress_out: None,
            edge_feedback: false,
            right_to_left: false,
            switch: (
                Animation::Easing {
                    seconds: SWITCH_MS / 1000.0,
                    curve: Curve::EaseOutCubic,
                },
                SWITCH_MS / 1000.0,
            ),
        }
    }
}

/// How one workspace's windows are drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub dx: i32,
    pub dy: i32,
    pub alpha: f32,
}

impl WorkspaceSlide {
    /// How this motion draws: a finger-driven one always slides.
    fn drawn(&self) -> Motion {
        if self.gesture {
            Motion::Slide
        } else {
            Motion::of(self.policy)
        }
    }

    /// Follow `org.tuna.shell.workspaces edge-feedback`.
    pub fn set_edge_feedback(&mut self, enabled: bool) {
        self.edge_feedback = enabled;
    }

    /// Time key switches from the next one on with `animation`; under
    /// Reduced Motion a spring becomes a crossfade of `fade` seconds.
    pub fn set_switch_animation(&mut self, animation: Animation, fade: f64) {
        self.switch = (animation, fade);
    }

    /// The wall duration and pace of a key switch over `distance` slots
    /// that starts at `velocity` slots a second.
    fn plan_switch(&self, policy: MotionPolicy, distance: f64, velocity: f64) -> (Duration, Pace) {
        let (animation, fade) = self.switch;
        let (seconds, pace) = match animation {
            Animation::Off => (0.0, Pace::eased(Curve::Linear)),
            Animation::Easing { seconds, curve } => (seconds, Pace::eased(curve)),
            Animation::Spring { .. } if !policy.allows_motion() => {
                (fade, Pace::eased(Curve::EaseOutCubic))
            }
            Animation::Spring { .. } => {
                let velocity = if distance.abs() > SNAP_EPSILON {
                    velocity / distance
                } else {
                    0.0
                };
                let track = Track::new(animation, 0.0, 1.0, velocity);
                let length = match &track {
                    Track::Spring(spring) => spring.settle_time(),
                    Track::Eased { seconds, .. } => *seconds,
                };
                (length, Pace { track, length })
            }
        };
        (scaled(policy, seconds * 1000.0), pace)
    }

    /// The speed a switch in flight moves at, in slots per second of its
    /// spring (0 for an easing, as in niri).
    fn velocity(&self, now: Duration) -> f64 {
        match &self.phase {
            Phase::Easing {
                from,
                to,
                start,
                duration,
                pace,
            } if !duration.is_zero() => {
                let t = now.saturating_sub(*start).as_secs_f64() / duration.as_secs_f64();
                (to - from) * pace.track.velocity_at(t.min(1.0) * pace.length)
            }
            _ => 0.0,
        }
    }

    /// Lay the strip out right to left (the shell's text direction).
    pub fn set_right_to_left(&mut self, right_to_left: bool) {
        self.right_to_left = right_to_left;
    }

    /// `slots` along the strip in drawn pixels on an `output` of that
    /// size: rightwards and downwards positive.
    fn drawn_offset(&self, slots: f64, output: (i32, i32)) -> (f64, f64) {
        let along = slots * f64::from(self.axis.distance(output));
        match self.axis {
            Axis::Horizontal if self.right_to_left => (-along, 0.0),
            Axis::Horizontal => (along, 0.0),
            Axis::Vertical => (0.0, along),
        }
    }

    /// The axis of the running motion, or of the last one.
    pub fn axis(&self) -> Axis {
        self.axis
    }

    /// Take `axis` for a motion about to start; one already running keeps
    /// its own until it settles.
    fn start_on(&mut self, axis: Axis) {
        if matches!(self.phase, Phase::Idle) {
            self.axis = axis;
        }
    }

    /// Whether the edge bump and stretch apply: the key is on and the
    /// motion policy allows motion (reduced motion shows neither).
    fn edge_feedback_active(&self) -> bool {
        self.edge_feedback && self.policy.allows_motion()
    }

    /// Whether a motion is drawn (motion off draws nothing).
    pub fn running(&self) -> bool {
        self.drawn() != Motion::Off && !matches!(self.phase, Phase::Idle)
    }

    /// The latest swipe position for the shell's Activities dots, once:
    /// `(fractional workspace id, settle ms)`. GNOME 51 binds the primary
    /// monitor's swipe progress to the workspaces adjustment the dots read
    /// (workspaceAnimation.js:255-268, panel.js:144-145,178-195).
    pub fn take_progress(&mut self) -> Option<(f64, f64)> {
        self.progress_out.take()
    }

    /// Queue strip slot `slot` for the shell, as a workspace id
    /// interpolated between its neighbours (workspaceAnimation.js:257-266).
    fn publish(&mut self, slot: f64, duration_ms: f64) {
        let last = self.strip.len().saturating_sub(1);
        let (lo, hi) = (
            (slot.floor().max(0.0) as usize).min(last),
            (slot.ceil().max(0.0) as usize).min(last),
        );
        let (Some(a), Some(b)) = (self.strip.get(lo), self.strip.get(hi)) else {
            return;
        };
        let t = slot - slot.floor();
        let id = f64::from(*a) + (f64::from(*b) - f64::from(*a)) * t;
        self.progress_out = Some((id, duration_ms));
    }

    /// Whether fingers hold the strip.
    pub fn following(&self) -> bool {
        matches!(self.phase, Phase::Following { .. })
    }

    /// The drawn strip position in slots, while anything moves.
    pub fn value(&self, now: Duration) -> Option<f64> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Following { progress, .. } => Some(*progress),
            Phase::Bump {
                base,
                direction,
                start,
                duration,
            } => {
                let t = if duration.is_zero() {
                    1.0
                } else {
                    now.saturating_sub(*start).as_secs_f64() / duration.as_secs_f64()
                };
                Some(base + direction * edge_bump(t))
            }
            Phase::Easing {
                from,
                to,
                start,
                duration,
                pace,
            } => {
                let t = if duration.is_zero() {
                    1.0
                } else {
                    now.saturating_sub(*start).as_secs_f64() / duration.as_secs_f64()
                };
                Some(from + (to - from) * pace.at(t))
            }
        }
    }

    fn slot(&self, workspace: u32) -> Option<f64> {
        self.strip
            .iter()
            .position(|w| *w == workspace)
            .map(|i| i as f64)
    }

    /// Where `workspace`'s windows draw this frame, or `None` when they
    /// are out of view. Only meaningful while [`running`](Self::running).
    pub fn placement(&self, workspace: u32, now: Duration) -> Option<Placement> {
        self.placement_on(workspace, self.output, now)
    }

    /// [`placement`](Self::placement) on an output of that size:
    /// GNOME 51 gives each monitor its own `MonitorGroup`
    /// (`workspaceAnimation.js:410-423`), sliding by `monitor.width +
    /// WORKSPACE_SPACING * scale_factor` (`:275-300`) and clipping to its
    /// allocation (`:17-24,201-212`). Tuna keeps `WORKSPACE_SPACING` (100,
    /// `:15`) in logical pixels and keeps swipe distance on the primary.
    /// A vertical motion slides each output by its own height and a tenth.
    pub fn placement_on(
        &self,
        workspace: u32,
        output: (i32, i32),
        now: Duration,
    ) -> Option<Placement> {
        let d = self.slot(workspace)? - self.value(now)?;
        if d.abs() >= 1.0 {
            return None;
        }
        Some(match self.drawn() {
            Motion::Fade => Placement {
                dx: 0,
                dy: 0,
                alpha: (1.0 - d.abs()) as f32,
            },
            _ => {
                let (dx, dy) = self.drawn_offset(d, output);
                Placement {
                    dx: dx.round() as i32,
                    dy: dy.round() as i32,
                    alpha: 1.0,
                }
            }
        })
    }

    /// [`placement_on`](Self::placement_on) at the last stepped frame.
    pub fn frame_placement_on(&self, workspace: u32, output: (i32, i32)) -> Option<Placement> {
        self.placement_on(workspace, output, self.frame?)
    }

    /// Where each workspace's wallpaper starts along the motion's
    /// [`axis`](Self::axis) on an output of that size while the strip
    /// slides: each workspace carries its own, as in GNOME 51
    /// (`workspaceAnimation.js` `WorkspaceBackground`). `None` at rest and
    /// in a crossfade, where the one wallpaper stays put.
    pub fn pages_on(&self, output: (i32, i32), now: Duration) -> Option<Vec<i32>> {
        if !self.running() || self.drawn() != Motion::Slide {
            return None;
        }
        Some(
            self.strip
                .iter()
                .filter_map(|w| self.placement_on(*w, output, now))
                .map(|p| match self.axis {
                    Axis::Horizontal => p.dx,
                    Axis::Vertical => p.dy,
                })
                .collect(),
        )
    }

    /// [`pages_on`](Self::pages_on) at the last stepped frame.
    pub fn frame_pages_on(&self, output: (i32, i32)) -> Option<Vec<i32>> {
        self.pages_on(output, self.frame?)
    }

    /// [`placement`](Self::placement) at the last stepped frame.
    pub fn frame_placement(&self, workspace: u32) -> Option<Placement> {
        self.placement(workspace, self.frame?)
    }

    /// The strip for a motion: the known workspaces, `extra` and what is
    /// already laid out, in id order (ids are GNOME's order). Positions
    /// already in flight move with their workspaces.
    fn merge_strip(&mut self, workspaces: &[u32], extra: &[u32]) {
        let old = std::mem::take(&mut self.strip);
        let mut strip: Vec<u32> = old.iter().chain(workspaces).chain(extra).copied().collect();
        strip.sort_unstable();
        strip.dedup();
        let remap = |v: &mut f64| {
            let base = v.floor().max(0.0) as usize;
            if let Some(i) = old
                .get(base)
                .and_then(|id| strip.iter().position(|w| w == id))
            {
                *v += i as f64 - base as f64;
            }
        };
        match &mut self.phase {
            Phase::Easing { from, to, .. } => {
                remap(from);
                remap(to);
            }
            Phase::Bump { base, .. } => remap(base),
            Phase::Following {
                progress,
                raw,
                initial,
                bounds,
                ..
            } => {
                remap(progress);
                remap(raw);
                remap(initial);
                remap(&mut bounds.0);
                remap(&mut bounds.1);
            }
            Phase::Idle => {}
        }
        if let Some(v) = self.last_value.as_mut() {
            remap(v);
        }
        self.strip = strip;
    }

    fn archive(&mut self, now: Duration) {
        if let Some(mut record) = self.record.take() {
            record.elapsed_ms = now.saturating_sub(record.started).as_secs_f64() * 1000.0;
            if self.finished.len() == HISTORY_LEN {
                self.finished.pop_front();
            }
            self.finished.push_back(record);
        }
        // Fingers cut off (the overview opened, animations went off): the
        // dots return to the active workspace at once.
        if self.following() {
            if let Some(active) = self.seen {
                self.progress_out = Some((f64::from(active), 0.0));
            }
        }
        self.phase = Phase::Idle;
        self.gesture = false;
        self.last_value = None;
        self.strip.clear();
    }

    /// The active workspace is `active` after a renumbering, not a switch:
    /// settle as a suspended [`observe`](Self::observe) does, at the last
    /// stepped frame, so the next one starts no slide.
    pub fn renumbered(&mut self, active: u32) {
        self.seen = Some(active);
        if !matches!(self.phase, Phase::Idle) {
            self.archive(self.frame.unwrap_or_default());
        }
    }

    /// Track the active workspace once a frame: a change starts the
    /// switch animation or retargets one already running from where it
    /// is drawn. `suspended` (the overview is up) settles at once. A switch
    /// that starts a motion runs on `path.axis`.
    pub fn observe(
        &mut self,
        active: u32,
        workspaces: &[u32],
        path: SlidePath,
        policy: MotionPolicy,
        suspended: bool,
        now: Duration,
    ) {
        self.policy = policy;
        self.output = path.output;
        let previous = self.seen.replace(active);
        if suspended {
            if !matches!(self.phase, Phase::Idle) {
                self.archive(now);
            }
            return;
        }
        // A changed active workspace retargets even while fingers hold
        // the strip (a key press mid-swipe); unchanged stays with them.
        let Some(previous) = previous.filter(|p| *p != active) else {
            return;
        };
        if Motion::of(policy) == Motion::Off {
            self.archive(now);
            self.record = Some(SlideRecord {
                from: previous,
                to: active,
                motion: Motion::Off,
                gesture: false,
                duration_ms: 0.0,
                elapsed_ms: 0.0,
                frames: 0,
                retargets: 0,
                reversed: false,
                velocity: 0.0,
                edge: 0,
                started: now,
            });
            self.archive(now);
            return;
        }
        self.start_on(path.axis);
        // Retarget from where the strip is drawn now, never from where
        // the last motion began.
        self.last_value = self.value(now);
        self.merge_strip(workspaces, &[previous, active]);
        let Some(to) = self.slot(active) else {
            return;
        };
        let from = match (&self.phase, self.last_value) {
            (Phase::Easing { to: heading, .. }, _) if *heading == to => return,
            (Phase::Easing { .. } | Phase::Bump { .. } | Phase::Following { .. }, Some(shown)) => {
                shown
            }
            _ => self.slot(previous).unwrap_or(to),
        };
        let (duration, pace) = self.plan_switch(policy, to - from, self.velocity(now));
        let drawn = self.drawn();
        match &mut self.record {
            Some(record) => {
                record.to = active;
                record.retargets += 1;
                record.duration_ms = duration.as_secs_f64() * 1000.0;
                record.motion = drawn;
            }
            None => {
                self.record = Some(SlideRecord {
                    from: previous,
                    to: active,
                    motion: Motion::of(policy),
                    gesture: false,
                    duration_ms: duration.as_secs_f64() * 1000.0,
                    elapsed_ms: 0.0,
                    frames: 0,
                    retargets: 0,
                    reversed: false,
                    velocity: 0.0,
                    edge: 0,
                    started: now,
                });
            }
        }
        self.last_value = Some(from);
        self.phase = Phase::Easing {
            from,
            to,
            start: now,
            duration,
            pace,
        };
    }

    /// A switch past the first (`direction` -1) or last (1) workspace had
    /// nowhere to go: show the strip move a short way and spring back.
    /// Returns whether a bump started; it does not while the key is off,
    /// under reduced motion or animations off, or while another motion
    /// holds the strip.
    pub fn bump(
        &mut self,
        active: u32,
        workspaces: &[u32],
        path: SlidePath,
        policy: MotionPolicy,
        direction: i32,
        now: Duration,
    ) -> bool {
        self.policy = policy;
        self.output = path.output;
        let duration = scaled(policy, BUMP_MS);
        if direction == 0
            || !self.edge_feedback_active()
            || duration.is_zero()
            || !matches!(self.phase, Phase::Idle)
        {
            return false;
        }
        self.start_on(path.axis);
        self.merge_strip(workspaces, &[active]);
        let Some(base) = self.slot(active) else {
            self.strip.clear();
            return false;
        };
        let direction = f64::from(direction.signum());
        self.record = Some(SlideRecord {
            from: active,
            to: active,
            motion: Motion::Slide,
            gesture: false,
            duration_ms: duration.as_secs_f64() * 1000.0,
            elapsed_ms: 0.0,
            frames: 0,
            retargets: 0,
            reversed: false,
            velocity: 0.0,
            edge: direction as i32,
            started: now,
        });
        self.last_value = Some(base);
        self.phase = Phase::Bump {
            base,
            direction,
            start: now,
            duration,
        };
        true
    }

    /// Advance to `now`; returns whether a motion is still drawn.
    pub fn step(&mut self, now: Duration) -> bool {
        self.frame = Some(now);
        let Some(value) = self.value(now) else {
            return false;
        };
        if let Phase::Easing {
            to,
            start,
            duration,
            ..
        } = &self.phase
        {
            let to = *to;
            let done = now.saturating_sub(*start) >= *duration;
            if let (Some(record), Some(last)) = (self.record.as_mut(), self.last_value) {
                record.frames += 1;
                if (value - last) * (to - last).signum() < -1e-9 {
                    record.reversed = true;
                }
            }
            self.last_value = Some(value);
            if done || self.drawn() == Motion::Off {
                self.archive(now);
                return false;
            }
        } else if let Phase::Bump {
            start, duration, ..
        } = &self.phase
        {
            let done = now.saturating_sub(*start) >= *duration;
            if let Some(record) = self.record.as_mut() {
                record.frames += 1;
            }
            self.last_value = Some(value);
            if done {
                self.archive(now);
                return false;
            }
        } else if let Some(record) = self.record.as_mut() {
            record.frames += 1;
        }
        self.running()
    }

    /// Fingers went down: hold the strip where it is drawn (catching a
    /// switch still in flight) on the active workspace's strip. The snap
    /// points are the workspaces there are, GNOME's trailing empty one
    /// included: nothing past the last one exists to drag onto
    /// (workspaceAnimation.js:524-549 `_switchWorkspaceBegin`).
    /// A slide running on the other axis settles first, and the swipe
    /// starts from the active workspace on its own `path.axis`.
    /// `time` is the gesture's begin event time: GNOME seeds the velocity
    /// history with a zero sample then (swipeTracker.js:509-513).
    pub fn begin_swipe(
        &mut self,
        active: u32,
        workspaces: &[u32],
        path: SlidePath,
        policy: MotionPolicy,
        time: u32,
        now: Duration,
    ) {
        self.policy = policy;
        self.output = path.output;
        if self.axis != path.axis && !matches!(self.phase, Phase::Idle) {
            self.archive(now);
        }
        self.start_on(path.axis);
        self.last_value = self.value(now);
        self.merge_strip(workspaces, &[active]);
        let progress = match self.last_value {
            Some(shown) => shown,
            None => self.slot(active).unwrap_or(0.0),
        };
        let last = self.strip.len().saturating_sub(1) as f64;
        let initial = progress.round().clamp(0.0, last);
        let bounds = swipe_bounds(progress, self.strip.len());
        let from = self.strip.get(initial as usize).copied().unwrap_or(active);
        self.gesture = true;
        if self.record.is_none() {
            self.record = Some(SlideRecord {
                from,
                to: from,
                motion: Motion::Slide,
                gesture: true,
                duration_ms: 0.0,
                elapsed_ms: 0.0,
                frames: 0,
                retargets: 0,
                reversed: false,
                velocity: 0.0,
                edge: 0,
                started: now,
            });
        } else if let Some(record) = self.record.as_mut() {
            record.gesture = true;
            record.motion = Motion::Slide;
            record.retargets += 1;
        }
        self.last_value = Some(progress);
        let mut history = SwipeHistory::default();
        history.append(time, 0.0);
        self.phase = Phase::Following {
            progress,
            raw: progress,
            initial,
            bounds,
            history,
        };
        self.publish(progress, 0.0);
    }

    /// Fingers moved `dx` touchpad units along the motion's axis (left, or
    /// up, is towards the next workspace).
    pub fn update_swipe(&mut self, dx: f64, time: u32) {
        let edge = self.edge_feedback_active();
        let distance = self.axis.swipe_distance();
        let last = self.strip.len().saturating_sub(1) as f64;
        if let Phase::Following {
            progress,
            raw,
            bounds: (low, high),
            history,
            ..
        } = &mut self.phase
        {
            let delta = -dx;
            history.append(time, delta);
            let moved = *raw + delta / distance;
            if edge {
                // Only the strip's own ends give: a bound short of them
                // (one workspace from where the swipe began) stays hard.
                let floor = if *low <= 0.0 {
                    *low - EDGE_REACH_SLOTS
                } else {
                    *low
                };
                let ceiling = if *high >= last {
                    *high + EDGE_REACH_SLOTS
                } else {
                    *high
                };
                *raw = moved.clamp(floor, ceiling);
                let held = raw.clamp(*low, *high);
                let excess = *raw - held;
                *progress = held + excess.signum() * edge_stretch(excess.abs());
            } else {
                *raw = moved.clamp(*low, *high);
                *progress = *raw;
            }
            let progress = *progress;
            self.last_value = Some(progress);
            self.publish(progress, 0.0);
        }
    }

    /// Fingers lifted: animate to where the swipe lands and return that
    /// workspace for the caller to activate.
    pub fn end_swipe(&mut self, cancelled: bool, time: u32, now: Duration) -> Option<u32> {
        let Phase::Following {
            progress,
            initial,
            bounds,
            history,
            ..
        } = &mut self.phase
        else {
            return None;
        };
        let velocity = history.velocity(time);
        let (progress, initial, bounds) = (*progress, *initial, *bounds);
        let swipe_distance = self.axis.swipe_distance();
        let (end, ms) = release_within(
            progress,
            initial,
            bounds,
            self.strip.len(),
            velocity,
            cancelled,
            swipe_distance,
        );
        let target = self.strip.get(end as usize).copied();
        let use_switch_animation = self.axis == Axis::Vertical
            && matches!(self.switch.0, Animation::Spring { .. } | Animation::Off);
        let (duration, pace, motion) = if use_switch_animation {
            let (duration, pace) = if (end - progress).abs() <= 1e-9 {
                (Duration::ZERO, Pace::eased(Curve::Linear))
            } else {
                // `velocity` is touchpad units/ms; `plan_switch` takes slots/s.
                let slots_per_second = if cancelled {
                    0.0
                } else {
                    velocity * 1000.0 / swipe_distance.max(1.0)
                };
                self.plan_switch(self.policy, end - progress, slots_per_second)
            };
            self.gesture = false;
            (duration, pace, Motion::of(self.policy))
        } else {
            (
                scaled(self.policy, ms),
                Pace::eased(Curve::EaseOutCubic),
                Motion::Slide,
            )
        };
        let duration_ms = duration.as_secs_f64() * 1000.0;
        if let Some(record) = self.record.as_mut() {
            record.to = target.unwrap_or(record.to);
            record.duration_ms = duration_ms;
            record.velocity = velocity;
            record.motion = motion;
        }
        self.phase = Phase::Easing {
            from: progress,
            to: end,
            start: now,
            duration,
            pace,
        };
        self.publish(end, duration_ms);
        // Animations off (or already at target): settle at once.
        if duration.is_zero() {
            self.archive(now);
        }
        target
    }

    /// The in-flight motion and the last finished ones, for the state
    /// snapshot.
    pub fn snapshot(&self, now: Duration) -> serde_json::Value {
        let flight = self.value(now).map(|position| {
            let (to, from) = match &self.phase {
                Phase::Easing { to, from, .. } => (*to, *from),
                Phase::Following { initial, .. } => (*initial, *initial),
                Phase::Bump { base, .. } => (*base, *base),
                Phase::Idle => (position, position),
            };
            let (target_dx, target_dy) = self.drawn_offset(to - position, self.output);
            serde_json::json!({
                "axis": self.axis.name(),
                "position": position,
                // How far the destination still is from the screen.
                "target_dx": target_dx.round(),
                "target_dy": target_dy.round(),
                "from_slot": from,
                "to_slot": to,
                "strip": self.strip,
                "following": self.following(),
                "record": self.record.as_ref().map(SlideRecord::json),
            })
        });
        let switch_animation = match self.switch.0 {
            Animation::Off => "off",
            Animation::Easing { .. } => "easing",
            Animation::Spring { .. } => "spring",
        };
        serde_json::json!({
            "edge_feedback": self.edge_feedback,
            "right_to_left": self.right_to_left,
            "switch_animation": switch_animation,
            "in_flight": flight,
            "history": self.finished.iter().map(SlideRecord::json).collect::<Vec<_>>(),
        })
    }
}

/// The `(start, length)` stretches of an output that no workspace covers,
/// along the slide's axis: `length` is the output's extent on it and
/// `pages` come from [`WorkspaceSlide::pages_on`].
pub fn gaps(length: i32, pages: &[i32]) -> Vec<(i32, i32)> {
    let mut pages = pages.to_vec();
    pages.sort_unstable();
    let mut covered = 0;
    let mut gaps = Vec::new();
    // A last page just off the output closes the strip's far end.
    for page in pages.into_iter().chain([length]) {
        let end = page.min(length);
        if end > covered {
            gaps.push((covered, end - covered));
        }
        covered = covered.max(page + length);
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::MotionLevel;

    const OUTPUT: (i32, i32) = (1000, 800);
    const ROW: SlidePath = SlidePath {
        output: OUTPUT,
        axis: Axis::Horizontal,
    };
    const STACK: SlidePath = SlidePath {
        output: OUTPUT,
        axis: Axis::Vertical,
    };
    const WIDE_ROW: SlidePath = SlidePath {
        output: (1280, 800),
        axis: Axis::Horizontal,
    };

    fn policy(level: MotionLevel, slowdown: f64) -> MotionPolicy {
        MotionPolicy::new(level, slowdown)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_sprung_switch_keeps_its_speed_when_retargeted_and_ignores_reduced_motion() {
        let spring = Animation::Spring {
            damping_ratio: 1.0,
            stiffness: 1000.0,
            epsilon: 0.0001,
        };
        let full = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_switch_animation(spring, 0.3);
        slide.observe(0, &[0, 1, 2], WIDE_ROW, full, false, ms(0));
        slide.observe(1, &[0, 1, 2], WIDE_ROW, full, false, ms(0));
        slide.step(ms(60));
        let speed = |slide: &WorkspaceSlide, at: u64| {
            let near = |n: u64| slide.value(ms(n)).unwrap();
            (near(at + 1) - near(at)) * 1000.0
        };
        let (shown, before) = (slide.value(ms(60)).unwrap(), speed(&slide, 60));
        assert!(
            shown > 0.0 && shown < 1.0 && before > 1.0,
            "{shown} {before}"
        );
        slide.observe(2, &[0, 1, 2], WIDE_ROW, full, false, ms(60));
        assert!((slide.value(ms(60)).unwrap() - shown).abs() < 1e-9);
        let after = speed(&slide, 60);
        // The farther target pulls harder, but the speed does not restart
        // from zero (which would leave about 1 slot a second here).
        assert!(after >= before, "{before} then {after}");
        assert!(!slide.step(ms(1000)));
        assert!(!slide.finished.back().unwrap().reversed);

        // Reduced Motion crossfades for the fade time, not the spring's.
        let reduced = policy(MotionLevel::FadeOnly, 2.0);
        slide.observe(1, &[0, 1, 2], WIDE_ROW, reduced, false, ms(2000));
        assert_eq!(slide.record.as_ref().unwrap().duration_ms, 600.0);
        assert_eq!(slide.placement(1, ms(2100)).unwrap().dx, 0);
    }

    #[test]
    fn the_gap_between_workspaces_follows_the_strip() {
        let t0 = Duration::from_secs(10);
        let full = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &[0, 1], WIDE_ROW, full, false, t0);
        assert_eq!(slide.pages_on((1280, 800), t0), None, "at rest");
        slide.observe(1, &[0, 1], WIDE_ROW, full, false, t0);
        // At the start one wallpaper fills the output.
        let pages = slide.pages_on((1280, 800), t0).unwrap();
        assert_eq!(pages, [0]);
        assert_eq!(gaps(1280, &pages), []);
        // (100 ms: no half pixel for the two offsets to round apart.)
        let pages = slide.pages_on((1280, 800), t0 + ms(100)).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(gaps(1280, &pages), [(1280 + pages[0], 100)]);
        // Past either end of the strip the background shows, as in GNOME.
        assert_eq!(gaps(1280, &[40]), [(0, 40)]);
        assert_eq!(gaps(1280, &[-40]), [(1240, 40)]);
        // Right to left the strip is mirrored, so is the gap.
        assert_eq!(gaps(1280, &[276, -1104]), [(176, 100)]);
        // A crossfade moves nothing.
        let fade = policy(MotionLevel::FadeOnly, 1.0);
        slide.observe(0, &[0, 1], WIDE_ROW, fade, false, ms(20_000));
        assert!(slide.running());
        assert_eq!(slide.pages_on((1280, 800), ms(20_100)), None);
    }

    #[test]
    fn a_vertical_slide_stacks_the_wallpapers_with_a_band_between() {
        let t0 = Duration::from_secs(10);
        let full = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &[0, 1], STACK, full, false, t0);
        slide.observe(1, &[0, 1], STACK, full, false, t0);
        assert_eq!(slide.pages_on(OUTPUT, t0).unwrap(), [0]);
        let now = t0 + ms(100);
        let pages = slide.pages_on(OUTPUT, now).unwrap();
        // Each page is where that workspace's windows are drawn.
        let dy = |w| slide.placement(w, now).unwrap().dy;
        assert_eq!(pages, [dy(0), dy(1)]);
        // A tenth of the 800 high output shows between them.
        assert_eq!(gaps(OUTPUT.1, &pages), [(pages[0] + 800, 80)]);
        // A smaller output slides by its own height and a tenth.
        let small = slide.pages_on((500, 400), now).unwrap();
        assert_eq!(gaps(400, &small), [(small[0] + 400, 40)]);
    }

    #[test]
    fn ease_out_cubic_matches_clutter() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-12);
        assert_eq!(ease_out_cubic(2.0), 1.0);
    }

    #[test]
    fn a_key_switch_slides_both_workspaces_for_250_ms() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0], ROW, on, false, t0);
        assert!(!slide.running());
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        assert!(slide.running());
        // At the start the old workspace fills the screen, the new one
        // waits just off it, one output plus 100px to the right.
        assert_eq!(slide.placement(0, t0).unwrap().dx, 0);
        assert!(slide.placement(1, t0).is_none());
        let half = t0 + ms(125);
        let d0 = slide.placement(0, half).unwrap().dx;
        assert_eq!(d0, -(0.875f64 * 1100.0).round() as i32);
        assert!((slide.placement(1, half).unwrap().dx - (1100 + d0)).abs() <= 1);
        assert!(slide.step(half));
        assert!(!slide.step(t0 + ms(250)));
        assert!(!slide.running());
        let history = slide.snapshot(t0 + ms(250))["history"].clone();
        assert_eq!(history[0]["duration_ms"], 250.0);
        assert_eq!(history[0]["elapsed_ms"], 250.0);
        assert_eq!(history[0]["reversed"], false);
    }

    /// The keyboard switch gnome-shell 51.2 drew on a 1280 px monitor
    /// (`tests/gnome-reference/workspace-motion.js`): the strip's progress
    /// and position at each sampled animation time.
    #[test]
    fn a_key_switch_matches_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/workspace-motion-reference.json"
        ))
        .unwrap();
        let gnome = &reference["switch"];
        let transition = gnome["transitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["property"] == "progress")
            .unwrap();
        assert_eq!(transition["mode"], "EASE_OUT_CUBIC");
        let width = gnome["monitor_width"].as_f64().unwrap() as i32;
        assert_eq!(width, 1280);

        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0, 1], WIDE_ROW, on, false, t0);
        slide.observe(1, &[0, 1], WIDE_ROW, on, false, t0);
        let samples = gnome["samples"].as_array().unwrap();
        let times: Vec<_> = samples
            .iter()
            .map(|s| s["t_ms"].as_u64().unwrap())
            .collect();
        assert_eq!(times, [0, 31, 62, 125, 188, 250]);
        for (sample, t) in samples.iter().zip(times) {
            let now = t0 + ms(t);
            let progress = slide.value(now).unwrap();
            let expected = sample["progress"].as_f64().unwrap();
            assert!(
                (progress - expected).abs() < 0.001,
                "{t} ms: progress {progress}, GNOME {expected}"
            );
            // A workspace a full slot away is off the output and not drawn.
            let dx = slide
                .placement(0, now)
                .map_or(-(width + WORKSPACE_SPACING), |p| p.dx);
            let container_x = sample["container_x"].as_i64().unwrap() as i32;
            assert!(
                (dx - container_x).abs() <= 2,
                "{t} ms: dx {dx}, GNOME {container_x}"
            );
            assert_eq!(sample["spacing"], WORKSPACE_SPACING);
        }
        assert!(!slide.step(t0 + ms(250)));
        let history = &slide.snapshot(t0 + ms(250))["history"][0];
        assert_eq!(
            history["duration_ms"],
            transition["duration_ms"].as_f64().unwrap()
        );
        assert_eq!(history["duration_ms"], 250.0);
    }

    #[test]
    fn a_second_press_retargets_from_the_drawn_offset() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0], ROW, on, false, t0);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        let mid = t0 + ms(60);
        slide.step(mid);
        let shown = slide.value(mid).unwrap();
        assert!(shown > 0.0 && shown < 1.0);
        slide.observe(2, &[0, 1, 2], ROW, on, false, mid);
        assert!((slide.value(mid).unwrap() - shown).abs() < 1e-9);
        let mut last = shown;
        for step in 1..=25 {
            let now = mid + ms(step * 10);
            slide.step(now);
            if let Some(v) = slide.value(now) {
                assert!(v >= last);
                last = v;
            }
        }
        let record = &slide.snapshot(mid + ms(250))["history"][0];
        assert_eq!(record["from"], 0);
        assert_eq!(record["to"], 2);
        assert_eq!(record["retargets"], 1);
        assert_eq!(record["reversed"], false);
    }

    #[test]
    fn motion_off_switches_instantly_and_fade_crossfades_in_place() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &[0], ROW, policy(MotionLevel::Off, 1.0), false, t0);
        slide.observe(1, &[0, 1], ROW, policy(MotionLevel::Off, 1.0), false, t0);
        assert!(!slide.running());
        assert_eq!(slide.snapshot(t0)["history"][0]["motion"], "off");
        let fade = policy(MotionLevel::FadeOnly, 1.0);
        slide.observe(2, &[0, 1, 2], ROW, fade, false, t0);
        let mid = t0 + ms(125);
        let out = slide.placement(1, mid).unwrap();
        let incoming = slide.placement(2, mid).unwrap();
        assert_eq!((out.dx, incoming.dx), (0, 0));
        assert!((out.alpha + incoming.alpha - 1.0).abs() < 1e-6);
        assert!(incoming.alpha > 0.8);
    }

    /// Scroll mode's key switch stepped at 60 Hz. While `step` says a
    /// motion is drawn the loop keeps the display rate (the
    /// `workspace_slide` motion term reads `running`), and a new alpha or
    /// offset is what makes that tick repaint. Returns the frames drawn
    /// before the switch ended and the time it took.
    fn frames_at_60_hz(level: MotionLevel, slowdown: f64) -> (u32, f64) {
        let t0 = Duration::from_secs(10);
        let settings = crate::animation_settings::AnimationSettings::default();
        let policy = policy(level, slowdown);
        let mut slide = WorkspaceSlide::default();
        slide.set_switch_animation(settings.workspace_switch, settings.time);
        slide.observe(0, &[0, 1], STACK, policy, false, t0);
        slide.observe(1, &[0, 1], STACK, policy, false, t0);
        let duration = slide.record.as_ref().unwrap().duration_ms;
        let fade = level == MotionLevel::FadeOnly;
        let mut drawn = None;
        let mut frames = 0;
        loop {
            let now = t0 + Duration::from_nanos(16_666_667) * frames;
            if !slide.step(now) {
                break;
            }
            assert!(slide.running());
            // The incoming workspace is out of view at the very start.
            let next = slide.frame_placement(1).map(|p| {
                if fade {
                    assert_eq!((p.dx, p.dy), (0, 0));
                    f64::from(p.alpha)
                } else {
                    -f64::from(p.dy)
                }
            });
            if fade && frames > 0 {
                assert!(next > drawn, "frame {frames} stalls: {next:?}");
            }
            drawn = next;
            frames += 1;
        }
        assert!(!slide.running());
        let interval = 1000.0 / 60.0;
        assert_eq!(f64::from(frames), (duration / interval - 1e-3).ceil());
        (frames, duration)
    }

    #[test]
    fn a_reduced_motion_crossfade_draws_a_new_frame_every_refresh() {
        for slowdown in [1.0, 2.0] {
            let (fade, fade_ms) = frames_at_60_hz(MotionLevel::FadeOnly, slowdown);
            let (slide, slide_ms) = frames_at_60_hz(MotionLevel::Full, slowdown);
            assert_eq!(fade_ms, 250.0 * slowdown);
            assert_eq!(f64::from(fade), 15.0 * slowdown);
            // As many frames per second as the slide, over its own time.
            let rate = |frames: u32, ms: f64| f64::from(frames) / ms;
            assert!((rate(fade, fade_ms) - rate(slide, slide_ms)).abs() < 0.004);
        }
    }

    #[test]
    fn each_output_slides_by_its_own_width_plus_spacing() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0], ROW, on, false, t0);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        let half = t0 + ms(125);
        let primary = slide.placement_on(0, (1000, 800), half).unwrap().dx;
        let narrow = slide.placement_on(0, (600, 800), half).unwrap().dx;
        assert_eq!(primary, slide.placement(0, half).unwrap().dx);
        assert_eq!(primary, -(0.875f64 * 1100.0).round() as i32);
        assert_eq!(narrow, -(0.875f64 * 700.0).round() as i32);
        assert_ne!(primary, narrow);
        // The incoming workspace waits one output plus spacing away.
        let at_start = slide.placement_on(1, (600, 800), t0 + ms(1));
        assert!(at_start.is_none() || at_start.unwrap().dx > 650);
        slide.step(half);
        assert_eq!(slide.frame_placement_on(0, (600, 800)).unwrap().dx, narrow);
        assert_eq!(slide.frame_placement(0).unwrap().dx, primary);
    }

    #[test]
    fn fade_placement_ignores_the_output_width() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let fade = policy(MotionLevel::FadeOnly, 1.0);
        slide.observe(0, &[0], ROW, fade, false, t0);
        slide.observe(1, &[0, 1], ROW, fade, false, t0);
        let mid = t0 + ms(125);
        assert_eq!(
            slide.placement_on(0, (600, 800), mid),
            slide.placement(0, mid)
        );
        assert_eq!(slide.placement_on(0, (600, 800), mid).unwrap().dx, 0);
    }

    #[test]
    fn the_slowdown_factor_stretches_the_switch() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let slow = policy(MotionLevel::Full, 2.0);
        slide.observe(0, &[0], ROW, slow, false, t0);
        slide.observe(1, &[0, 1], ROW, slow, false, t0);
        assert!(slide.step(t0 + ms(300)));
        assert!(!slide.step(t0 + ms(500)));
    }

    #[test]
    fn the_overview_settles_a_running_switch() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0], ROW, on, false, t0);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        slide.observe(1, &[0, 1], ROW, on, true, t0 + ms(10));
        assert!(!slide.running());
    }

    #[test]
    fn velocity_is_the_last_150_ms_of_travel() {
        let mut history = SwipeHistory::default();
        history.append(1000, 10.0);
        history.append(1010, 20.0);
        history.append(1020, 20.0);
        assert_eq!(history.velocity(1020), 2.0);
        // A pause before lifting the fingers drops the old samples.
        assert_eq!(history.velocity(1400), 0.0);
    }

    #[test]
    fn slow_releases_snap_to_the_nearer_workspace() {
        // Under half way and slow: back where it began, 3x the base speed.
        let (end, duration) = swipe_release(0.3, 0.0, 3, 0.0, false);
        assert_eq!(end, 0.0);
        assert_eq!(duration, 400.0f64.min(0.3 / ANIMATION_BASE_VELOCITY * 3.0));
        let (end, duration) = swipe_release(0.6, 0.0, 3, 0.0, false);
        assert_eq!(end, 1.0);
        assert_eq!(duration, 400.0);
        let (end, _) = swipe_release(0.9, 0.0, 3, 0.0, true);
        assert_eq!(end, 0.0);
    }

    #[test]
    fn a_flick_completes_faster_than_a_drag() {
        // A short fast flick still lands one workspace over...
        let (end, fast) = swipe_release(0.1, 0.0, 3, 5.0, false);
        assert_eq!(end, 1.0);
        // ...and a faster one finishes sooner, never under 100 ms.
        let (_, faster) = swipe_release(0.1, 0.0, 3, 12.0, false);
        assert!(faster < fast);
        assert!(faster >= MIN_SWIPE_MS);
        assert!(fast <= MAX_SWIPE_MS);
        let (_, drag) = swipe_release(0.6, 0.0, 3, 0.0, false);
        assert!(fast < drag);
        // A flick back towards the start returns there.
        let (end, _) = swipe_release(1.4, 1.0, 3, -1.0, false);
        assert_eq!(end, 1.0);
        // Never past the neighbouring workspace.
        let (end, _) = swipe_release(1.0, 1.0, 5, 50.0, false);
        assert_eq!(end, 2.0);
    }

    #[test]
    fn a_swipe_follows_the_fingers_then_finishes_on_its_velocity() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        // Dynamic workspaces: the occupied one and GNOME's trailing empty one.
        slide.observe(0, &[0, 1], ROW, on, false, t0);
        slide.begin_swipe(0, &[0, 1], ROW, on, 990, t0);
        slide.update_swipe(-100.0, 1000);
        assert_eq!(slide.value(t0), Some(0.25));
        assert_eq!(slide.placement(1, t0).unwrap().dx, 825);
        slide.update_swipe(-40.0, 1010);
        slide.update_swipe(-40.0, 1020);
        let target = slide.end_swipe(false, 1020, t0);
        assert_eq!(target, Some(1));
        // The model follows; the observed switch keeps the swipe's timing.
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        let record = slide.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(record["gesture"], true);
        // 180px over 30 ms from the begin sample: 6 px/ms.
        assert_eq!(record["velocity"], 6.0);
        assert!(record["duration_ms"].as_f64().unwrap() < 250.0);
        assert!(!slide.step(t0 + ms(400)));
    }

    #[test]
    fn the_begin_sample_counts_the_first_movement_towards_the_velocity() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &[0, 1], ROW, on, false, t0);
        // swipeTracker.js:509-513: (begin, 0), then 40px 8 ms later.
        slide.begin_swipe(0, &[0, 1], ROW, on, 1000, t0);
        slide.update_swipe(-40.0, 1008);
        assert_eq!(slide.end_swipe(false, 1008, t0), Some(1));
        assert_eq!(slide.snapshot(t0)["in_flight"]["record"]["velocity"], 5.0);
    }

    #[test]
    fn a_swipe_cannot_drag_past_the_last_workspace() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        // On GNOME's trailing empty workspace (dynamic) or the last fixed
        // one, the strip holds at the edge: there is nothing to drag onto.
        for workspaces in [&[0, 1][..], &[0, 1, 2][..]] {
            let last = *workspaces.last().unwrap();
            let mut slide = WorkspaceSlide::default();
            slide.observe(last, workspaces, ROW, on, false, t0);
            slide.begin_swipe(last, workspaces, ROW, on, 1000, t0);
            slide.update_swipe(-300.0, 1010);
            slide.update_swipe(-300.0, 1020);
            assert_eq!(slide.value(t0), Some(f64::from(last)));
            assert_eq!(slide.end_swipe(false, 1020, t0), Some(last));
        }
    }

    #[test]
    fn swipe_bounds_follow_gnomes_get_bounds() {
        // On a workspace: one either side.
        assert_eq!(swipe_bounds(1.0, 4), (0.0, 2.0));
        assert_eq!(swipe_bounds(1.004, 4), (0.0, 2.0));
        assert_eq!(swipe_bounds(0.0, 4), (0.0, 1.0));
        assert_eq!(swipe_bounds(3.0, 4), (2.0, 3.0));
        // Caught between two: one past either of them.
        assert_eq!(swipe_bounds(1.5, 4), (0.0, 3.0));
        assert_eq!(swipe_bounds(2.4, 5), (1.0, 4.0));
    }

    #[test]
    fn a_held_swipe_slides_under_every_motion_policy() {
        let t0 = Duration::from_secs(10);
        for level in [MotionLevel::Full, MotionLevel::FadeOnly, MotionLevel::Off] {
            let p = policy(level, 1.0);
            let mut slide = WorkspaceSlide::default();
            slide.observe(0, &[0, 1], ROW, p, false, t0);
            slide.begin_swipe(0, &[0, 1], ROW, p, 1000, t0);
            slide.update_swipe(-100.0, 1010);
            assert!(slide.running(), "{level:?}");
            assert_eq!(
                slide.placement(1, t0),
                Some(Placement {
                    dx: 825,
                    dy: 0,
                    alpha: 1.0
                }),
                "{level:?}"
            );
            // A slow release under half way goes back: it slides back
            // unless animations are off, which settles it at once.
            assert_eq!(slide.end_swipe(false, 1500, t0), Some(0));
            assert_eq!(slide.running(), level != MotionLevel::Off, "{level:?}");
            if level == MotionLevel::FadeOnly {
                let mid = slide.placement(0, t0 + ms(10)).unwrap();
                assert!(mid.dx < 0 && mid.alpha == 1.0);
            }
        }
    }

    #[test]
    fn swipe_phases_tell_the_dots_where_the_strip_is() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.observe(1, &[0, 1, 2], ROW, on, false, t0);
        assert_eq!(slide.take_progress(), None);
        slide.begin_swipe(1, &[0, 1, 2], ROW, on, 1000, t0);
        assert_eq!(slide.take_progress(), Some((1.0, 0.0)));
        slide.update_swipe(-100.0, 1010);
        assert_eq!(slide.take_progress(), Some((1.25, 0.0)));
        assert_eq!(slide.take_progress(), None);
        slide.update_swipe(-100.0, 1020);
        let target = slide.end_swipe(false, 1020, t0);
        assert_eq!(target, Some(2));
        let (position, duration) = slide.take_progress().unwrap();
        assert_eq!(position, 2.0);
        let record = slide.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(duration.round(), record["duration_ms"].as_f64().unwrap());
        // Ordinary frames and key switches never publish.
        slide.observe(2, &[0, 1, 2], ROW, on, false, t0);
        slide.step(t0 + ms(50));
        assert_eq!(slide.take_progress(), None);
        // The overview cutting a held swipe off returns the dots home.
        slide.step(t0 + ms(1000));
        slide.begin_swipe(2, &[0, 1, 2], ROW, on, 3000, t0 + ms(1000));
        slide.update_swipe(150.0, 3010);
        assert_eq!(slide.take_progress(), Some((1.625, 0.0)));
        slide.observe(2, &[0, 1, 2], ROW, on, true, t0 + ms(1010));
        assert_eq!(slide.take_progress(), Some((2.0, 0.0)));
        assert!(!slide.running());
    }

    #[test]
    fn a_swipe_catches_a_switch_in_flight() {
        let t0 = Duration::from_secs(10);
        let mut slide = WorkspaceSlide::default();
        let on = MotionPolicy::default();
        slide.observe(0, &[0], ROW, on, false, t0);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        let mid = t0 + ms(50);
        slide.step(mid);
        let shown = slide.value(mid).unwrap();
        slide.begin_swipe(1, &[0, 1], ROW, on, 1000, mid);
        assert!((slide.value(mid).unwrap() - shown).abs() < 1e-9);
        assert!(slide.following());
    }

    #[test]
    fn a_press_mid_swipe_retargets_from_the_drawn_offset() {
        // Direct observe() coverage in this tree's test style (the
        // WindowManager fixed-count driver lives on the feature stack;
        // production reaches observe once per tick via
        // Runtime::step_workspace_slide).
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();

        // The first press starts an easing slide 0 -> 1.
        slide.observe(0, &[0], ROW, on, false, t0);
        slide.step(t0);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        slide.step(t0);
        assert!(slide.running());
        assert!(!slide.following());

        // Fingers catch the switch mid-flight and drag it partway. An
        // unchanged frame while following stays with the fingers.
        let mid = t0 + ms(60);
        slide.observe(1, &[0, 1], ROW, on, false, mid);
        slide.step(mid);
        slide.begin_swipe(1, &[0, 1], ROW, on, 990, mid);
        slide.update_swipe(-100.0, 1000);
        let dragged = slide.value(mid).unwrap();
        slide.observe(1, &[0, 1], ROW, on, false, mid);
        slide.step(mid);
        assert!(slide.following());
        assert_eq!(slide.value(mid), Some(dragged));

        // A rapid second press retargets from the drawn offset instead
        // of being swallowed by the following early return.
        slide.observe(2, &[0, 1, 2], ROW, on, false, mid);
        slide.step(mid);
        assert!(!slide.following());
        assert!((slide.value(mid).unwrap() - dragged).abs() < 1e-9);
        let record = slide.snapshot(mid)["in_flight"]["record"].clone();
        assert_eq!(record["to"], 2);
        assert_eq!(record["retargets"], 2);

        // A third rapid press retargets again from further along.
        let later = mid + ms(60);
        slide.observe(2, &[0, 1, 2], ROW, on, false, later);
        slide.step(later);
        slide.observe(3, &[0, 1, 2, 3], ROW, on, false, later);
        slide.step(later);
        let record = slide.snapshot(later)["in_flight"]["record"].clone();
        assert_eq!(record["to"], 3);
        assert_eq!(record["retargets"], 3);

        // The motion runs to completion without ever moving backwards.
        // (Unchanged observes are no-ops, so step() alone advances it.)
        for step in 1..=40 {
            slide.step(later + ms(step * 10));
        }
        assert!(!slide.running());
        let done = later + ms(400);
        let history = slide.snapshot(done)["history"].clone();
        assert_eq!(history[0]["from"], 0);
        assert_eq!(history[0]["to"], 3);
        assert_eq!(history[0]["retargets"], 3);
        assert_eq!(history[0]["gesture"], true);
        assert_eq!(history[0]["reversed"], false);
    }

    #[test]
    fn the_bump_curve_returns_exactly_to_zero_and_stays_bounded() {
        assert_eq!(edge_bump(0.0), 0.0);
        assert_eq!(edge_bump(1.0), 0.0);
        assert_eq!(edge_bump(-0.5), 0.0);
        assert_eq!(edge_bump(2.0), 0.0);
        let mut peak = 0.0f64;
        for step in 0..=1000 {
            let v = edge_bump(f64::from(step) / 1000.0);
            assert!((0.0..=EDGE_BUMP_SLOTS).contains(&v), "{v}");
            peak = peak.max(v);
        }
        assert!(peak > EDGE_BUMP_SLOTS * 0.99, "the bump reaches {peak}");
    }

    #[test]
    fn the_stretch_resists_and_never_passes_its_limit() {
        assert_eq!(edge_stretch(0.0), 0.0);
        assert_eq!(edge_stretch(-1.0), 0.0);
        let mut last = 0.0;
        for step in 1..=400 {
            let excess = f64::from(step) * 0.05;
            let v = edge_stretch(excess);
            assert!(v > last, "monotonic");
            assert!(v < excess, "resists");
            assert!(v < EDGE_STRETCH_SLOTS);
            last = v;
        }
    }

    #[test]
    fn a_bump_at_an_edge_springs_back_to_the_workspace() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        assert!(slide.bump(1, &[0, 1], ROW, on, 1, t0));
        assert!(slide.running());
        let mid = t0 + ms(150);
        let peak = slide.value(mid).unwrap();
        assert!(peak > 1.0 && peak <= 1.0 + EDGE_BUMP_SLOTS);
        // The workspace draws left of the screen edge, the view past it.
        assert!(slide.placement(1, mid).unwrap().dx < 0);
        assert!(slide.step(mid));
        assert!(!slide.step(t0 + ms(BUMP_MS as u64)));
        assert!(!slide.running());
        let record = &slide.snapshot(t0)["history"][0];
        assert_eq!(record["from"], 1);
        assert_eq!(record["to"], 1);
        assert_eq!(record["edge"], 1);
    }

    #[test]
    fn the_first_workspace_bumps_the_other_way() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(0, &[0, 1], ROW, on, false, t0);
        assert!(slide.bump(0, &[0, 1], ROW, on, -1, t0));
        let mid = t0 + ms(150);
        assert!(slide.value(mid).unwrap() < 0.0);
        assert!(slide.placement(0, mid).unwrap().dx > 0);
    }

    #[test]
    fn nothing_bumps_with_the_key_off_or_without_motion() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut off = WorkspaceSlide::default();
        off.observe(1, &[0, 1], ROW, on, false, t0);
        assert!(!off.bump(1, &[0, 1], ROW, on, 1, t0));
        assert!(!off.running());
        for level in [MotionLevel::FadeOnly, MotionLevel::Off] {
            let mut slide = WorkspaceSlide::default();
            slide.set_edge_feedback(true);
            let calm = policy(level, 1.0);
            slide.observe(1, &[0, 1], ROW, calm, false, t0);
            assert!(!slide.bump(1, &[0, 1], ROW, calm, 1, t0));
            assert!(!slide.running());
        }
    }

    #[test]
    fn a_swipe_stretches_past_the_edge_and_springs_back() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        slide.begin_swipe(1, &[0, 1], ROW, on, 1000, t0);
        slide.update_swipe(-200.0, 1010);
        let first = slide.value(t0).unwrap();
        assert!(first > 1.0 && first < 1.5, "resisted: {first}");
        slide.update_swipe(-4000.0, 1020);
        let far = slide.value(t0).unwrap();
        assert!(far > first && far < 1.0 + EDGE_STRETCH_SLOTS);
        assert_eq!(slide.end_swipe(false, 1500, t0), Some(1));
        assert!(slide.value(t0 + ms(1000)).unwrap() - 1.0 < 1e-9);
        // The fingers coming back in work from where they were drawn.
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(1, &[0, 1], ROW, on, false, t0);
        slide.begin_swipe(1, &[0, 1], ROW, on, 1000, t0);
        slide.update_swipe(-200.0, 1010);
        slide.update_swipe(200.0, 1020);
        assert_eq!(slide.value(t0), Some(1.0));
    }

    #[test]
    fn a_swipe_in_the_middle_still_stops_at_its_bounds_with_the_key_on() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(1, &[0, 1, 2, 3], ROW, on, false, t0);
        slide.begin_swipe(1, &[0, 1, 2, 3], ROW, on, 1000, t0);
        slide.update_swipe(-4000.0, 1010);
        assert_eq!(slide.value(t0), Some(2.0));
    }

    #[test]
    fn a_swipe_does_not_stretch_with_the_key_off_or_reduced_motion() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let calm = policy(MotionLevel::FadeOnly, 1.0);
        for (enabled, policy) in [(false, on), (true, calm)] {
            let mut slide = WorkspaceSlide::default();
            slide.set_edge_feedback(enabled);
            slide.observe(1, &[0, 1], ROW, policy, false, t0);
            slide.begin_swipe(1, &[0, 1], ROW, policy, 1000, t0);
            slide.update_swipe(-300.0, 1010);
            assert_eq!(slide.value(t0), Some(1.0));
        }
    }

    #[test]
    fn a_vertical_switch_stacks_the_next_workspace_below() {
        let t0 = Duration::from_secs(10);
        let half = t0 + ms(125);
        let on = MotionPolicy::default();
        for rtl in [false, true] {
            let mut slide = WorkspaceSlide::default();
            slide.set_right_to_left(rtl);
            slide.observe(0, &[0, 1], STACK, on, false, t0);
            slide.observe(1, &[0, 1], STACK, on, false, t0);
            // 87.5% of one output height plus a tenth (880px).
            let leaving = slide.placement(0, half).unwrap();
            let entering = slide.placement(1, half).unwrap();
            assert_eq!((leaving.dx, leaving.dy), (0, -770), "rtl {rtl}");
            assert_eq!((entering.dx, entering.dy), (0, 110), "rtl {rtl}");
            // Each output slides by its own height.
            let short = slide.placement_on(0, (1000, 600), half).unwrap();
            assert_eq!(
                (short.dx, short.dy),
                (0, -(0.875f64 * 660.0).round() as i32)
            );
            let flight = slide.snapshot(half)["in_flight"].clone();
            assert_eq!(flight["axis"], "vertical");
            assert_eq!(flight["target_dx"], 0.0);
            assert_eq!(flight["target_dy"], 110.0);
        }
    }

    #[test]
    fn right_to_left_mirrors_a_horizontal_switch_without_a_vertical_offset() {
        let t0 = Duration::from_secs(10);
        let half = t0 + ms(125);
        let on = MotionPolicy::default();
        for (rtl, dx) in [(false, -963), (true, 963)] {
            let mut slide = WorkspaceSlide::default();
            slide.set_right_to_left(rtl);
            slide.observe(0, &[0, 1], ROW, on, false, t0);
            slide.observe(1, &[0, 1], ROW, on, false, t0);
            let leaving = slide.placement(0, half).unwrap();
            assert_eq!((leaving.dx, leaving.dy), (dx, 0), "rtl {rtl}");
            let flight = slide.snapshot(half)["in_flight"].clone();
            assert_eq!(flight["axis"], "horizontal");
            assert_eq!(flight["target_dy"], 0.0);
        }
    }

    #[test]
    fn a_vertical_fade_has_no_offset() {
        let t0 = Duration::from_secs(10);
        let fade = policy(MotionLevel::FadeOnly, 1.0);
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &[0, 1], STACK, fade, false, t0);
        slide.observe(1, &[0, 1], STACK, fade, false, t0);
        let shown = slide.placement(0, t0 + ms(125)).unwrap();
        assert_eq!((shown.dx, shown.dy), (0, 0));
        assert!(shown.alpha < 1.0);
    }

    #[test]
    fn a_vertical_bump_moves_past_the_edge_vertically() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let mut slide = WorkspaceSlide::default();
        slide.set_edge_feedback(true);
        slide.observe(1, &[0, 1], STACK, on, false, t0);
        assert!(slide.bump(1, &[0, 1], STACK, on, 1, t0));
        let peak = slide.placement(1, t0 + ms(150)).unwrap();
        assert_eq!((peak.dx, peak.dy), (0, -(0.04f64 * 880.0).round() as i32));
    }

    #[test]
    fn a_press_during_a_sideways_swipe_or_its_release_finishes_sideways() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let all = [0, 1, 2];
        for released in [false, true] {
            let mut slide = WorkspaceSlide::default();
            slide.observe(0, &all, STACK, on, false, t0);
            slide.begin_swipe(0, &all, ROW, on, 1000, t0);
            slide.update_swipe(-240.0, 1010);
            let mut active = 0;
            if released {
                active = slide.end_swipe(false, 1600, t0).unwrap();
                assert_eq!(active, 1);
                slide.observe(active, &all, STACK, on, false, t0);
            }
            let shown = slide.placement(1, t0).unwrap();
            assert_eq!((shown.dx, shown.dy), (440, 0));
            // Scroll mode's key asks for the vertical axis.
            slide.observe(active + 1, &all, STACK, on, false, t0);
            assert_eq!(slide.placement(1, t0), Some(shown), "released {released}");
            let later = slide.placement(active + 1, t0 + ms(125)).unwrap();
            assert!(later.dx > 0 && later.dy == 0, "{later:?}");
            assert!(!slide.step(t0 + ms(250)));
            // Settled, the next key starts vertically.
            slide.observe(active, &all, STACK, on, false, t0 + ms(300));
            assert_eq!(slide.axis(), Axis::Vertical);
        }
    }

    #[test]
    fn a_vertical_swipe_during_a_sideways_release_settles_it_and_starts_vertical() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        let all = [0, 1, 2];
        let mut slide = WorkspaceSlide::default();
        slide.observe(0, &all, STACK, on, false, t0);
        slide.begin_swipe(0, &all, ROW, on, 1000, t0);
        slide.update_swipe(-240.0, 1010);
        assert_eq!(slide.end_swipe(false, 1600, t0), Some(1));
        slide.observe(1, &all, STACK, on, false, t0);
        let mid = t0 + ms(50);
        assert!(slide.step(mid));
        slide.begin_swipe(1, &all, STACK, on, 2000, mid);
        assert_eq!(slide.snapshot(mid)["history"][0]["to"], 1);
        // From the active workspace, not from where the release was drawn.
        assert_eq!(slide.value(mid), Some(1.0));
        slide.update_swipe(-100.0, 2010);
        let next = slide.placement(2, mid).unwrap();
        // A third of 300 units: two thirds of 880px to go.
        assert_eq!((next.dx, next.dy), (0, 587));
        let record = slide.snapshot(mid)["in_flight"]["record"].clone();
        assert_eq!(
            (&record["from"], &record["retargets"]),
            (&1.into(), &0.into())
        );
    }

    #[test]
    fn a_vertical_swipe_takes_niris_300_units_and_a_sideways_one_gnomes_400() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        // Scroll mode's stack, then its sideways swipe, which is also the
        // only one `windowed` and `mosaic` have.
        for (path, travel, offset) in [(STACK, 150.0, (0, 440)), (ROW, 200.0, (550, 0))] {
            let mut slide = WorkspaceSlide::default();
            slide.observe(0, &[0, 1], path, on, false, t0);
            slide.begin_swipe(0, &[0, 1], path, on, 1000, t0);
            slide.update_swipe(-travel, 1010);
            assert_eq!(slide.value(t0), Some(0.5), "{path:?}");
            let next = slide.placement(1, t0).unwrap();
            assert_eq!((next.dx, next.dy), offset, "{path:?}");
        }
    }

    #[test]
    fn a_swipes_release_uses_the_distance_of_its_axis() {
        let t0 = Duration::from_secs(10);
        let on = MotionPolicy::default();
        // Half a workspace at 2 units/ms on each axis: the release keeps
        // that speed, so it takes as long as the axis's distance is.
        for (path, travel, time, ms) in [(STACK, 150.0, 75, 225.0), (ROW, 200.0, 100, 300.0)] {
            let mut slide = WorkspaceSlide::default();
            slide.observe(0, &[0, 1], path, on, false, t0);
            slide.begin_swipe(0, &[0, 1], path, on, 1000, t0);
            slide.update_swipe(-travel, 1000 + time);
            assert_eq!(slide.end_swipe(false, 1000 + time, t0), Some(1));
            let record = slide.snapshot(t0)["in_flight"]["record"].clone();
            assert_eq!(record["velocity"], 2.0, "{path:?}");
            assert_eq!(record["duration_ms"], ms, "{path:?}");
        }
    }

    #[test]
    fn a_vertical_swipe_releases_on_the_switch_spring_with_finger_velocity() {
        let t0 = Duration::from_secs(10);
        let spring = Animation::Spring {
            damping_ratio: 1.0,
            stiffness: 1000.0,
            epsilon: 0.0001,
        };
        let expected_spring = crate::spring::Spring::new(0.0, 1.0, 10.0 / 0.5, 1000.0, 0.0001);
        let settle_s = expected_spring.settle_time();

        let swipe_halfway = |policy: MotionPolicy, switch: Animation| {
            let mut slide = WorkspaceSlide::default();
            slide.set_switch_animation(switch, 0.25);
            slide.observe(0, &[0, 1], STACK, policy, false, t0);
            slide.begin_swipe(0, &[0, 1], STACK, policy, 1000, t0);
            slide.update_swipe(-75.0, 1025);
            slide.update_swipe(-75.0, 1050);
            let target = slide.end_swipe(false, 1050, t0);
            (slide, target)
        };

        let (mut slide, target) = swipe_halfway(MotionPolicy::default(), spring);
        assert_eq!(slide.snapshot(t0)["switch_animation"], "spring");
        assert_eq!(target, Some(1));
        assert!((slide.velocity(t0) - 10.0).abs() < 1e-9);
        assert!((slide.value(t0).unwrap() - 0.5).abs() < 1e-9);
        let step_1ms = slide.value(t0 + ms(1)).unwrap();
        let expected_1ms = 0.5 + 0.5 * expected_spring.value_at(0.001);
        assert!(
            (step_1ms - expected_1ms).abs() < 1e-9,
            "1ms: {step_1ms} != {expected_1ms}"
        );
        let record = slide.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(record["velocity"], 3.0);
        assert_eq!(record["gesture"], true);
        assert_eq!(record["motion"], "slide");
        assert_eq!(
            record["duration_ms"].as_f64().unwrap(),
            (settle_s * 1000.0).round()
        );
        assert!(slide.step(t0 + Duration::from_secs_f64(settle_s * 0.5)));
        assert!(!slide.step(t0 + Duration::from_secs_f64(settle_s)));
        assert!(!slide.running());
        assert_eq!(slide.snapshot(t0)["history"][0]["to"], 1);

        // Slow-down scales the spring release.
        let slow = policy(MotionLevel::Full, 2.0);
        let (mut slide, target) = swipe_halfway(slow, spring);
        assert_eq!(target, Some(1));
        let record = slide.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(
            record["duration_ms"].as_f64().unwrap(),
            (settle_s * 2000.0).round()
        );
        assert!(slide.step(t0 + Duration::from_secs_f64(settle_s)));
        assert!(!slide.step(t0 + Duration::from_secs_f64(settle_s * 2.0)));

        // Already at the target workspace (e.g. clamped at 0): settles at once.
        let mut at_edge = WorkspaceSlide::default();
        at_edge.set_switch_animation(spring, 0.25);
        at_edge.observe(0, &[0, 1], STACK, MotionPolicy::default(), false, t0);
        at_edge.begin_swipe(0, &[0, 1], STACK, MotionPolicy::default(), 1000, t0);
        at_edge.update_swipe(75.0, 1025);
        assert_eq!(at_edge.end_swipe(false, 1025, t0), Some(0));
        assert!(!at_edge.running());
        assert_eq!(at_edge.snapshot(t0)["history"][0]["duration_ms"], 0.0);

        // `off` settles at once.
        let (slide, target) = swipe_halfway(MotionPolicy::default(), Animation::Off);
        assert_eq!(slide.snapshot(t0)["switch_animation"], "off");
        assert_eq!(target, Some(1));
        assert!(!slide.running());
        assert_eq!(slide.snapshot(t0)["history"][0]["duration_ms"], 0.0);

        // Exact stiffness=500 flick (matching G-SCROLL-SWIPE-SPRING): 240 units
        // in 20 ms -> velocity 12 units/ms, remaining 0.2 slot -> 516 ms spring
        // settle (vs 100 ms under GNOME easing).
        let spring_500 = Animation::Spring {
            damping_ratio: 1.0,
            stiffness: 500.0,
            epsilon: 0.0001,
        };
        let mut flick = WorkspaceSlide::default();
        assert_eq!(flick.snapshot(t0)["switch_animation"], "easing");
        flick.set_switch_animation(spring_500, 0.25);
        flick.observe(0, &[0, 1], STACK, MotionPolicy::default(), false, t0);
        flick.begin_swipe(0, &[0, 1], STACK, MotionPolicy::default(), 43710, t0);
        flick.update_swipe(-150.0, 43710);
        flick.update_swipe(-90.0, 43730);
        assert_eq!(flick.end_swipe(false, 43730, t0), Some(1));
        let flick_record = flick.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(flick_record["velocity"], 12.0);
        assert_eq!(flick_record["duration_ms"], 516.0);
    }

    #[test]
    fn a_vertical_swipe_release_crossfades_under_reduced_motion_and_horizontal_keeps_gnome() {
        let t0 = Duration::from_secs(10);
        let spring = Animation::Spring {
            damping_ratio: 1.0,
            stiffness: 1000.0,
            epsilon: 0.0001,
        };

        // Reduced Motion crossfades a vertical swipe release over the
        // scaled fade time, while still sliding under the held fingers.
        let reduced = policy(MotionLevel::FadeOnly, 2.0);
        let mut slide = WorkspaceSlide::default();
        slide.set_switch_animation(spring, 0.25);
        slide.observe(0, &[0, 1], STACK, reduced, false, t0);
        slide.begin_swipe(0, &[0, 1], STACK, reduced, 1000, t0);
        slide.update_swipe(-75.0, 1025);
        let held = slide.placement(1, t0).unwrap();
        assert!(held.dy > 0 && held.alpha == 1.0, "{held:?}");
        assert_eq!(slide.end_swipe(false, 1025, t0), Some(1));
        let record = slide.snapshot(t0)["in_flight"]["record"].clone();
        assert_eq!(record["motion"], "fade");
        assert_eq!(record["duration_ms"], 500.0);
        let mid = slide.placement(1, t0 + ms(100)).unwrap();
        assert_eq!((mid.dx, mid.dy), (0, 0));
        assert!(mid.alpha < 1.0 && mid.alpha > 0.0, "{mid:?}");
        assert!(!slide.step(t0 + ms(500)));

        // Animations off settles a vertical swipe release at once.
        let off = policy(MotionLevel::Off, 1.0);
        let mut slide = WorkspaceSlide::default();
        slide.set_switch_animation(spring, 0.25);
        slide.observe(0, &[0, 1], STACK, off, false, t0);
        slide.begin_swipe(0, &[0, 1], STACK, off, 1000, t0);
        slide.update_swipe(-75.0, 1025);
        assert_eq!(slide.end_swipe(false, 1025, t0), Some(1));
        assert!(!slide.running());

        // Horizontal (GNOME mode / GNOME sideways swipe) keeps GNOME's
        // release timing and slide policy even when `switch` is a spring.
        let mut gnome = WorkspaceSlide::default();
        gnome.set_switch_animation(spring, 0.25);
        gnome.observe(0, &[0, 1], ROW, MotionPolicy::default(), false, t0);
        gnome.begin_swipe(0, &[0, 1], ROW, MotionPolicy::default(), 1000, t0);
        gnome.update_swipe(-200.0, 1100);
        assert_eq!(gnome.end_swipe(false, 1100, t0), Some(1));
        assert_eq!(
            gnome.snapshot(t0)["in_flight"]["record"]["duration_ms"],
            300.0
        );

        let mut gnome_reduced = WorkspaceSlide::default();
        gnome_reduced.set_switch_animation(spring, 0.25);
        gnome_reduced.observe(0, &[0, 1], ROW, reduced, false, t0);
        gnome_reduced.begin_swipe(0, &[0, 1], ROW, reduced, 1000, t0);
        gnome_reduced.update_swipe(-100.0, 1010);
        assert_eq!(gnome_reduced.end_swipe(false, 1500, t0), Some(0));
        let mid = gnome_reduced.placement(0, t0 + ms(10)).unwrap();
        assert!(mid.dx < 0 && mid.alpha == 1.0, "{mid:?}");
    }
}
