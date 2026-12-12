//! GNOME 51's overview startup animation (`runStartupAnimation`,
//! js/ui/overviewControls.js:798-860). The session starts in the overview;
//! the controls fade in over `STARTUP_ANIMATION_TIME` (500 ms,
//! layout.js:21), the search bar falls from above the monitor over the same
//! time, and the dash rises from below it after a further 500 ms delay, all
//! ease-out-quad.
//!
//! The fade is a fade and the fall and rise are motion under the shared
//! motion policy: Reduced Motion keeps only the fade, animations off land
//! at once. This module is the pure timeline; `overview.rs` samples it on
//! [`crate::anim_clock`] so a proof can hold the clock at exact delays.
use crate::grid_animation::{lerp, Curve, Motion};

/// `STARTUP_ANIMATION_TIME`.
pub const STARTUP_MS: f64 = 500.0;

/// Whether this shell was started for the session's startup overview.
///
/// GNOME plays `runStartupAnimation` only when the session starts in the
/// overview. A shell launched on the desktop (the usual nested/proof
/// session) must not replay it on the first overview opened by hand.
pub fn session_startup() -> bool {
    startup_session(std::env::var_os(tuna_shell_control::STARTUP_OVERVIEW_ENV).as_deref())
}

/// [`session_startup`] over the marker's value, for tests.
pub fn startup_session(marker: Option<&std::ffi::OsStr>) -> bool {
    marker
        == Some(std::ffi::OsStr::new(
            tuna_shell_control::STARTUP_OVERVIEW_ENV_VALUE,
        ))
}

/// What the overview's controls look like at one moment of the startup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The controls' opacity, 0 to 1.
    pub opacity: f64,
    /// The search bar's vertical offset in px (negative: above its place).
    pub search_y: f64,
    /// The dash's vertical offset in px (positive: below its place).
    pub dash_y: f64,
    /// Everything has landed.
    pub done: bool,
}

/// How far the search bar starts above its place:
/// `-(yOffset + height)`, with `top` the bar's distance from the
/// monitor's top edge.
pub fn search_start(top: f64, height: f64) -> f64 {
    -(top + height)
}

/// How far the dash starts below its place: `height + margin_bottom`.
pub fn dash_start(height: f64, margin_bottom: f64) -> f64 {
    height + margin_bottom
}

fn ease(from: f64, to: f64, elapsed_ms: f64, delay_ms: f64, duration_ms: f64) -> f64 {
    if duration_ms <= 0.0 {
        return to;
    }
    let t = (elapsed_ms - delay_ms) / duration_ms;
    if t <= 0.0 {
        from
    } else if t >= 1.0 {
        to
    } else {
        lerp(from, to, Curve::OutQuad.at(t))
    }
}

/// The frame `elapsed_ms` after the startup began. `search_from` and
/// `dash_from` are the offsets the two start at ([`search_start`],
/// [`dash_start`]).
pub fn frame(elapsed_ms: f64, policy: Motion, search_from: f64, dash_from: f64) -> Frame {
    let fades = policy.allows_fades();
    let moves = policy.allows_motion();
    let time = if fades || moves {
        policy.adjust_ms(STARTUP_MS)
    } else {
        0.0
    };
    let opacity = if fades {
        ease(0.0, 1.0, elapsed_ms, 0.0, time)
    } else {
        1.0
    };
    let (search_y, dash_y) = if moves {
        (
            ease(search_from, 0.0, elapsed_ms, 0.0, time),
            ease(dash_from, 0.0, elapsed_ms, time, time),
        )
    } else {
        (0.0, 0.0)
    };
    let end = if moves { 2.0 * time } else { time };
    Frame {
        opacity,
        search_y,
        dash_y,
        done: elapsed_ms >= end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::MotionLevel;

    const FULL: Motion = Motion {
        level: MotionLevel::Full,
        slowdown_milli: 1000,
    };

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn controls_fade_and_search_falls_over_500_ms_ease_out_quad() {
        let start = frame(0.0, FULL, -100.0, 80.0);
        assert_eq!(
            (start.opacity, start.search_y, start.dash_y),
            (0.0, -100.0, 80.0)
        );
        assert!(!start.done);
        // Ease-out-quad at one half: 0.75.
        let mid = frame(250.0, FULL, -100.0, 80.0);
        assert!(close(mid.opacity, 0.75));
        assert!(close(mid.search_y, -25.0));
        assert_eq!(mid.dash_y, 80.0, "the dash waits");
        let after = frame(500.0, FULL, -100.0, 80.0);
        assert_eq!((after.opacity, after.search_y), (1.0, 0.0));
        assert_eq!(after.dash_y, 80.0);
        assert!(!after.done);
    }

    #[test]
    fn the_dash_rises_in_the_second_half_second() {
        let mid = frame(750.0, FULL, -100.0, 80.0);
        assert!(close(mid.dash_y, 20.0));
        assert!(!mid.done);
        let end = frame(1000.0, FULL, -100.0, 80.0);
        assert_eq!(end.dash_y, 0.0);
        assert!(end.done);
    }

    #[test]
    fn reduced_motion_keeps_only_the_fade() {
        let reduced = Motion::from_gnome(true, true, 1.0);
        let mid = frame(250.0, reduced, -100.0, 80.0);
        assert!(close(mid.opacity, 0.75));
        assert_eq!((mid.search_y, mid.dash_y), (0.0, 0.0));
        assert!(!mid.done);
        assert!(frame(500.0, reduced, -100.0, 80.0).done);
    }

    #[test]
    fn animations_off_land_at_once() {
        let off = Motion::from_gnome(false, false, 1.0);
        let f = frame(0.0, off, -100.0, 80.0);
        assert_eq!((f.opacity, f.search_y, f.dash_y), (1.0, 0.0, 0.0));
        assert!(f.done);
    }

    #[test]
    fn slow_down_stretches_duration_and_delay() {
        let slow = Motion::from_gnome(true, false, 2.0);
        // Half of 1000 ms is a quarter of the search fall.
        let f = frame(500.0, slow, -100.0, 80.0);
        assert!(close(f.opacity, 0.75));
        assert_eq!(f.dash_y, 80.0);
        assert!(!frame(1999.0, slow, -100.0, 80.0).done);
        assert!(frame(2000.0, slow, -100.0, 80.0).done);
    }

    #[test]
    fn start_offsets_follow_gnome() {
        assert_eq!(search_start(40.0, 60.0), -100.0);
        assert_eq!(dash_start(64.0, 12.0), 76.0);
    }

    #[test]
    fn only_a_login_startup_overview_plays_the_animation() {
        use std::ffi::OsStr;
        assert!(!startup_session(None), "desktop-first sessions");
        assert!(startup_session(Some(OsStr::new(
            tuna_shell_control::STARTUP_OVERVIEW_ENV_VALUE
        ))));
        assert!(!startup_session(Some(OsStr::new("0"))));
        assert!(!startup_session(Some(OsStr::new("true"))));
    }
}
