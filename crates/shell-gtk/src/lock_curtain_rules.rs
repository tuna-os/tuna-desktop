//! The rules of the lock screen's curtain that need no toolkit: how a drag or a touchpad scroll
//! moves it, where and how fast it settles when it is let go (`swipeTracker.js`), and what the
//! clock says. Both shells use them; `lock_curtain.rs` has the GTK shell's widgets.

use std::collections::VecDeque;

/// `CROSSFADE_TIME`: clock to prompt and back by key, click or wheel.
pub const CROSSFADE_MS: f64 = 300.0;
/// `FADE_OUT_TRANSLATION`: how far a page travels, in logical px (GNOME
/// multiplies by St's scale factor, which is 1 on Wayland's scaled
/// stage views, as GTK's logical pixels are).
pub const FADE_OUT_TRANSLATION: f64 = 200.0;
/// `FADE_OUT_SCALE`: the smallest a page shrinks to.
pub const FADE_OUT_SCALE: f64 = 0.3;
/// `ClutterPanGesture` `DEFAULT_BEGIN_THRESHOLD_PX` along the pan axis.
pub const DRAG_THRESHOLD: f64 = 16.0;
/// `EVENT_HISTORY_THRESHOLD_MS` / `EVENT_HISTORY_DURATION_MS`.
const HISTORY_MS: u32 = 150;
/// `EVENT_HISTORY_MAX_LENGTH` of `ClutterPanGesture`.
const PAN_HISTORY_LEN: usize = 150;
const MIN_ANIMATION_MS: f64 = 100.0;
const MAX_ANIMATION_MS: f64 = 400.0;
const VELOCITY_THRESHOLD_TOUCH: f64 = 0.3;
const DECELERATION_TOUCH: f64 = 0.998;
const VELOCITY_CURVE_THRESHOLD: f64 = 2.0;
const DECELERATION_PARABOLA_MULTIPLIER: f64 = 0.35;
/// The derivative of ease-out cubic at 0: a release keeps its speed.
const DURATION_MULTIPLIER: f64 = 3.0;
const ANIMATION_BASE_VELOCITY: f64 = 0.002;
/// `TOUCHPAD_BASE_HEIGHT`: the page a touchpad swipe or scroll moves
/// over (swipeTracker.js passes it, not the stack's height, for
/// touchpad updates and releases).
pub const TOUCHPAD_DISTANCE: f64 = 300.0;
const VELOCITY_THRESHOLD_TOUCHPAD: f64 = 0.6;
const DECELERATION_TOUCHPAD: f64 = 0.997;
/// `HINT_TIMEOUT` (unlockDialog.js:31): idle time before the hint shows.
pub const HINT_TIMEOUT_MS: u32 = 4000;

/// What moves the curtain: a pointer or touch drag, or a touchpad
/// swipe or scroll (`isTouchpad` in `_endGesture`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    Drag,
    Swipe,
    Scroll,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Drag => "drag",
            Source::Swipe => "swipe",
            Source::Scroll => "scroll",
        }
    }

    pub fn touchpad(self) -> bool {
        self != Source::Drag
    }
}

/// swipeTracker.js `EventHistory`: the touchpad deltas of the last
/// 150 ms. `trim` keeps everything when nothing is that recent, as
/// `splice(0, -1)` removes nothing.
#[derive(Debug, Default, Clone)]
pub struct EventHistory {
    samples: VecDeque<(u32, f64)>,
}

impl EventHistory {
    pub fn trim(&mut self, time: u32) {
        let threshold = i64::from(time) - i64::from(HISTORY_MS);
        if let Some(index) = self
            .samples
            .iter()
            .position(|&(at, _)| i64::from(at) >= threshold)
        {
            self.samples.drain(..index);
        }
    }

    pub fn append(&mut self, time: u32, delta: f64) {
        self.trim(time);
        self.samples.push_back((time, delta));
    }

    /// `calculateVelocity`: every delta but the first over the time the
    /// samples span, in delta units per ms.
    pub fn velocity(&self) -> f64 {
        let (Some(&(first, _)), Some(&(last, _))) = (self.samples.front(), self.samples.back())
        else {
            return 0.0;
        };
        if self.samples.len() < 2 || first == last {
            return 0.0;
        }
        let total: f64 = self.samples.iter().skip(1).map(|&(_, delta)| delta).sum();
        total / (f64::from(last) - f64::from(first))
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }
}

/// What a touchpad gesture hands the tracker: a begin (with the delta of
/// the event that began it), an update, or the end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Begin { time: u32, delta: f64 },
    Update { time: u32, delta: f64 },
    End { time: u32 },
}

/// swipeTracker.js `ScrollGesture`, vertical: a two-finger touchpad
/// scroll follows from its first moving event and ends on the axis stop.
/// GTK's surface-unit deltas are libinput's pixels, Clutter's deltas
/// times `SCROLL_MULTIPLIER`, so they are the tracker's deltas as they
/// come.
#[derive(Debug, Default, Clone)]
pub struct ScrollGesture {
    began: bool,
}

impl ScrollGesture {
    /// One smooth touchpad scroll; both deltas zero is the stop.
    pub fn scroll(&mut self, dx: f64, dy: f64, time: u32) -> Step {
        if dx == 0.0 && dy == 0.0 {
            return self.stop(time);
        }
        if self.began {
            Step::Update { time, delta: dy }
        } else {
            self.began = true;
            Step::Begin { time, delta: dy }
        }
    }

    /// The axis stop (`get_scroll_delta` 0, 0): the end, even of a
    /// scroll that never began (the tracker ignores that one).
    pub fn stop(&mut self, time: u32) -> Step {
        self.began = false;
        Step::End { time }
    }
}

/// `Clock._updateHint`: the chosen authentication mechanism's hint comes
/// before touch mode's.
pub fn hint_text(auth_hint: Option<&'static str>, touch_mode: bool) -> &'static str {
    if let Some(hint) = auth_hint {
        hint
    } else if touch_mode {
        "Swipe up"
    } else {
        "Click or press a key"
    }
}

/// `ClutterPanGesture`'s event history: per-event deltas, at most one per
/// millisecond; the velocity sums every delta of the last 150 ms over
/// the time they span, in px/ms.
#[derive(Debug, Default, Clone)]
pub struct PanHistory {
    samples: VecDeque<(u32, f64)>,
}

impl PanHistory {
    /// The press: a zero delta at its time (`point_began`).
    pub fn begin(&mut self, time: u32) {
        self.samples.clear();
        self.samples.push_back((time, 0.0));
    }

    /// One motion (`add_delta_to_event_history`): dropped when the last
    /// stored event is less than a millisecond older.
    pub fn push(&mut self, time: u32, delta: f64) {
        if self
            .samples
            .back()
            .is_some_and(|&(last, _)| last > time.wrapping_sub(1))
        {
            return;
        }
        if self.samples.len() == PAN_HISTORY_LEN {
            self.samples.pop_front();
        }
        self.samples.push_back((time, delta));
    }

    /// The velocity at `time`, the release (`calculate_velocity`).
    pub fn velocity(&self, time: u32) -> f64 {
        let from = time.saturating_sub(HISTORY_MS);
        let mut span: Option<(u32, u32)> = None;
        let mut sum = 0.0;
        for &(at, delta) in self.samples.iter().filter(|(at, _)| *at >= from) {
            span = Some(span.map_or((at, at), |(first, _)| (first, at)));
            sum += delta;
        }
        match span {
            Some((first, last)) if last > first => sum / f64::from(last - first),
            _ => 0.0,
        }
    }
}

/// One vertical pointer or touch drag (`Clutter.PanGesture` with
/// `pan-axis` Y): nothing moves until the drag has gone
/// [`DRAG_THRESHOLD`] px vertically; from then on each event's delta
/// moves the curtain, the threshold travel itself staying unused.
#[derive(Debug, Default, Clone)]
pub struct Pan {
    last_offset: f64,
    total: f64,
    recognized: bool,
    history: PanHistory,
}

impl Pan {
    pub fn new(time: u32) -> Self {
        let mut history = PanHistory::default();
        history.begin(time);
        Self {
            history,
            ..Self::default()
        }
    }

    /// The drag is `offset_y` px from where it started at `time`: the
    /// vertical delta to apply, once recognized.
    pub fn motion(&mut self, offset_y: f64, time: u32) -> Option<f64> {
        let delta = offset_y - self.last_offset;
        self.last_offset = offset_y;
        self.history.push(time, delta);
        self.total += delta;
        if !self.recognized && self.total.abs() < DRAG_THRESHOLD {
            return None;
        }
        self.recognized = true;
        Some(delta)
    }

    /// The vertical velocity (px/ms, downward positive) at the release.
    pub fn velocity(&self, time: u32) -> f64 {
        self.history.velocity(time)
    }
}

/// A swipe between the two pages (`SwipeTracker` confirmed with snap
/// points `[0, 1]` and the current progress, `_swipeBegin`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swipe {
    pub initial: f64,
    pub progress: f64,
    /// Where a cancelled swipe returns: the page it started nearest.
    pub cancel: f64,
}

impl Swipe {
    pub fn begin(progress: f64) -> Self {
        Self {
            initial: progress,
            progress,
            cancel: progress.round(),
        }
    }

    /// `_updateGesture`: `delta` swipe units over a page of `distance`.
    pub fn update(&mut self, delta: f64, distance: f64) -> f64 {
        self.progress = (self.progress + delta / distance.max(1.0)).clamp(0.0, 1.0);
        self.progress
    }

    /// Where the released swipe settles and how long it takes
    /// (`_getEndProgress` and `_endGesture`); `velocity` is in swipe
    /// units per ms, toward the prompt positive; `touchpad` picks the
    /// touchpad thresholds.
    pub fn end(&self, velocity: f64, distance: f64, cancelled: bool, touchpad: bool) -> (f64, f64) {
        release(
            self.progress,
            self.initial,
            self.cancel,
            velocity,
            distance,
            cancelled,
            touchpad,
        )
    }
}

/// `_findClosestPoint` over `[0, 1]`: a tie picks the first.
fn closest(pos: f64) -> f64 {
    if (1.0 - pos).abs() < pos.abs() {
        1.0
    } else {
        0.0
    }
}

/// `_getEndProgress` and `_endGesture` over snap points `[0, 1]`, with
/// the touch or (`touchpad`) the touchpad thresholds.
fn release(
    progress: f64,
    initial: f64,
    cancel: f64,
    velocity: f64,
    distance: f64,
    cancelled: bool,
    touchpad: bool,
) -> (f64, f64) {
    let (threshold, deceleration) = if touchpad {
        (VELOCITY_THRESHOLD_TOUCHPAD, DECELERATION_TOUCHPAD)
    } else {
        (VELOCITY_THRESHOLD_TOUCH, DECELERATION_TOUCH)
    };
    let end = if cancelled {
        cancel
    } else if velocity.abs() < threshold {
        closest(progress)
    } else {
        let slope = deceleration / (1.0 - deceleration) / 1000.0;
        let speed = velocity.abs();
        let travel = if speed > VELOCITY_CURVE_THRESHOLD {
            let c = slope / 2.0 / DECELERATION_PARABOLA_MULTIPLIER;
            let x = speed - VELOCITY_CURVE_THRESHOLD + c;
            slope * VELOCITY_CURVE_THRESHOLD + DECELERATION_PARABOLA_MULTIPLIER * x * x
                - DECELERATION_PARABOLA_MULTIPLIER * c * c
        } else {
            speed * slope
        };
        let pos = (travel * velocity.signum() + progress).clamp(0.0, 1.0);
        // `_findPointForProjection`: a projection that stays on the
        // starting page still moves one page in the swipe's direction.
        let prev = if pos >= 1.0 { 1.0 } else { 0.0 };
        let next = if pos <= 0.0 { 0.0 } else { 1.0 };
        let start = closest(initial);
        if velocity > 0.0 && prev == start {
            next
        } else if velocity <= 0.0 && next == start {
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
    let longest = MAX_ANIMATION_MS * (1.0 + points).log2();
    let mut duration = ((progress - end) / speed * DURATION_MULTIPLIER).abs();
    if duration > 0.0 {
        duration = duration.clamp(MIN_ANIMATION_MS, longest);
    }
    (end, duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_drag_moves_nothing_until_16_px_then_follows_each_event() {
        let mut pan = Pan::new(1000);
        assert_eq!(pan.motion(-10.0, 1010), None);
        assert_eq!(pan.motion(-15.9, 1020), None);
        // The event that crosses the threshold moves by its own delta.
        let delta = pan.motion(-26.0, 1030).unwrap();
        assert!(close(delta, -10.1));
        assert!(close(pan.motion(-36.0, 1040).unwrap(), -10.0));
        // Moving back down counts as well.
        assert!(close(pan.motion(-30.0, 1050).unwrap(), 6.0));
    }

    #[test]
    fn pan_velocity_is_clutters_last_150_ms() {
        let mut pan = Pan::new(0);
        for (i, y) in [-20.0, -40.0, -60.0, -80.0].into_iter().enumerate() {
            pan.motion(y, 40 * (i as u32 + 1));
        }
        // Press (0) and four 20 px moves over 160 ms; at 165 ms the press
        // has left the window: 80 px over 120 ms, every delta counted.
        assert!(close(pan.velocity(165), -80.0 / 120.0));
        // A pause before release: no recent motion, no velocity.
        assert_eq!(pan.velocity(500), 0.0);
        // Events within a millisecond of the last stored one are dropped.
        let mut history = PanHistory::default();
        history.begin(10);
        history.push(10, -5.0);
        history.push(20, -10.0);
        history.push(20, -10.0);
        history.push(30, -10.0);
        assert!(close(history.velocity(30), -20.0 / 20.0));
    }

    #[test]
    fn slow_releases_settle_on_the_nearer_page() {
        let mut swipe = Swipe::begin(0.0);
        assert!(close(swipe.update(90.0, 300.0), 0.3));
        let (end, duration) = swipe.end(0.0, 300.0, false, false);
        assert_eq!(end, 0.0);
        // Back at ANIMATION_BASE_VELOCITY: 0.3 / 0.002 * 3 = 450, capped.
        assert!(close(duration, 400.0));
        swipe.update(120.0, 300.0);
        let (end, duration) = swipe.end(0.1, 300.0, false, false);
        assert_eq!(end, 1.0);
        // Too slow to project: the nearer page, the prompt; capped at
        // 400 ms (0.3 / (0.1 / 300) * 3 = 2700 ms).
        assert!(close(duration, 400.0));
        // Exactly half way is a tie: the first snap point, the clock.
        let half = Swipe {
            initial: 0.0,
            progress: 0.5,
            cancel: 0.0,
        };
        assert_eq!(half.end(0.0, 300.0, false, false).0, 0.0);
        // Never past either page.
        let mut far = Swipe::begin(1.0);
        assert_eq!(far.update(500.0, 300.0), 1.0);
        assert_eq!(far.update(-900.0, 300.0), 0.0);
    }

    #[test]
    fn a_flick_reaches_the_other_page_from_a_short_drag() {
        let mut swipe = Swipe::begin(0.0);
        swipe.update(30.0, 300.0);
        // 0.6 px/ms toward the prompt beats the 0.3 touch threshold.
        let (end, duration) = swipe.end(0.6, 300.0, false, false);
        assert_eq!(end, 1.0);
        // (1 - 0.1) / (0.6 / 300) * 3 = 1350 ms, capped at 400.
        assert!(close(duration, 400.0));
        // A fast flick finishes sooner: 0.9 / (6 / 300) * 3 = 135 ms.
        let (_, fast) = swipe.end(6.0, 300.0, false, false);
        assert!(close(fast, 135.0));
        // Toward the clock from the prompt.
        let mut down = Swipe::begin(1.0);
        down.update(-30.0, 300.0);
        assert_eq!(down.end(-0.6, 300.0, false, false).0, 0.0);
        // Below the touch threshold the nearer page wins.
        assert_eq!(swipe.end(0.29, 300.0, false, false).0, 0.0);
        // Velocity against the end slows to the base rate, min 100 ms.
        let near = Swipe {
            initial: 0.0,
            progress: 0.99,
            cancel: 0.0,
        };
        let (end, duration) = near.end(0.0, 300.0, false, false);
        assert_eq!(end, 1.0);
        assert!(close(duration, 100.0));
    }

    #[test]
    fn a_cancelled_swipe_returns_to_where_it_began() {
        let mut swipe = Swipe::begin(0.0);
        swipe.update(250.0, 300.0);
        assert_eq!(swipe.end(5.0, 300.0, true, false).0, 0.0);
        let mut back = Swipe::begin(1.0);
        back.update(-250.0, 300.0);
        assert_eq!(back.end(-5.0, 300.0, true, false).0, 1.0);
        assert_eq!(back.end(-5.0, 300.0, true, true).0, 1.0);
    }

    /// swipeTracker.js `_getEndProgress` with `isTouchpad`: the release
    /// must beat 0.6 (not 0.3) to project, and projects with 0.997.
    #[test]
    fn touchpad_releases_use_the_touchpad_thresholds() {
        let mut swipe = Swipe::begin(0.0);
        swipe.update(30.0, TOUCHPAD_DISTANCE);
        // 0.5 delta/ms flicks a touch drag up, not a touchpad.
        assert_eq!(swipe.end(0.5, TOUCHPAD_DISTANCE, false, false).0, 1.0);
        assert_eq!(swipe.end(0.5, TOUCHPAD_DISTANCE, false, true).0, 0.0);
        // Past 0.6 it projects: 0.997 / 0.003 / 1000 * 0.7 = 0.23 more,
        // short of half way, yet `_findPointForProjection` moves on.
        let (end, duration) = swipe.end(0.7, TOUCHPAD_DISTANCE, false, true);
        assert_eq!(end, 1.0);
        // 0.9 / (0.7 / 300) * 3 = 1157 ms, capped at 400.
        assert!(close(duration, 400.0));
        // A fast one finishes sooner: 0.9 / (6 / 300) * 3 = 135 ms.
        let (_, fast) = swipe.end(6.0, TOUCHPAD_DISTANCE, false, true);
        assert!(close(fast, 135.0));
    }

    /// `EventHistory`: deltas of the last 150 ms over the span they
    /// cover, the first left out; nothing recent keeps everything.
    #[test]
    fn touchpad_history_is_gnomes_event_history() {
        let mut history = EventHistory::default();
        assert_eq!(history.velocity(), 0.0);
        history.append(1000, 0.0);
        assert_eq!(history.velocity(), 0.0, "one sample has no span");
        for (i, delta) in [10.0, 10.0, 10.0].into_iter().enumerate() {
            history.append(1000 + 20 * (i as u32 + 1), delta);
        }
        // 30 over 60 ms; the first sample's delta never counts.
        assert!(close(history.velocity(), 30.0 / 60.0));
        // At 1180 everything before 1030 goes.
        history.trim(1180);
        assert!(close(history.velocity(), 10.0 / 20.0));
        // Held still past 150 ms: `splice(0, -1)` removes nothing.
        history.trim(5000);
        assert!(close(history.velocity(), 10.0 / 20.0));
        history.append(5010, 40.0);
        assert!(
            close(history.velocity(), 50.0 / (5010.0 - 1040.0)),
            "an append after a pause keeps the stale samples once"
        );
        history.append(5020, 30.0);
        assert!(close(history.velocity(), 30.0 / 10.0));
        history.reset();
        assert_eq!(history.velocity(), 0.0);
    }

    #[test]
    fn the_hint_follows_touch_mode() {
        assert_eq!(hint_text(None, false), "Click or press a key");
        assert_eq!(hint_text(None, true), "Swipe up");
        let card = Some(tuna_auth_prompt::SMARTCARD_CLOCK_HINT);
        assert_eq!(hint_text(card, false), "Insert smartcard");
        assert_eq!(hint_text(card, true), "Insert smartcard");
    }
}
