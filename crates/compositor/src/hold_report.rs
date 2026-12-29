use std::time::{Duration, Instant};

const HELD_BEFORE_REPORT: Duration = Duration::from_secs(10);
const REPORT_EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct HoldReport {
    held_since: Option<(Instant, u64)>,
    last_report: Option<Instant>,
}

impl HoldReport {
    pub(crate) fn due(&mut self, now: Instant, held: bool, frames: u64) -> bool {
        let Some((since, frames_then)) = self.held_since.filter(|_| held) else {
            self.held_since = held.then_some((now, frames));
            return false;
        };
        if frames != frames_then {
            self.held_since = Some((now, frames));
            return false;
        }
        let long_enough = now.duration_since(since) >= HELD_BEFORE_REPORT;
        let quiet_since_report = self
            .last_report
            .is_none_or(|at| now.duration_since(at) >= REPORT_EVERY);
        let report = long_enough && quiet_since_report;
        if report {
            self.last_report = Some(now);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64, base: Instant) -> Instant {
        base + Duration::from_secs(seconds)
    }

    #[test]
    fn reports_after_ten_held_seconds_then_once_a_minute() {
        let base = Instant::now();
        let mut report = HoldReport::default();
        assert!(!report.due(at(0, base), true, 7));
        assert!(!report.due(at(9, base), true, 7));
        assert!(report.due(at(10, base), true, 7));
        assert!(!report.due(at(40, base), true, 7));
        assert!(report.due(at(70, base), true, 7));
    }

    #[test]
    fn a_presented_frame_or_a_release_restarts_the_hold() {
        let base = Instant::now();
        let mut report = HoldReport::default();
        assert!(!report.due(at(0, base), true, 1));
        assert!(!report.due(at(9, base), true, 2));
        assert!(!report.due(at(15, base), true, 2));
        assert!(!report.due(at(16, base), false, 2));
        assert!(!report.due(at(17, base), true, 2));
        assert!(!report.due(at(26, base), true, 2));
        assert!(report.due(at(27, base), true, 2));
    }
}
