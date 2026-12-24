//! What the panel's clock shows, and when it has to change. Its text is in `dates.rs`.

use std::time::Duration;

use jiff::civil::DateTime;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockSettings {
    pub twelve_hour: bool,
    pub weekday: bool,
    pub date: bool,
    pub seconds: bool,
}

impl Default for ClockSettings {
    fn default() -> Self {
        Self {
            twelve_hour: false,
            weekday: true,
            date: true,
            seconds: false,
        }
    }
}

/// How long the text stays right.
pub fn until_next(t: &DateTime, seconds: bool) -> Duration {
    let past = Duration::from_millis(t.millisecond() as u64);
    let left = if seconds { 1 } else { 60 - t.second() as u64 };
    // A little late rather than a little early, which would show the old minute.
    Duration::from_secs(left) - past + Duration::from_millis(5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn next_tick_is_the_next_minute_or_second() {
        let t = date(2026, 3, 7).at(15, 4, 59, 400_000_000);
        assert_eq!(until_next(&t, false), Duration::from_millis(605));
        assert_eq!(until_next(&t, true), Duration::from_millis(605));
        let t = date(2026, 3, 7).at(15, 4, 0, 0);
        assert_eq!(until_next(&t, false), Duration::from_millis(60_005));
    }
}
