//! Shake to find the pointer (#1647): a Tuna extension beyond GNOME 51,
//! which has only the request gnome-shell#4027 and design whiteboards#229.
//!
//! The detector follows KWin's shake cursor effect
//! (`src/plugins/shakecursor/shakedetector.cpp`, Plasma 6, by Vlad
//! Zahorodnii) and its defaults (`shakecursorconfig.kcfg`):
//!
//! - positions older than `TimeInterval` = 1000 ms are dropped;
//! - consecutive moves in the same direction on both axes (within 1 px)
//!   merge into one stroke;
//! - the path is a shake when its length exceeds `Sensitivity` = 4 times
//!   the diagonal of its bounding box, and that diagonal is at least
//!   100 logical pixels;
//! - motion with a button held (drags) resets it, and motion is ignored
//!   while the pointer is locked or confined.
//!
//! The cursor then grows to `Magnification` = 3 times its size, each
//! further shake adds `OverMagnification` = 1, over 200 ms in-out cubic,
//! and it shrinks back 2 s after the last shake. Tuna caps the size at
//! [`MAX_MAGNIFICATION`]. With reduced motion the size jumps.

use std::collections::VecDeque;
use std::time::Duration;

use smithay::utils::{Logical, Point};
use tuna_shell_control::MotionPolicy;

/// KWin `TimeInterval`.
pub const INTERVAL: Duration = Duration::from_millis(1000);
/// KWin `Sensitivity`: path length over bounding-box diagonal.
pub const SENSITIVITY: f64 = 4.0;
/// KWin's minimum bounding-box diagonal, logical pixels.
pub const MIN_DIAGONAL: f64 = 100.0;
/// KWin `Magnification`.
pub const MAGNIFICATION: f64 = 3.0;
/// KWin `OverMagnification`: added by each shake while enlarged.
pub const OVER_MAGNIFICATION: f64 = 1.0;
/// Tuna's cap on repeated shakes.
pub const MAX_MAGNIFICATION: f64 = 5.0;
/// KWin's grow and shrink animation.
pub const ANIMATION: Duration = Duration::from_millis(200);
/// KWin's deflate timer.
pub const HOLD: Duration = Duration::from_millis(2000);
/// KWin's `sameSign` tolerance.
const TOLERANCE: f64 = 1.0;

fn same_sign(a: f64, b: f64) -> bool {
    (a >= -TOLERANCE && b >= -TOLERANCE) || (a <= TOLERANCE && b <= TOLERANCE)
}

/// KWin's shake detector on logical pointer positions.
#[derive(Debug, Default)]
pub struct Detector {
    history: VecDeque<(Point<f64, Logical>, Duration)>,
}

impl Detector {
    pub fn reset(&mut self) {
        self.history.clear();
    }

    /// Feed the pointer's new position at `time`; whether it completed a
    /// shake.
    pub fn update(&mut self, pos: Point<f64, Logical>, time: Duration) -> bool {
        while self
            .history
            .front()
            .is_some_and(|(_, t)| time.saturating_sub(*t) >= INTERVAL)
        {
            self.history.pop_front();
        }
        let n = self.history.len();
        if n >= 2 {
            let (last, _) = self.history[n - 1];
            let (prev, _) = self.history[n - 2];
            if same_sign(last.x - prev.x, pos.x - last.x)
                && same_sign(last.y - prev.y, pos.y - last.y)
            {
                self.history[n - 1] = (pos, time);
                return false;
            }
        }
        self.history.push_back((pos, time));
        let first = self.history[0].0;
        let (mut left, mut top, mut right, mut bottom) = (first.x, first.y, first.x, first.y);
        let mut distance = 0.0;
        for (a, b) in self.history.iter().zip(self.history.iter().skip(1)) {
            distance += (b.0.x - a.0.x).hypot(b.0.y - a.0.y);
            left = left.min(b.0.x);
            top = top.min(b.0.y);
            right = right.max(b.0.x);
            bottom = bottom.max(b.0.y);
        }
        let diagonal = (right - left).hypot(bottom - top);
        if diagonal < MIN_DIAGONAL {
            return false;
        }
        if distance / diagonal > SENSITIVITY {
            self.history.clear();
            return true;
        }
        false
    }
}

/// In-out cubic, as Qt's `QEasingCurve::InOutCubic`.
fn in_out_cubic(t: f64) -> f64 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Shake to find: the detector and the cursor's magnification over time.
#[derive(Debug)]
pub struct ShakeToFind {
    enabled: bool,
    detector: Detector,
    /// The magnification being animated towards.
    target: f64,
    /// Where the current animation started, from what, and how long it
    /// lasts (zero under reduced motion).
    from: f64,
    started: Duration,
    duration: Duration,
    /// When the enlarged cursor shrinks back.
    deflate_at: Option<Duration>,
    shakes: u32,
}

impl Default for ShakeToFind {
    fn default() -> Self {
        Self {
            enabled: false,
            detector: Detector::default(),
            target: 1.0,
            from: 1.0,
            started: Duration::ZERO,
            duration: Duration::ZERO,
            deflate_at: None,
            shakes: 0,
        }
    }
}

impl ShakeToFind {
    /// Follow `org.tuna.shell.pointer shake-to-find`; off restores the
    /// cursor at once.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.settle();
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Back to the normal size with no history: off, locked, or the
    /// pointer captured.
    pub fn settle(&mut self) {
        self.detector.reset();
        self.target = 1.0;
        self.from = 1.0;
        self.duration = Duration::ZERO;
        self.deflate_at = None;
    }

    fn animate_to(&mut self, target: f64, now: Duration, motion: MotionPolicy) {
        if self.target == target {
            return;
        }
        self.from = self.magnification(now);
        self.target = target;
        self.started = now;
        // A size change, not a transition the user follows: KWin ignores
        // the animation speed. Reduced motion jumps.
        self.duration = if motion.allows_motion() {
            ANIMATION
        } else {
            Duration::ZERO
        };
    }

    /// One pointer motion to `pos` at `now`. `suppressed` while a button
    /// is held, a client locks or confines the pointer, or a grab or the
    /// lock screen owns it. Returns whether this motion was a shake.
    pub fn motion(
        &mut self,
        pos: Point<f64, Logical>,
        now: Duration,
        suppressed: bool,
        motion: MotionPolicy,
    ) -> bool {
        self.tick(now, motion);
        if !self.enabled {
            return false;
        }
        if suppressed {
            self.detector.reset();
            return false;
        }
        if !self.detector.update(pos, now) {
            return false;
        }
        let target = if self.target == 1.0 {
            MAGNIFICATION
        } else {
            (self.target + OVER_MAGNIFICATION).min(MAX_MAGNIFICATION)
        };
        self.animate_to(target, now, motion);
        self.deflate_at = Some(now + HOLD);
        self.shakes = self.shakes.saturating_add(1);
        true
    }

    /// Start shrinking once the hold has passed.
    pub fn tick(&mut self, now: Duration, motion: MotionPolicy) {
        if self.deflate_at.is_some_and(|at| now >= at) {
            self.deflate_at = None;
            self.animate_to(1.0, now, motion);
        }
    }

    /// The cursor's magnification at `now`.
    pub fn magnification(&self, now: Duration) -> f64 {
        if self.duration.is_zero() {
            return self.target;
        }
        let t = (now.saturating_sub(self.started).as_secs_f64() / self.duration.as_secs_f64())
            .clamp(0.0, 1.0);
        self.from + (self.target - self.from) * in_out_cubic(t)
    }

    /// Whether the cursor is enlarged or changing size: frames must keep
    /// coming until it is back to normal.
    pub fn animating(&self, now: Duration) -> bool {
        self.target != 1.0
            || self.deflate_at.is_some()
            || (!self.duration.is_zero() && now.saturating_sub(self.started) < self.duration)
    }

    pub fn snapshot(&self, now: Duration) -> serde_json::Value {
        serde_json::json!({
            "enabled": self.enabled,
            "magnification": self.magnification(now),
            "target": self.target,
            "shakes": self.shakes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::MotionLevel;

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        (x, y).into()
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// Feed `points` every `step` ms from `start`; whether any shook.
    fn feed(d: &mut Detector, points: &[(f64, f64)], start: u64, step: u64) -> bool {
        let mut shook = false;
        for (i, (x, y)) in points.iter().enumerate() {
            shook |= d.update(p(*x, *y), ms(start + step * i as u64));
        }
        shook
    }

    /// A horizontal shake: `strokes` strokes of `amplitude` px, each made
    /// of a few motion events.
    fn shake(strokes: usize, amplitude: f64) -> Vec<(f64, f64)> {
        let mut out = vec![(500.0, 400.0)];
        for s in 0..strokes {
            let (from, to) = if s % 2 == 0 {
                (500.0, 500.0 + amplitude)
            } else {
                (500.0 + amplitude, 500.0)
            };
            for k in 1..=4 {
                out.push((from + (to - from) * k as f64 / 4.0, 400.0 + (s % 3) as f64));
            }
        }
        out
    }

    #[test]
    fn a_quick_back_and_forth_shake_triggers() {
        let mut d = Detector::default();
        // Six 200 px strokes in under a second: path 1200 over a ~200 px
        // diagonal.
        assert!(feed(&mut d, &shake(6, 200.0), 0, 30));
    }

    #[test]
    fn fast_straight_moves_and_slow_or_small_wiggles_do_not() {
        // A fast fling across the screen.
        let mut d = Detector::default();
        let fling: Vec<_> = (0..40).map(|i| (f64::from(i) * 50.0, 300.0)).collect();
        assert!(!feed(&mut d, &fling, 0, 8));
        // There and back once: path twice the diagonal.
        let mut d = Detector::default();
        assert!(!feed(&mut d, &shake(2, 400.0), 0, 20));
        // Back-and-forth but small: diagonal under 100 px (fine positioning).
        let mut d = Detector::default();
        assert!(!feed(&mut d, &shake(12, 60.0), 0, 15));
        // The same shake as above, but slow: strokes fall out of the 1 s
        // window before enough of them add up.
        let mut d = Detector::default();
        assert!(!feed(&mut d, &shake(6, 200.0), 0, 120));
        // A circle traced quickly: path about pi times the diagonal.
        let mut d = Detector::default();
        let circle: Vec<_> = (0..=64)
            .map(|i| {
                let a = f64::from(i) / 64.0 * std::f64::consts::TAU;
                (500.0 + 150.0 * a.cos(), 400.0 + 150.0 * a.sin())
            })
            .collect();
        assert!(!feed(&mut d, &circle, 0, 10));
    }

    #[test]
    fn same_direction_motion_merges_into_one_stroke() {
        let mut d = Detector::default();
        for i in 0..10 {
            d.update(p(f64::from(i) * 10.0, 0.0), ms(i as u64));
        }
        assert_eq!(d.history.len(), 2);
    }

    #[test]
    fn grows_holds_and_shrinks_like_kwin() {
        let full = MotionPolicy::default();
        let mut s = ShakeToFind::default();
        // Off by default: nothing happens.
        let points = shake(6, 200.0);
        for (i, (x, y)) in points.iter().enumerate() {
            assert!(!s.motion(p(*x, *y), ms(30 * i as u64), false, full));
        }
        assert_eq!(s.magnification(ms(1000)), 1.0);
        s.set_enabled(true);
        let mut at = None;
        for (i, (x, y)) in points.iter().enumerate() {
            let now = ms(1000 + 30 * i as u64);
            if s.motion(p(*x, *y), now, false, full) {
                at = Some(now);
                break;
            }
        }
        let at = at.expect("the shake is detected");
        assert_eq!(s.magnification(at), 1.0);
        let mid = s.magnification(at + ms(100));
        assert!((mid - 2.0).abs() < 1e-9, "in-out cubic halfway: {mid}");
        assert_eq!(s.magnification(at + ANIMATION), MAGNIFICATION);
        assert!(s.animating(at + ms(1000)));
        // Held for two seconds, then shrinks over 200 ms.
        s.tick(at + HOLD - ms(1), full);
        assert_eq!(s.magnification(at + HOLD - ms(1)), MAGNIFICATION);
        s.tick(at + HOLD, full);
        assert_eq!(s.magnification(at + HOLD + ANIMATION), 1.0);
        assert!(!s.animating(at + HOLD + ANIMATION));
    }

    #[test]
    fn shaking_again_grows_further_up_to_the_cap() {
        let full = MotionPolicy::default();
        let mut s = ShakeToFind::default();
        s.set_enabled(true);
        let mut t = 0;
        for want in [3.0, 4.0, 5.0, 5.0] {
            let mut shook = false;
            for (x, y) in shake(6, 200.0) {
                shook |= s.motion(p(x, y), ms(t), false, full);
                t += 30;
            }
            assert!(shook);
            assert_eq!(s.magnification(ms(t) + ANIMATION), want);
        }
    }

    #[test]
    fn drags_captures_and_reduced_motion() {
        let full = MotionPolicy::default();
        let mut s = ShakeToFind::default();
        s.set_enabled(true);
        // A button held (a drag) or a locked/confined pointer: never.
        for (i, (x, y)) in shake(8, 200.0).into_iter().enumerate() {
            assert!(!s.motion(p(x, y), ms(30 * i as u64), true, full));
        }
        assert_eq!(s.magnification(ms(2000)), 1.0);
        // Reduced motion: the size jumps, no in-between frame.
        let reduced = MotionPolicy::new(MotionLevel::FadeOnly, 1.0);
        let mut s = ShakeToFind::default();
        s.set_enabled(true);
        let mut at = None;
        for (i, (x, y)) in shake(6, 200.0).into_iter().enumerate() {
            if s.motion(p(x, y), ms(30 * i as u64), false, reduced) {
                at = Some(ms(30 * i as u64));
            }
        }
        let at = at.unwrap();
        assert_eq!(s.magnification(at), MAGNIFICATION);
        s.tick(at + HOLD, reduced);
        assert_eq!(s.magnification(at + HOLD), 1.0);
        // Turning it off restores the cursor at once.
        let mut s = ShakeToFind::default();
        s.set_enabled(true);
        for (i, (x, y)) in shake(6, 200.0).into_iter().enumerate() {
            s.motion(p(x, y), ms(30 * i as u64), false, full);
        }
        s.set_enabled(false);
        assert_eq!(s.magnification(ms(10_000)), 1.0);
        assert!(!s.animating(ms(10_000)));
    }
}
