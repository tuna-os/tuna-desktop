//! The panel's clock, as GNOME words it in English.

use std::time::Duration;

use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Weekday};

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

/// GNOME 51's wall clock: an en space before the time, and a figure space
/// that keeps one-digit hours as wide as two-digit ones.
pub fn text(t: &DateTime, s: ClockSettings) -> String {
    let day = match (s.weekday, s.date) {
        (true, true) => "%a %b %-d\u{2002}",
        (false, true) => "%b %-d\u{2002}",
        (true, false) => "%a ",
        (false, false) => "",
    };
    let time = match (s.twelve_hour, s.seconds) {
        (false, false) => "%H:%M",
        (false, true) => "%H:%M:%S",
        (true, false) => "%l:%M %p",
        (true, true) => "%l:%M:%S %p",
    };
    let time = t.strftime(time).to_string();
    let time = match time.strip_prefix(' ') {
        Some(rest) => format!("\u{2007}{rest}"),
        None => time,
    };
    format!("{}{time}", t.strftime(day))
}

/// Six weeks from the Sunday on or before the first of `month`'s month.
pub fn month_page(month: Date) -> impl Iterator<Item = Date> {
    let first = month.first_of_month();
    let start = first - i64::from(first.weekday().to_sunday_zero_offset()).days();
    (0..42).map(move |i| start + i.days())
}

pub fn is_weekend(day: Date) -> bool {
    matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
}

/// How long the text stays right.
pub fn until_next(t: &DateTime, seconds: bool) -> Duration {
    let past = Duration::from_millis(t.millisecond() as u64);
    let left = if seconds { 1 } else { 60 - t.second() as u64 };
    // A little late rather than a little early, which would show the old minute.
    Duration::from_secs(left) - past + Duration::from_millis(5)
}

/// "Just now", "5 minutes ago", …, for a notification received at `then`.
pub fn ago(now: u64, then: u64) -> String {
    let minutes = now.saturating_sub(then) / 60;
    let count = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match minutes {
        0 => "Just now".into(),
        1..60 => count(minutes, "minute"),
        60..1440 => count(minutes / 60, "hour"),
        _ => count(minutes / 1440, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn clock_follows_the_settings() {
        let t = date(2026, 3, 7).at(15, 4, 9, 0);
        let s = ClockSettings::default();
        assert_eq!(
            text(
                &t,
                ClockSettings {
                    weekday: false,
                    ..s
                }
            ),
            "Mar 7\u{2002}15:04"
        );
        assert_eq!(text(&t, s), "Sat Mar 7\u{2002}15:04");
        let bare = ClockSettings {
            weekday: false,
            date: false,
            twelve_hour: true,
            seconds: true,
        };
        assert_eq!(text(&t, bare), "\u{2007}3:04:09 PM");
    }

    #[test]
    fn next_tick_is_the_next_minute_or_second() {
        let t = date(2026, 3, 7).at(15, 4, 59, 400_000_000);
        assert_eq!(until_next(&t, false), Duration::from_millis(605));
        assert_eq!(until_next(&t, true), Duration::from_millis(605));
        let t = date(2026, 3, 7).at(15, 4, 0, 0);
        assert_eq!(until_next(&t, false), Duration::from_millis(60_005));
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(100, 90), "Just now");
        assert_eq!(ago(100, 200), "Just now");
        assert_eq!(ago(3700, 3640 - 60), "2 minutes ago");
        assert_eq!(ago(7200, 3600), "1 hour ago");
        assert_eq!(ago(200_000, 0), "2 days ago");
    }

    #[test]
    fn month_pages_start_on_sunday() {
        let page: Vec<Date> = month_page(jiff::civil::date(2026, 12, 23)).collect();
        assert_eq!(page.len(), 42);
        assert_eq!(
            (page[0], page[41]),
            (
                jiff::civil::date(2026, 11, 29),
                jiff::civil::date(2027, 1, 9)
            )
        );
        // A month that starts on a Sunday starts its page.
        assert_eq!(
            month_page(jiff::civil::date(2026, 2, 5)).next(),
            Some(jiff::civil::date(2026, 2, 1))
        );
        assert!(is_weekend(page[0]) && !is_weekend(page[1]));
    }
}
