//! What moves, and for how long. The times themselves are in [`adw::shell`], and all of them go
//! through its `time`.

use std::time::Duration;

use adw::shell;
use rune::Tx;
use tuna_shell_control::motion::{MotionLevel, MotionPolicy, SLOWDOWN_ENV};
use tuna_shell_control::{STARTUP_OVERVIEW_ENV, STARTUP_OVERVIEW_ENV_VALUE};

/// Reads how much slower than usual everything is to move. Only at the start, as GNOME does.
pub fn start() {
    shell::set_slowdown(slowdown(std::env::var(SLOWDOWN_ENV).ok().as_deref()));
}

/// The compositor reads it the same way, so that both stay together.
fn slowdown(asked: Option<&str>) -> f32 {
    let factor = MotionPolicy::parse_slowdown(asked);
    MotionPolicy::new(MotionLevel::Full, factor).slowdown() as f32
}

/// Whether the session starts in the overview, whose parts come one after another then. GNOME does
/// that once.
pub fn starts_in_overview() -> bool {
    starts(std::env::var(STARTUP_OVERVIEW_ENV).ok().as_deref())
}

fn starts(marker: Option<&str>) -> bool {
    marker == Some(STARTUP_OVERVIEW_ENV_VALUE)
}

/// When a surface that nothing but its own thread knows of has finished going away.
#[derive(Default)]
pub struct Leaving(Option<f64>);

impl Leaving {
    /// It takes so many seconds from now on.
    pub fn start(&mut self, seconds: f32, tx: &mut Tx) {
        self.0 = Some(tx.clock() + f64::from(seconds));
        tx.wake_after(Duration::from_secs_f32(seconds));
    }

    pub fn under_way(&self) -> bool {
        self.0.is_some()
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    /// True once, when it has. For the surface's `poll`.
    pub fn done(&mut self, tx: &mut Tx) -> bool {
        // A timer may be a little early.
        const SOON: f64 = 0.0005;
        let Some(left) = self.0.map(|at| at - tx.clock()) else {
            return false;
        };
        if left > SOON {
            tx.wake_after(Duration::from_secs_f64(left));
            return false;
        }
        self.0 = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_shell_of_a_session_starts_in_the_overview() {
        assert!(starts(Some("1")));
        assert!(!starts(None) && !starts(Some("")) && !starts(Some("0")));
    }

    #[test]
    fn only_a_sound_factor_counts() {
        for (asked, factor) in [
            (None, 1.0),
            (Some("2.5"), 2.5),
            (Some(" 0.5 "), 0.5),
            (Some("0"), 1.0),
            (Some("-3"), 1.0),
            (Some("NaN"), 1.0),
            (Some("slow"), 1.0),
        ] {
            assert_eq!(slowdown(asked), factor, "{asked:?}");
        }
    }
}
