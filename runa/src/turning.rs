//! Turning pages with a wheel, and with fingers on a touchpad or a screen that the pages follow and
//! that throw them as GNOME's `SwipeTracker` does.

use std::time::Duration;

use adw::shell;
use rune::{Anim, Curve, Drag, GesturePhase, Phase, Tx, WheelEvent};

use crate::direction;

/// How far fingers go up or down on a touchpad for a page, and how long a page stays when a wheel
/// turns.
const SMOOTH_STEP: f32 = 30.0;
const REST: f64 = 0.15;
/// A finger that has rested this long takes along what is under it: the `timeoutThreshold` of
/// GNOME's apps.
const TAKES: f64 = 0.2;
/// `PAGE_SWITCH_TIME`.
const PAGE_TIME: f32 = 0.3;

/// `EVENT_HISTORY_THRESHOLD_MS`, in seconds.
const HISTORY: f64 = 0.15;
/// `MIN_ANIMATION_DURATION` and `MAX_ANIMATION_DURATION`, in milliseconds.
const SHORTEST: f32 = 100.0;
const LONGEST: f32 = 400.0;
const VELOCITY_CURVE_THRESHOLD: f32 = 2.0;
const DECELERATION_PARABOLA_MULTIPLIER: f32 = 0.35;
const DURATION_MULTIPLIER: f32 = 3.0;
const ANIMATION_BASE_VELOCITY: f32 = 0.002;
const EPSILON: f32 = 0.005;

/// What fingers move the pages with.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Device {
    /// Slower than this, in points per millisecond, they are let go rather than thrown.
    threshold: f32,
    deceleration: f32,
}

const TOUCHPAD: Device = Device {
    threshold: 0.6,
    deceleration: 0.997,
};
const TOUCH: Device = Device {
    threshold: 0.3,
    deceleration: 0.998,
};

struct Fingers {
    /// Where the pages were when they came, and where they are, in pages.
    initial: f32,
    at: f32,
    /// How far they went, and when.
    moves: Vec<(f64, f32)>,
    device: Device,
}

impl Fingers {
    fn new(at: f32, device: Device, now: f64) -> Self {
        Self {
            initial: at,
            at,
            moves: vec![(now, 0.0)],
            device,
        }
    }

    /// Moves the content `by` points towards the later end, which brings an earlier page.
    fn go(&mut self, by: f32, now: f64, width: f32, last: f32) {
        self.moves.push((now, -by));
        let (lower, upper) = bounds(self.initial, last);
        self.at = (self.at - by / width).clamp(lower, upper);
    }
}

/// What a turn of the wheel does to the pages.
#[derive(Debug, PartialEq)]
pub enum Turn {
    Nothing,
    /// They are elsewhere, and the page is the same.
    Moved,
    To(usize),
}

impl Turn {
    /// Goes to its page, if it has one.
    pub fn apply(self, page: &mut usize, tx: &mut Tx) {
        match self {
            Turn::Nothing => tx.live_only(),
            Turn::Moved => tx.instant(),
            Turn::To(to) => {
                *page = to;
                tx.animated();
            }
        }
    }
}

/// How pages come to where they are.
#[derive(Default)]
pub struct Turning {
    /// Since when a wheel may turn a page again, and how far fingers have gone up or down.
    rested: f64,
    scrolled: f32,
    /// The last motion: from where, since when, and how many seconds it takes.
    from: f32,
    since: f64,
    time: f32,
    fingers: Option<Fingers>,
    /// When a finger came down on the screen, and how far sideways it is since.
    landed: f64,
    went: f32,
}

impl Turning {
    /// Where the pages are, in pages, on their way to `page`.
    fn at(&self, page: usize, now: f64) -> f32 {
        if let Some(fingers) = &self.fingers {
            return fingers.at;
        }
        let gone = match self.time > 0.0 {
            true => (((now - self.since) as f32) / self.time).clamp(0.0, 1.0),
            false => 1.0,
        };
        let eased = 1.0 - (1.0 - gone).powi(3);
        self.from + (page as f32 - self.from) * eased
    }

    /// Goes away from the page `was`, as when an arrow is pressed.
    pub fn turned(&mut self, was: usize, now: f64) {
        self.from = self.at(was, now);
        (self.since, self.time, self.fingers) = (now, shell::time(PAGE_TIME), None);
    }

    /// Where the pages are to be drawn, and how they get there.
    pub fn drawn(&self, page: usize) -> (f32, Anim) {
        match &self.fingers {
            Some(fingers) => (fingers.at, Anim::INSTANT),
            None => {
                let time = if self.time > 0.0 {
                    self.time
                } else {
                    shell::time(PAGE_TIME)
                };
                (
                    page as f32,
                    Curve::tween(time, shell::EASE_OUT_CUBIC).into(),
                )
            }
        }
    }

    /// Follows a wheel or fingers over pages `width` wide.
    pub fn wheel(
        &mut self,
        w: &WheelEvent,
        page: usize,
        pages: usize,
        width: f32,
        now: f64,
    ) -> Turn {
        let last = pages.saturating_sub(1);
        let dx = direction::along(w.dx);
        let sideways = w.precise && dx.abs() > w.dy.abs();
        let width = width.max(1.0);
        if w.phase == GesturePhase::Ended {
            self.scrolled = 0.0;
            return match self.fingers.take() {
                Some(fingers) => self.let_go(fingers, last as f32, width, (now, now)),
                None => Turn::Nothing,
            };
        }
        if sideways || self.fingers.is_some() {
            let initial = self.at(page, now);
            let device = if w.touch { TOUCH } else { TOUCHPAD };
            let fingers = self
                .fingers
                .get_or_insert_with(|| Fingers::new(initial, device, now));
            fingers.go(dx, now, width, last as f32);
            return Turn::Moved;
        }
        let by = if w.dy.abs() > dx.abs() { w.dy } else { dx };
        if w.precise {
            self.scrolled += by;
            if self.scrolled.abs() < SMOOTH_STEP {
                return Turn::Nothing;
            }
        }
        self.scrolled = 0.0;
        if by == 0.0 || now < self.rested {
            return Turn::Nothing;
        }
        self.rested = now + REST;
        // The content goes up when the wheel goes down.
        let to = match by < 0.0 {
            true => (page + 1).min(last),
            false => page.saturating_sub(1),
        };
        if to == page {
            return Turn::Nothing;
        }
        self.turned(page, now);
        Turn::To(to)
    }

    /// Whether a finger on the screen turns pages. On something that can be `carried` it does when
    /// it goes sideways at once, as in GNOME. Hears of all that a finger does until then.
    pub fn takes(&mut self, d: &Drag, carried: bool) -> bool {
        if d.phase == Phase::Down {
            (self.landed, self.went) = (d.time, 0.0);
            return false;
        }
        let at_once = !carried || d.time - self.landed < TAKES;
        let starts = d.phase == Phase::Move && at_once && d.dx.abs() > d.dy.abs();
        d.touch() && (starts || self.fingers.as_ref().is_some_and(|f| f.device == TOUCH))
    }

    /// Follows a finger on the screen that [`Self::takes`] the pages.
    pub fn finger(&mut self, d: &Drag, page: usize, pages: usize, width: f32, now: f64) -> Turn {
        let last = pages.saturating_sub(1) as f32;
        let width = width.max(1.0);
        if d.phase != Phase::Up {
            let initial = self.at(page, now);
            let landed = self.landed;
            let fingers = self
                .fingers
                .get_or_insert_with(|| Fingers::new(initial, TOUCH, landed));
            let went = direction::along(d.dx);
            fingers.go(went - self.went, d.time, width, last);
            self.went = went;
            return Turn::Moved;
        }
        let Some(fingers) = self.fingers.take() else {
            return Turn::Nothing;
        };
        if d.cancelled() {
            (self.from, self.since, self.time) = (fingers.at, now, shell::time(PAGE_TIME));
            return Turn::To(closest(fingers.initial, last) as usize);
        }
        self.let_go(fingers, last, width, (d.time, now))
    }

    /// `up` is when the fingers left, on the clock of their moves.
    fn let_go(&mut self, fingers: Fingers, last: f32, width: f32, (up, now): (f64, f64)) -> Turn {
        let velocity = velocity(&fingers.moves, up);
        let (page, time) = end(
            fingers.at,
            fingers.initial,
            velocity,
            width,
            fingers.device,
            last,
        );
        (self.from, self.since, self.time) = (fingers.at, now, shell::time(time.as_secs_f32()));
        Turn::To(page as usize)
    }
}

/// Points per millisecond over the last moves.
fn velocity(moves: &[(f64, f32)], now: f64) -> f32 {
    let kept = moves.partition_point(|(at, _)| *at < now - HISTORY);
    // Without any new one GNOME keeps them all.
    let moves = if kept == moves.len() {
        moves
    } else {
        &moves[kept..]
    };
    let (Some(first), Some(last)) = (moves.first(), moves.last()) else {
        return 0.0;
    };
    let time = (last.0 - first.0) as f32 * 1000.0;
    if time <= 0.0 {
        return 0.0;
    }
    moves[1..].iter().map(|(_, by)| by).sum::<f32>() / time
}

/// The page next to a place, the earlier one in the middle.
fn closest(at: f32, last: f32) -> f32 {
    let below = at.floor().clamp(0.0, last);
    let above = (below + 1.0).min(last);
    match (at - below).abs() <= (above - at).abs() {
        true => below,
        false => above,
    }
}

/// How far fingers can move the pages: one further than where they were.
fn bounds(initial: f32, last: f32) -> (f32, f32) {
    let page = closest(initial, last);
    let (before, after) = match (page - initial).abs() < EPSILON {
        true => (page, page),
        false => (initial.floor().max(0.0), initial.ceil().min(last)),
    };
    ((before - 1.0).max(0.0), (after + 1.0).min(last))
}

/// `_getEndProgress`.
fn end_page(at: f32, initial: f32, velocity: f32, device: Device, last: f32) -> f32 {
    if velocity.abs() < device.threshold {
        return closest(at, last);
    }
    let slope = device.deceleration / (1.0 - device.deceleration) / 1000.0;
    let speed = velocity.abs();
    let travel = if speed > VELOCITY_CURVE_THRESHOLD {
        let much = DECELERATION_PARABOLA_MULTIPLIER;
        let c = slope / 2.0 / much;
        let x = speed - VELOCITY_CURVE_THRESHOLD + c;
        slope * VELOCITY_CURVE_THRESHOLD + much * x * x - much * c * c
    } else {
        speed * slope
    };
    let (lower, upper) = bounds(initial, last);
    let there = (travel * velocity.signum() + at).clamp(lower, upper);
    let start = closest(initial, last);
    let (before, after) = (there.floor(), there.ceil());
    if velocity > 0.0 && before == start {
        after
    } else if velocity < 0.0 && after == start {
        before
    } else {
        closest(there, last)
    }
}

/// `_endGesture`: the page and the time it takes to get there.
fn end(
    at: f32,
    initial: f32,
    velocity: f32,
    width: f32,
    device: Device,
    last: f32,
) -> (f32, Duration) {
    let page = end_page(at, initial, velocity, device, last);
    let mut speed = velocity / width;
    if (page - at) * speed <= 0.0 {
        speed = ANIMATION_BASE_VELOCITY;
    }
    let pages = (at - page).abs().ceil().max(1.0);
    let longest = LONGEST * (1.0 + pages).log2();
    let time = ((at - page) / speed * DURATION_MULTIPLIER).abs();
    let time = match time > 0.0 {
        true => time.clamp(SHORTEST, longest),
        false => 0.0,
    };
    (page, Duration::from_secs_f32(time / 1000.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingers(dx: f32, phase: GesturePhase) -> WheelEvent {
        let mut w = WheelEvent::default();
        (w.dx, w.precise, w.phase) = (dx, true, phase);
        w
    }

    #[test]
    fn pages_follow_the_fingers() {
        let mut t = Turning::default();
        let to = |t: &mut Turning, dx, phase, now| t.wheel(&fingers(dx, phase), 1, 4, 1000.0, now);
        // The page was the first one before, for a long time.
        t.turned(1, -10.0);
        assert_eq!(to(&mut t, -100.0, GesturePhase::Moved, 0.0), Turn::Moved);
        assert_eq!(t.drawn(1).0, 1.1);
        // Up and down belong to it now.
        let mut down = fingers(0.0, GesturePhase::Moved);
        down.dy = -60.0;
        assert_eq!(t.wheel(&down, 1, 4, 1000.0, 0.1), Turn::Moved);
        // No further than the next page.
        to(&mut t, -5000.0, GesturePhase::Moved, 0.2);
        assert_eq!(t.drawn(1).0, 2.0);
        to(&mut t, 1400.0, GesturePhase::Moved, 0.3);
        assert_eq!(t.drawn(1).0, 0.6);
        // Let go after a rest: the page that is next to it.
        to(&mut t, 0.0, GesturePhase::Moved, 8.95);
        assert_eq!(to(&mut t, 0.0, GesturePhase::Ended, 9.0), Turn::To(1));
        assert_eq!(t.drawn(1).0, 1.0);
    }

    #[test]
    fn a_throw_goes_on() {
        let mut t = Turning::default();
        for n in 0..5 {
            let w = fingers(-10.0, GesturePhase::Moved);
            t.wheel(&w, 0, 3, 1000.0, f64::from(n) * 0.008);
        }
        let end = fingers(0.0, GesturePhase::Ended);
        assert_eq!(t.wheel(&end, 0, 3, 1000.0, 0.033), Turn::To(1));
        assert!(t.time >= 0.1 && t.time <= 0.4);
        // It can be caught on its way.
        let on_way = t.at(1, 0.033 + f64::from(t.time) / 2.0);
        assert!(on_way > 0.05 && on_way < 1.0);
    }

    #[test]
    fn it_ends_where_gnomes_does() {
        let page = |at, initial, velocity, device| end_page(at, initial, velocity, device, 3.0);
        assert_eq!(page(1.4, 1.0, 0.5, TOUCHPAD), 1.0);
        assert_eq!(page(1.4, 1.0, 0.5, TOUCH), 2.0);
        assert_eq!(page(1.1, 1.0, 0.7, TOUCHPAD), 2.0);
        assert_eq!(page(0.9, 1.0, -0.7, TOUCHPAD), 0.0);
        // Never over two pages.
        assert_eq!(page(1.1, 1.0, 9.0, TOUCHPAD), 2.0);
        assert_eq!(bounds(1.0, 3.0), (0.0, 2.0));
        assert_eq!(bounds(1.5, 3.0), (0.0, 3.0));
        let (_, slow) = end(1.4, 1.0, 0.0, 1000.0, TOUCHPAD, 3.0);
        assert_eq!(slow.as_millis(), 400);
    }

    #[test]
    fn a_wheel_rests_after_a_page() {
        let mut t = Turning::default();
        let mut w = WheelEvent::default();
        w.dy = -60.0;
        assert_eq!(t.wheel(&w, 0, 3, 1000.0, 1.0), Turn::To(1));
        assert_eq!(t.wheel(&w, 1, 3, 1000.0, 1.1), Turn::Nothing);
        assert_eq!(t.wheel(&w, 1, 3, 1000.0, 1.2), Turn::To(2));
        assert_eq!(t.wheel(&w, 2, 3, 1000.0, 1.4), Turn::Nothing);
    }
}
