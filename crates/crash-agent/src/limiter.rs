//! Which crashes get a notification: one per executable per
//! [`Limiter::per_exe`], and at most [`Limiter::burst`] in any
//! [`Limiter::burst_window`], so an app that crashes in a loop, or a
//! session going down, does not flood the screen.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Limiter {
    pub per_exe: Duration,
    pub burst: usize,
    pub burst_window: Duration,
    last_by_exe: HashMap<String, Instant>,
    recent: VecDeque<Instant>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new(Duration::from_secs(10 * 60), 3, Duration::from_secs(60))
    }
}

impl Limiter {
    pub fn new(per_exe: Duration, burst: usize, burst_window: Duration) -> Self {
        Self {
            per_exe,
            burst,
            burst_window,
            last_by_exe: HashMap::new(),
            recent: VecDeque::new(),
        }
    }

    /// Whether a crash of `exe` at `now` is shown, recording it when it is.
    /// A crash that is held back does not extend its executable's quiet
    /// period.
    pub fn admit(&mut self, exe: &str, now: Instant) -> bool {
        let per_exe = self.per_exe;
        self.last_by_exe
            .retain(|_, at| now.saturating_duration_since(*at) < per_exe);
        while self
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= self.burst_window)
        {
            self.recent.pop_front();
        }
        if self.last_by_exe.contains_key(exe) || self.recent.len() >= self.burst {
            return false;
        }
        self.last_by_exe.insert(exe.to_owned(), now);
        self.recent.push_back(now);
        true
    }

    /// Forget everything (the feature was turned off).
    pub fn clear(&mut self) {
        self.last_by_exe.clear();
        self.recent.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_executable_is_shown_once_per_quiet_period() {
        let t = Instant::now();
        let mut l = Limiter::new(Duration::from_secs(600), 10, Duration::from_secs(60));
        assert!(l.admit("/usr/bin/a", t));
        assert!(!l.admit("/usr/bin/a", t + Duration::from_secs(1)));
        assert!(!l.admit("/usr/bin/a", t + Duration::from_secs(599)));
        assert!(l.admit("/usr/bin/b", t + Duration::from_secs(2)));
        assert!(l.admit("/usr/bin/a", t + Duration::from_secs(600)));
    }

    #[test]
    fn a_burst_of_different_crashes_is_capped() {
        let t = Instant::now();
        let mut l = Limiter::default();
        assert!(l.admit("/a", t));
        assert!(l.admit("/b", t));
        assert!(l.admit("/c", t));
        assert!(!l.admit("/d", t + Duration::from_secs(30)));
        // A held-back crash is not remembered: shown once the window passes.
        assert!(l.admit("/d", t + Duration::from_secs(60)));
    }

    #[test]
    fn clearing_forgets_every_crash() {
        let t = Instant::now();
        let mut l = Limiter::default();
        assert!(l.admit("/a", t));
        l.clear();
        assert!(l.admit("/a", t));
    }
}
