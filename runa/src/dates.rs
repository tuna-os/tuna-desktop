//! Dates and times as the user's language and country write them: the panel's clock, the calendar
//! and the ages of notifications. The words are GNOME's own translations; the names of days and
//! months, and the first day of the week, come from the C library's locale.
//!
//! [`Dates`] is read once and then only looked things up in, so that tests have any language.

use std::fmt::Write;

use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Weekday};

use crate::clock::ClockSettings;
use crate::words::{HEADING, dated, ntr, ptr, tr};

/// Holds the place of a one-digit hour's first digit.
const FIGURE_SPACE: char = '\u{2007}';

pub struct Dates {
    /// Counted from Sunday.
    pub week_start: i8,
    /// From Sunday on.
    days: [String; 7],
    short_days: [String; 7],
    initials: [String; 7],
    /// As they are next to a day's number, and by themselves.
    months: [String; 12],
    lone_months: [String; 12],
    short_months: [String; 12],
    halves: [String; 2],
    /// `%x`.
    date: String,
    /// The clock without a day, with its name, with its date and with both.
    clocks: [[[String; 2]; 2]; 4],
    /// The time of day in lists, for 24 and 12 hours.
    times: [String; 2],
    /// `%B %-d %Y`, `%B %-d`, `%OB` and `%OB %Y`.
    day: String,
    day_this_year: String,
    month: String,
    month_and_year: String,
    /// `Week %V`, and whether the user wants to see the numbers of weeks.
    week: String,
    pub numbered: bool,
}

/// GNOME's formats for the panel's clock, for 24 and 12 hours, without and with seconds.
const CLOCKS: [[[&str; 2]; 2]; 4] = [
    [["%R", "%R:%S"], ["%l:%M %p", "%l:%M:%S %p"]],
    [["%a %R", "%a %R:%S"], ["%a %l:%M %p", "%a %l:%M:%S %p"]],
    [
        ["%b %-e_%R", "%b %-e_%R:%S"],
        ["%b %-e_%l:%M %p", "%b %-e_%l:%M:%S %p"],
    ],
    [
        ["%a %b %-e_%R", "%a %b %-e_%R:%S"],
        ["%a %b %-e_%l:%M %p", "%a %b %-e_%l:%M:%S %p"],
    ],
];

impl Default for Dates {
    /// English, as the C locale has it.
    fn default() -> Self {
        const DAYS: [&str; 7] = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        Self {
            week_start: 0,
            days: DAYS.map(Into::into),
            short_days: DAYS.map(|d| d[..3].into()),
            initials: DAYS.map(|d| d[..1].into()),
            months: MONTHS.map(Into::into),
            lone_months: MONTHS.map(Into::into),
            short_months: MONTHS.map(|m| m[..3].into()),
            halves: ["AM", "PM"].map(Into::into),
            date: "%m/%d/%y".into(),
            clocks: CLOCKS.map(|day| day.map(|hours| hours.map(Into::into))),
            times: ["%H:%M", "%l:%M %p"].map(Into::into),
            day: "%B %-d %Y".into(),
            day_this_year: "%B %-d".into(),
            month: "%OB".into(),
            month_and_year: "%OB %Y".into(),
            week: "Week %V".into(),
            numbered: false,
        }
    }
}

impl Dates {
    /// The locale's. `week_start` is GNOME's setting for it, if there is one, and `numbered` the one
    /// for the numbers of weeks.
    pub fn of_locale(week_start: &str, numbered: bool) -> Self {
        let english = Self::default();
        let name = |year, month, day, hour, format: &str| {
            let time = glib::DateTime::from_utc(year, month, day, hour, 0, 0.0).ok()?;
            let name = time.format(format).ok()?;
            Some(name.to_string()).filter(|name| !name.is_empty())
        };
        // 2023 began on a Sunday.
        let day = |i: usize, format| name(2023, 1, i as i32 + 1, 12, format);
        let month = |i: usize, format| name(2023, i as i32 + 1, 1, 12, format);
        let days = |format, english: &[String; 7]| {
            std::array::from_fn(|i| day(i, format).unwrap_or_else(|| english[i].clone()))
        };
        let months = |format, english: &[String; 12]| {
            std::array::from_fn(|i| month(i, format).unwrap_or_else(|| english[i].clone()))
        };
        let initials = [
            ("grid sunday", "S"),
            ("grid monday", "M"),
            ("grid tuesday", "T"),
            ("grid wednesday", "W"),
            ("grid thursday", "T"),
            ("grid friday", "F"),
            ("grid saturday", "S"),
        ];
        Self {
            week_start: crate::logic::calendar_week_start(week_start, locale_week_start()),
            days: days("%A", &english.days),
            short_days: days("%a", &english.short_days),
            initials: initials.map(|(context, day)| ptr(context, day)),
            months: months("%B", &english.months),
            lone_months: months("%OB", &english.lone_months),
            short_months: months("%b", &english.short_months),
            // Many languages have none, and GNOME offers them no 12-hour clock.
            halves: [9, 15].map(|hour| name(2023, 1, 1, hour, "%p").unwrap_or_default()),
            date: langinfo(libc::D_FMT).unwrap_or(english.date),
            clocks: CLOCKS.map(|day| day.map(|hours| hours.map(|f| dated("gnome-desktop-3.0", f)))),
            times: english.times.map(|format| dated("gnome-shell", &format)),
            day: dated("gnome-shell", HEADING[1]),
            day_this_year: dated("gnome-shell", HEADING[0]),
            month: dated("gnome-shell", "%OB"),
            month_and_year: dated("gnome-shell", "%OB %Y"),
            week: dated("gnome-shell", "Week %V"),
            numbered,
        }
    }

    /// `t` as C's `strftime` writes it, for the directives that translations use. Others stay as
    /// they are.
    pub fn format(&self, format: &str, t: &DateTime) -> String {
        let mut out = String::with_capacity(format.len() * 2);
        let mut rest = format.chars();
        while let Some(c) = rest.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let start = rest.as_str();
            let mut next = rest.next();
            let flag = next.filter(|c| "-_0EO".contains(*c));
            if flag.is_some() {
                next = rest.next();
            }
            let written = next.and_then(|c| self.directive(&mut out, flag, c, t));
            if written.is_none() {
                out.push('%');
                rest = start.chars();
            }
        }
        out
    }

    fn directive(&self, out: &mut String, flag: Option<char>, c: char, t: &DateTime) -> Option<()> {
        let weekday = t.weekday().to_sunday_zero_offset() as usize;
        let month = t.month() as usize - 1;
        let hour12 = (t.hour() + 11) % 12 + 1;
        let mut number = |value: i32, zero: char, width: usize| {
            let digits = value.to_string();
            let pad = match flag {
                Some('-') => "",
                Some('_') => " ",
                Some('0') => "0",
                _ => &zero.to_string(),
            };
            let missing = width.saturating_sub(digits.len());
            write!(out, "{}{digits}", pad.repeat(missing)).ok()
        };
        match c {
            'd' => return number(t.day().into(), '0', 2),
            'e' => return number(t.day().into(), FIGURE_SPACE, 2),
            'm' => return number(t.month().into(), '0', 2),
            'Y' => return number(t.year().into(), '0', 1),
            'V' => return number(t.iso_week_date().week().into(), '0', 2),
            'y' => return number(i32::from(t.year()).rem_euclid(100), '0', 2),
            'H' => return number(t.hour().into(), '0', 2),
            'k' => return number(t.hour().into(), FIGURE_SPACE, 2),
            'I' => return number(hour12.into(), '0', 2),
            'l' => return number(hour12.into(), FIGURE_SPACE, 2),
            'M' => return number(t.minute().into(), '0', 2),
            'S' => return number(t.second().into(), '0', 2),
            _ => {}
        }
        match c {
            'A' => out.push_str(&self.days[weekday]),
            'a' => out.push_str(&self.short_days[weekday]),
            'B' if flag == Some('O') => out.push_str(&self.lone_months[month]),
            'B' => out.push_str(&self.months[month]),
            'b' | 'h' => out.push_str(&self.short_months[month]),
            'p' => out.push_str(&self.halves[usize::from(t.hour() >= 12)]),
            'P' => out.push_str(&self.halves[usize::from(t.hour() >= 12)].to_lowercase()),
            'R' => out.push_str(&self.format("%H:%M", t)),
            'T' => out.push_str(&self.format("%H:%M:%S", t)),
            // Its own text can't ask for itself.
            'x' if !self.date.contains("%x") => out.push_str(&self.format(&self.date, t)),
            't' | 'n' => out.push(' '),
            '%' => out.push('%'),
            _ => return None,
        }
        Some(())
    }

    /// The panel's clock.
    pub fn clock(&self, t: &DateTime, s: ClockSettings) -> String {
        let day = usize::from(s.weekday) + 2 * usize::from(s.date);
        let format = &self.clocks[day][usize::from(s.twelve_hour)][usize::from(s.seconds)];
        // GNOME writes the wider space between day and time as `_`.
        self.format(&format.replace('_', "\u{2002}"), t)
    }

    /// The time of day of something in a list.
    pub fn time(&self, t: &DateTime, twelve_hour: bool) -> String {
        self.format(&self.times[usize::from(twelve_hour)], t)
            .trim_start_matches(FIGURE_SPACE)
            .to_owned()
    }

    pub fn weekday(&self, day: Date) -> &str {
        &self.days[day.weekday().to_sunday_zero_offset() as usize]
    }

    pub fn day(&self, day: Date) -> String {
        self.format(&self.day, &day.at(0, 0, 0, 0))
    }

    /// The title of a calendar page: its month, and the year when it is another one.
    pub fn month(&self, month: Date, today: Date) -> String {
        let format = match month.year() == today.year() {
            true => &self.month,
            false => &self.month_and_year,
        };
        self.format(format, &month.at(0, 0, 0, 0))
    }

    /// A letter for each day of the week, and its name.
    pub fn weekdays(&self) -> [(&str, &str); 7] {
        std::array::from_fn(|i| {
            let day = (i + self.week_start.rem_euclid(7) as usize) % 7;
            (self.initials[day].as_str(), self.days[day].as_str())
        })
    }

    /// The six weeks on the page of `month`.
    pub fn month_page(&self, month: Date) -> Vec<Date> {
        crate::logic::month_grid(month.year(), month.month(), self.week_start)
    }

    /// The number of each week on a page and what it is called, if the user wants to see them. As
    /// in GNOME it is that of the week's Thursday.
    pub fn weeks(&self, page: &[Date]) -> Vec<(String, String)> {
        let thursdays = page.iter().filter(|day| day.weekday() == Weekday::Thursday);
        let thursdays = thursdays.filter(|_| self.numbered);
        let week = |day: &Date| {
            let day = day.at(0, 0, 0, 0);
            (self.format("%V", &day), self.format(&self.week, &day))
        };
        thursdays.map(week).collect()
    }

    /// What is said over the events of `day`.
    pub fn day_title(&self, day: Date, today: Date) -> String {
        if day == today {
            tr("Today")
        } else if today.checked_sub(1.day()).ok() == Some(day) {
            tr("Yesterday")
        } else if today.checked_add(1.day()).ok() == Some(day) {
            tr("Tomorrow")
        } else if day.year() == today.year() {
            self.format(&self.day_this_year, &day.at(0, 0, 0, 0))
        } else {
            self.day(day)
        }
    }

    /// When something lasting from `start` to `end` is, seen from `day`.
    pub fn span(&self, start: DateTime, end: DateTime, day: Date, twelve_hour: bool) -> String {
        let midnight = |t: &DateTime| t.time() == jiff::civil::Time::midnight();
        let morning = day.at(0, 0, 0, 0);
        let night = morning.checked_add(1.day()).unwrap_or(morning);
        if start == morning && end == night {
            return ptr("event list time", "All Day");
        }
        let (from, to) = (self.time(&start, twelve_hour), self.time(&end, twelve_hour));
        if start >= morning && end <= night {
            return format!("{from} – {to}");
        }
        let (all_day, last) = match midnight(&end) {
            true => (midnight(&start), end.checked_sub(1.day()).unwrap_or(end)),
            false => (false, end),
        };
        let this_year = start.year() == day.year() && last.year() == day.year();
        let format = if this_year { "%m/%d" } else { "%x" };
        let format = dated("gnome-shell", format);
        let (first, last) = (self.format(&format, &start), self.format(&format, &last));
        match all_day {
            true => format!("{first} – {last}"),
            false => format!("{first} {from} – {last} {to}"),
        }
    }
}

/// How long ago something was, as GNOME counts it.
pub fn ago(now: u64, then: u64) -> String {
    let minutes = now.saturating_sub(then) / 60;
    let (hours, days) = (minutes / 60, minutes / 1440);
    let (weeks, months) = (days / 7, days / 30);
    let years = weeks / 52;
    match () {
        _ if minutes < 5 => tr("Just now"),
        _ if hours < 1 => ntr("%d minute ago", "%d minutes ago", minutes),
        _ if days < 1 => ntr("%d hour ago", "%d hours ago", hours),
        _ if days < 2 => tr("Yesterday"),
        _ if days < 15 => ntr("%d day ago", "%d days ago", days),
        _ if weeks < 8 => ntr("%d week ago", "%d weeks ago", weeks),
        _ if years < 1 => ntr("%d month ago", "%d months ago", months),
        _ => ntr("%d year ago", "%d years ago", years),
    }
}

/// A text of the C library's locale.
fn langinfo(item: libc::nl_item) -> Option<String> {
    // SAFETY: a valid item gives a C string that lives until the locale is set again, which only
    // happens as the program starts.
    let text = unsafe {
        let text = libc::nl_langinfo(item);
        (!text.is_null()).then(|| std::ffi::CStr::from_ptr(text))?
    };
    let text = text.to_str().ok()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// The first day of the week, counted from Sunday, read as GNOME Shell does.
fn locale_week_start() -> i8 {
    // `_NL_TIME_WEEK_1STDAY` and `_NL_TIME_FIRST_WEEKDAY` of the GNU C library.
    const WEEK_1STDAY: libc::nl_item = 0x20066;
    const FIRST_WEEKDAY: libc::nl_item = 0x20068;
    if !cfg!(target_env = "gnu") {
        return 0;
    }
    // SAFETY: the second item is a byte, and the "address" of the first is itself the number it
    // stands for, as glibc documents.
    let (first, origin) = unsafe {
        let first = libc::nl_langinfo(FIRST_WEEKDAY);
        let first = if first.is_null() { 1 } else { *first };
        (first as i8, libc::nl_langinfo(WEEK_1STDAY) as usize as u32)
    };
    let monday = i8::from(origin == 19_971_201);
    (monday + first - 1).rem_euclid(7)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use jiff::civil::date;

    /// As `de_DE.UTF-8` and GNOME's German translation have them.
    pub fn german() -> Dates {
        let short = |name: &str, n| name.chars().take(n).collect::<String>();
        let days = [
            "Sonntag",
            "Montag",
            "Dienstag",
            "Mittwoch",
            "Donnerstag",
            "Freitag",
            "Samstag",
        ];
        let months = [
            "Januar",
            "Februar",
            "März",
            "April",
            "Mai",
            "Juni",
            "Juli",
            "August",
            "September",
            "Oktober",
            "November",
            "Dezember",
        ];
        Dates {
            week_start: 1,
            days: days.map(Into::into),
            short_days: days.map(|d| short(d, 2)),
            initials: days.map(|d| short(d, 1)),
            months: months.map(Into::into),
            lone_months: months.map(Into::into),
            short_months: months.map(|m| short(m, 3)),
            halves: Default::default(),
            date: "%d.%m.%Y".into(),
            clocks: CLOCKS.map(|day| {
                day.map(|hours| hours.map(|f| f.replace("%a", "%a.,").replace("%b %-e", "%-e. %b")))
            }),
            day: "%-d. %B %Y".into(),
            day_this_year: "%-d. %B".into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_clock_follows_the_settings() {
        let t = date(2026, 3, 7).at(15, 4, 9, 0);
        let (dates, s) = (Dates::default(), ClockSettings::default());
        assert_eq!(dates.clock(&t, s), "Sat Mar 7\u{2002}15:04");
        let date_only = ClockSettings {
            weekday: false,
            ..s
        };
        assert_eq!(dates.clock(&t, date_only), "Mar 7\u{2002}15:04");
        let weekday_only = ClockSettings { date: false, ..s };
        assert_eq!(dates.clock(&t, weekday_only), "Sat 15:04");
        let bare = ClockSettings {
            weekday: false,
            date: false,
            twelve_hour: true,
            seconds: true,
        };
        assert_eq!(dates.clock(&t, bare), "\u{2007}3:04:09 PM");
        assert_eq!(german().clock(&t, s), "Sa., 7. Mär\u{2002}15:04");
    }

    #[test]
    fn a_german_week_starts_on_monday() {
        let german = german();
        let page = german.month_page(date(2026, 12, 23));
        assert_eq!(page.len(), 42);
        assert_eq!((page[0], page[41]), (date(2026, 11, 30), date(2027, 1, 10)));
        assert_eq!(german.weekdays()[0], ("M", "Montag"));
        assert_eq!(german.weekdays()[6], ("S", "Sonntag"));
        assert_eq!(german.day(page[0]), "30. November 2026");
        assert_eq!(german.month(page[41], page[0]), "Januar 2027");
        let page = Dates::default().month_page(date(2026, 12, 23));
        assert_eq!(page[0], date(2026, 11, 29));
    }

    #[test]
    fn weeks_have_the_number_of_their_thursday() {
        let page = |dates: &Dates| dates.month_page(date(2026, 12, 23));
        let mut german = german();
        assert!(german.weeks(&page(&german)).is_empty());
        german.numbered = true;
        german.week = "Woche %V".into();
        let weeks = german.weeks(&page(&german));
        let numbers: Vec<_> = weeks.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(numbers, ["49", "50", "51", "52", "53", "01"]);
        assert_eq!(weeks[0].1, "Woche 49");
        // Weeks from Sunday on have the same numbers.
        let sunday = Dates {
            numbered: true,
            ..Dates::default()
        };
        let weeks = sunday.weeks(&page(&sunday));
        assert_eq!((&*weeks[5].0, &*weeks[5].1), ("01", "Week 01"));
    }

    #[test]
    fn odd_formats_stay_readable() {
        let t = date(2026, 3, 7).at(0, 4, 9, 0);
        let dates = Dates::default();
        let write = |format| dates.format(format, &t);
        assert_eq!(write("%"), "%");
        assert_eq!(write("100% %Q %O"), "100% %Q %O");
        assert_eq!(write("%d.%m.%y %I %p %%"), "07.03.26 12 AM %");
        assert_eq!(write("%x"), "03/07/26");
        let endless = Dates {
            date: "%x".into(),
            ..Default::default()
        };
        assert_eq!(endless.format("%x", &t), "%x");
    }

    #[test]
    fn ages_read_as_gnomes_do() {
        const DAY: u64 = 86_400;
        let before = |age| ago(1_000_000_000, 1_000_000_000 - age);
        assert_eq!(before(299), "Just now");
        assert_eq!(ago(100, 200), "Just now");
        assert_eq!(before(300), "5 minutes ago");
        assert_eq!(before(3600), "1 hour ago");
        assert_eq!(before(DAY), "Yesterday");
        assert_eq!(before(3 * DAY), "3 days ago");
        assert_eq!(before(20 * DAY), "2 weeks ago");
        assert_eq!(before(100 * DAY), "3 months ago");
        assert_eq!(before(800 * DAY), "2 years ago");
    }

    #[test]
    fn days_and_times_of_events() {
        let dates = Dates::default();
        let day = date(2026, 3, 7);
        assert_eq!(dates.day_title(day, day), "Today");
        assert_eq!(dates.day_title(date(2026, 3, 8), day), "Tomorrow");
        assert_eq!(dates.day_title(date(2026, 3, 6), day), "Yesterday");
        assert_eq!(german().day_title(date(2026, 5, 6), day), "6. Mai");
        assert_eq!(dates.day_title(date(2027, 3, 7), day), "March 7 2027");
        let at = |d, h| date(2026, 3, d).at(h, 0, 0, 0);
        assert_eq!(dates.span(at(7, 9), at(7, 10), day, false), "09:00 – 10:00");
        assert_eq!(
            dates.span(at(7, 9), at(7, 13), day, true),
            "9:00 AM – 1:00 PM"
        );
        assert_eq!(dates.span(at(7, 0), at(8, 0), day, false), "All Day");
        assert_eq!(dates.span(at(6, 0), at(9, 0), day, false), "03/06 – 03/08");
        assert_eq!(
            dates.span(at(6, 22), at(7, 1), day, false),
            "03/06 22:00 – 03/07 01:00"
        );
    }
}
