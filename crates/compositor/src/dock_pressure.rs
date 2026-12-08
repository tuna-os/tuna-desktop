//! Dash to Dock's pressure reveal (`require-pressure-to-show`): a hidden
//! dock's edge strip (the shell's `tuna-shell-dock-edge` layer surface)
//! is a pointer barrier along its output's edge, as GNOME Shell's
//! `PressureBarrier` (pressureBarrier.js) is for the dock: relative
//! pointer motion pushing past the edge while the pointer sits on the
//! strip adds up, and once it reaches the threshold within a second the
//! shell is told to show the dock. Leaving the strip starts over; one push
//! reveals once.
//!
//! Absolute motion (a nested backend, a tablet) carries no push: reaching
//! the strip at all reveals at once there ([`DockPressure::reached`]).

use smithay::utils::{Logical, Point, Rectangle};
use std::collections::VecDeque;

/// GNOME's `PressureBarrier` timeout: pressure older than this is dropped.
pub const PRESSURE_TIMEOUT_MS: u64 = 1000;

/// Which edge of its output a strip lies along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// One barrier: the strip's rectangle in global logical space, its
/// output and the edge it pushes against.
#[derive(Debug, Clone, PartialEq)]
pub struct Barrier {
    pub output: String,
    pub rect: Rectangle<i32, Logical>,
    pub side: Side,
}

/// The side of `output` that `strip` lies along, if it touches one.
pub fn side_of(strip: Rectangle<i32, Logical>, output: Rectangle<i32, Logical>) -> Option<Side> {
    let (sx, sy, sw, sh) = (strip.loc.x, strip.loc.y, strip.size.w, strip.size.h);
    let (ox, oy, ow, oh) = (output.loc.x, output.loc.y, output.size.w, output.size.h);
    if sw >= sh {
        if sy + sh == oy + oh {
            Some(Side::Bottom)
        } else if sy == oy {
            Some(Side::Top)
        } else {
            None
        }
    } else if sx == ox {
        Some(Side::Left)
    } else if sx + sw == ox + ow {
        Some(Side::Right)
    } else {
        None
    }
}

/// How far `delta` pushes past `side`.
fn push(side: Side, delta: Point<f64, Logical>) -> f64 {
    match side {
        Side::Bottom => delta.y,
        Side::Top => -delta.y,
        Side::Right => delta.x,
        Side::Left => -delta.x,
    }
    .max(0.0)
}

/// Whether `pos` lies on `rect`, its far edge included (a pointer clamped
/// to the output sits on the last pixel).
fn on(rect: Rectangle<i32, Logical>, pos: Point<f64, Logical>) -> bool {
    pos.x >= f64::from(rect.loc.x)
        && pos.x < f64::from(rect.loc.x + rect.size.w)
        && pos.y >= f64::from(rect.loc.y)
        && pos.y < f64::from(rect.loc.y + rect.size.h)
}

/// A push on one barrier: its index, the pushes within the timeout as
/// `(time_ms, pixels)`, and whether it already revealed.
type Push = (usize, VecDeque<(u64, f64)>, bool);

/// The barriers' accumulated pressure.
#[derive(Debug, Default)]
pub struct DockPressure {
    barriers: Vec<Barrier>,
    threshold: f64,
    /// The barrier being pushed: its index, the pushes in the timeout and
    /// whether it already revealed.
    pushing: Option<Push>,
    /// The barrier the pointer reached with absolute motion.
    reached: Option<usize>,
}

impl DockPressure {
    /// The barriers now and the threshold in logical pixels (0: off).
    pub fn set(&mut self, barriers: Vec<Barrier>, threshold: u32) {
        if barriers != self.barriers {
            self.pushing = None;
            self.reached = None;
        }
        self.barriers = barriers;
        self.threshold = f64::from(threshold);
    }

    /// Relative motion `delta` from `from` at `time_ms`: the output whose
    /// dock it reveals, once.
    pub fn motion(
        &mut self,
        from: Point<f64, Logical>,
        delta: Point<f64, Logical>,
        time_ms: u64,
    ) -> Option<String> {
        if self.threshold <= 0.0 {
            return None;
        }
        let Some(index) = self.barriers.iter().position(|b| on(b.rect, from)) else {
            self.pushing = None;
            return None;
        };
        let barrier = &self.barriers[index];
        let pushed = push(barrier.side, delta);
        if !matches!(&self.pushing, Some((at, _, _)) if *at == index) {
            self.pushing = Some((index, VecDeque::new(), false));
        }
        let (_, events, revealed) = self.pushing.as_mut()?;
        if pushed <= 0.0 || *revealed {
            return None;
        }
        events.push_back((time_ms, pushed));
        while events
            .front()
            .is_some_and(|(t, _)| time_ms.saturating_sub(*t) > PRESSURE_TIMEOUT_MS)
        {
            events.pop_front();
        }
        let total: f64 = events.iter().map(|(_, p)| p).sum();
        if total >= self.threshold {
            *revealed = true;
            return Some(barrier.output.clone());
        }
        None
    }

    /// Absolute motion to `pos` (no push to measure): reaching a strip
    /// reveals its dock at once, once per arrival.
    pub fn reached(&mut self, pos: Point<f64, Logical>) -> Option<String> {
        if self.threshold <= 0.0 {
            return None;
        }
        let index = self.barriers.iter().position(|b| on(b.rect, pos));
        if index == self.reached {
            return None;
        }
        self.reached = index;
        index.map(|i| self.barriers[i].output.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn bottom() -> Barrier {
        Barrier {
            output: "DP-1".into(),
            rect: rect(400, 799, 480, 1),
            side: Side::Bottom,
        }
    }

    #[test]
    fn strips_name_the_edge_they_lie_on() {
        let output = rect(1280, 0, 1920, 1080);
        assert_eq!(
            side_of(rect(1500, 1079, 400, 1), output),
            Some(Side::Bottom)
        );
        assert_eq!(side_of(rect(1500, 32, 400, 1), output), None);
        assert_eq!(side_of(rect(1500, 0, 400, 1), output), Some(Side::Top));
        assert_eq!(side_of(rect(1280, 300, 1, 400), output), Some(Side::Left));
        assert_eq!(side_of(rect(3199, 300, 1, 400), output), Some(Side::Right));
    }

    #[test]
    fn pushing_past_the_edge_reveals_at_the_threshold_once() {
        let mut pressure = DockPressure::default();
        pressure.set(vec![bottom()], 100);
        let at = Point::from((500.0, 799.0));
        let push = |dy| Point::from((0.0, dy));
        assert_eq!(pressure.motion(at, push(40.0), 0), None);
        // Sideways and inward motion add nothing.
        assert_eq!(pressure.motion(at, Point::from((30.0, -5.0)), 10), None);
        assert_eq!(pressure.motion(at, push(40.0), 20), None);
        assert_eq!(pressure.motion(at, push(30.0), 30), Some("DP-1".into()));
        // Pushing on reveals no more until the pointer leaves.
        assert_eq!(pressure.motion(at, push(500.0), 40), None);
        let away = Point::from((500.0, 700.0));
        assert_eq!(pressure.motion(away, push(1.0), 50), None);
        assert_eq!(pressure.motion(at, push(120.0), 60), Some("DP-1".into()));
    }

    #[test]
    fn pressure_older_than_a_second_lapses() {
        let mut pressure = DockPressure::default();
        pressure.set(vec![bottom()], 100);
        let at = Point::from((500.0, 799.0));
        assert_eq!(pressure.motion(at, Point::from((0.0, 60.0)), 0), None);
        assert_eq!(pressure.motion(at, Point::from((0.0, 60.0)), 1500), None);
        assert_eq!(
            pressure.motion(at, Point::from((0.0, 60.0)), 1600),
            Some("DP-1".into())
        );
    }

    #[test]
    fn off_the_strip_or_with_no_threshold_nothing_reveals() {
        let mut pressure = DockPressure::default();
        pressure.set(vec![bottom()], 100);
        // Beside the strip, on the same edge.
        let beside = Point::from((100.0, 799.0));
        assert_eq!(pressure.motion(beside, Point::from((0.0, 500.0)), 0), None);
        pressure.set(vec![bottom()], 0);
        let at = Point::from((500.0, 799.0));
        assert_eq!(pressure.motion(at, Point::from((0.0, 500.0)), 0), None);
        assert_eq!(pressure.reached(at), None);
    }

    #[test]
    fn absolute_motion_reveals_on_arrival() {
        let mut pressure = DockPressure::default();
        pressure.set(vec![bottom()], 100);
        let at = Point::from((500.0, 799.0));
        assert_eq!(pressure.reached(at), Some("DP-1".into()));
        assert_eq!(pressure.reached(Point::from((510.0, 799.0))), None);
        assert_eq!(pressure.reached(Point::from((500.0, 600.0))), None);
        assert_eq!(pressure.reached(at), Some("DP-1".into()));
    }
}
