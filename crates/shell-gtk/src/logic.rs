//! Toolkit-free pieces of the GTK shell, unit-tested without a display.

/// Clock format, from `org.gnome.desktop.interface clock-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockFormat {
    /// `1:06 PM`
    TwelveHour,
    /// `13:06`
    TwentyFourHour,
}

impl ClockFormat {
    /// Parse the GSettings value; anything unknown reads as 24h, the
    /// GNOME schema default.
    pub fn from_setting(raw: &str) -> Self {
        if raw == "12h" {
            Self::TwelveHour
        } else {
            Self::TwentyFourHour
        }
    }
}

/// Which parts the panel clock shows: GNOME's `clock-show-weekday`,
/// `clock-show-date` and `clock-show-seconds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockParts {
    pub weekday: bool,
    pub date: bool,
    pub seconds: bool,
}

impl Default for ClockParts {
    /// What the panel shows without settings: weekday and date.
    fn default() -> Self {
        Self {
            weekday: true,
            date: true,
            seconds: false,
        }
    }
}

/// GNOME 51 panel clock text, exactly as gnome-desktop's wall clock
/// builds it: optional weekday and date, an EN SPACE (U+2002), then the
/// time. In 12-hour mode a FIGURE SPACE (U+2007) pads single-digit
/// hours (`%l`), so the width holds steady. A weekday alone takes a
/// plain space. All checked against GnomeWallClock in GNOME 51 (`Oct 1\u{2002}\u{2007}1:06 PM`).
pub fn clock_text(time: &jiff::civil::DateTime, format: ClockFormat, parts: ClockParts) -> String {
    let date = match (parts.weekday, parts.date) {
        (true, true) => time.strftime("%a %b %-d").to_string(),
        (false, true) => time.strftime("%b %-d").to_string(),
        (true, false) => time.strftime("%a").to_string(),
        (false, false) => String::new(),
    };
    let clock = match (format, parts.seconds) {
        (ClockFormat::TwelveHour, false) => time.strftime("%l:%M %p").to_string(),
        (ClockFormat::TwelveHour, true) => time.strftime("%l:%M:%S %p").to_string(),
        (ClockFormat::TwentyFourHour, false) => time.strftime("%H:%M").to_string(),
        (ClockFormat::TwentyFourHour, true) => time.strftime("%H:%M:%S").to_string(),
    };
    // `%l` pads with an ASCII space; GNOME swaps it for a figure space.
    let clock = match clock.strip_prefix(' ') {
        Some(rest) => format!("\u{2007}{rest}"),
        None => clock,
    };
    match (parts.weekday, parts.date) {
        (_, true) => format!("{date}\u{2002}{clock}"),
        (true, false) => format!("{date} {clock}"),
        (false, false) => clock,
    }
}

/// A time of day as gnome-shell 51 `js/misc/dateUtils.js` `formatTime`
/// writes it with `timeOnly` (lines 123-222): `%H:%M`, or `%l:%M %p`,
/// where GLib pads a single-digit `%l` hour with a FIGURE SPACE
/// (U+2007). `ampm: false` drops the ` %p`, as the weather forecasts do
/// (`format.replace(/\s*%p/g, '')`); it changes nothing in 24-hour mode.
pub fn time_only(hour: i8, minute: i8, format: ClockFormat, ampm: bool) -> String {
    match format {
        ClockFormat::TwentyFourHour => format!("{hour:02}:{minute:02}"),
        ClockFormat::TwelveHour => {
            let hour12 = match hour % 12 {
                0 => 12,
                h => h,
            };
            let pad = if hour12 < 10 { "\u{2007}" } else { "" };
            let suffix = match (ampm, hour < 12) {
                (false, _) => "",
                (true, true) => " AM",
                (true, false) => " PM",
            };
            format!("{pad}{hour12}:{minute:02}{suffix}")
        }
    }
}

/// Today button labels: weekday line and full date line (`Thursday` /
/// `October 1 2026`, dateMenu.js's `%A` and `%B %-d %Y`).
pub fn calendar_heading(time: &jiff::civil::DateTime) -> (String, String) {
    (
        time.strftime("%A").to_string(),
        time.strftime("%B %-d %Y").to_string(),
    )
}

/// The 42 days (six weeks) GNOME's calendar grid shows for `month`,
/// starting on the locale's first weekday (`week_start`, 0 = Sunday),
/// with one leading week when the month begins on week start
/// (GNOME 51 calendar.js `_rebuildCalendar`).
pub fn month_grid(year: i16, month: i8, week_start: i8) -> Vec<jiff::civil::Date> {
    let first = jiff::civil::date(year, month, 1);
    let weekday = first.weekday().to_sunday_zero_offset();
    let mut back = (weekday - week_start).rem_euclid(7);
    if back == 0 {
        back = 7;
    }
    let start = first
        .checked_sub(jiff::Span::new().days(i64::from(back)))
        .unwrap_or(first);
    (0..42)
        .map(|i| {
            start
                .checked_add(jiff::Span::new().days(i))
                .unwrap_or(start)
        })
        .collect()
}

/// GNOME 51's enum nick; `default` follows the locale rather than Sunday.
pub fn calendar_week_start(setting: &str, locale: i8) -> i8 {
    match setting {
        "sunday" => 0,
        "monday" => 1,
        "tuesday" => 2,
        "wednesday" => 3,
        "thursday" => 4,
        "friday" => 5,
        "saturday" => 6,
        _ => locale.rem_euclid(7),
    }
}

/// One-letter weekday headings from `week_start` on, GNOME's English
/// (`C_('grid sunday', 'S')`...).
pub fn weekday_initials(week_start: i8) -> Vec<&'static str> {
    const DAYS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
    (0..7)
        .map(|i| DAYS[((i + week_start).rem_euclid(7)) as usize])
        .collect()
}

/// GNOME's work-free days (`C_('calendar-no-work', '06')`): Sunday and
/// Saturday.
pub fn is_weekend(day: jiff::civil::Date) -> bool {
    matches!(day.weekday().to_sunday_zero_offset(), 0 | 6)
}

/// The calendar header: the month, plus the year when it is not this
/// year (calendar.js `_updateMonthLabel`).
/// GNOME's lock-screen clock (`formatTime(.., {timeOnly: true})`):
/// "22:38", or "10:38 PM" under the 12-hour format.
pub fn lock_clock_text(time: &jiff::civil::DateTime, format: ClockFormat) -> String {
    let parts = ClockParts {
        weekday: false,
        date: false,
        seconds: false,
    };
    clock_text(time, format, parts)
}

/// GNOME's lock-screen date line: "Thursday October 1".
pub fn lock_date_text(date: jiff::civil::Date) -> String {
    date.strftime("%A %B %-d").to_string()
}

/// Top margins of the lock screen's clock and prompt for an output
/// `height` pixels tall: GNOME's stack sits a third of the way down,
/// which puts the clock at y 275 and the prompt at y 205 on 800 rows.
pub fn lock_offsets(height: i32) -> (i32, i32) {
    let third = height.max(0) / 3;
    ((third + 9).max(0), (third - 61).max(0))
}

/// The lock screens to drop and the monitors to cover after the
/// monitor list changed: the indices into `covered` (each lock screen's
/// monitor, `None` for one assigned to none) of screens whose monitor is
/// gone, ascending, and the monitors no screen covers yet, in list order.
/// Screens on a monitor that stays are kept (GNOME's unlock dialog
/// follows `monitors-changed` without rebuilding its prompt).
pub fn lock_monitors_changed<M: PartialEq + Clone>(
    covered: &[Option<M>],
    monitors: &[M],
) -> (Vec<usize>, Vec<M>) {
    let gone = covered
        .iter()
        .enumerate()
        .filter(|(_, m)| m.as_ref().is_some_and(|m| !monitors.contains(m)))
        .map(|(i, _)| i)
        .collect();
    let added = monitors
        .iter()
        .filter(|m| !covered.iter().any(|c| c.as_ref() == Some(*m)))
        .cloned()
        .collect();
    (gone, added)
}

/// GNOME's `.unlock-dialog-clock` top margin: the clock and prompt stack
/// starts this far above the clock's time.
pub const LOCK_CLOCK_MARGIN: i32 = 150;

/// GNOME 51's UnlockDialogLayout with its NotificationsBox: the box takes
/// the bottom of the screen as tall as it is, though never closer than a
/// tenth of the height to the top of the stack (`maxNotificationsHeight`),
/// and the clock and prompt stack rises when the box would reach into
/// it (`stackY`). `stack_top` is where the stack sits with no
/// notifications. Returns how far the stack rises and how tall the box
/// draws (the rest of it scrolls).
pub fn lock_notifications_layout(
    height: i32,
    stack_top: i32,
    stack_height: i32,
    notifications: i32,
) -> (i32, i32) {
    let room = (height - height / 10 - stack_height).max(0);
    let shown = notifications.clamp(0, room);
    let top = stack_top.min(height - stack_height - shown);
    ((stack_top - top).max(0), shown)
}

/// The user's display name for the unlock prompt: the GECOS real name,
/// else the login name (GNOME's user widget, without AccountsService).
pub fn real_name() -> String {
    // SAFETY: getuid has no preconditions.
    account(unsafe { libc::getuid() })
        .map(|(login, gecos)| display_name(&gecos, &login))
        .unwrap_or_default()
}

/// (login name, GECOS) of `uid`, read with the reentrant `getpwuid_r`:
/// `getpwuid` shares one static record per process, which a lookup on
/// another thread rewrites while it is read.
pub fn account(uid: libc::uid_t) -> Option<(String, String)> {
    let mut stack = [0u8; 4096];
    match account_into(uid, &mut stack) {
        Err(libc::ERANGE) => account_into(uid, &mut vec![0u8; 1 << 16]).ok().flatten(),
        result => result.ok().flatten(),
    }
}

/// `getpwuid_r` for `uid` into `buffer`; `Err(ERANGE)` when it is too small.
fn account_into(
    uid: libc::uid_t,
    buffer: &mut [u8],
) -> Result<Option<(String, String)>, libc::c_int> {
    // SAFETY: getpwuid_r writes only `record`, `buffer` (its length passed)
    // and `found`; the record's strings point into `buffer`, read before it
    // is reused.
    unsafe {
        let mut record: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let code = libc::getpwuid_r(
            uid,
            &mut record,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        );
        if code != 0 {
            return Err(code);
        }
        if found.is_null() {
            return Ok(None);
        }
        let text = |field: *const libc::c_char| {
            if field.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(field)
                    .to_string_lossy()
                    .into_owned()
            }
        };
        Ok(Some((text(record.pw_name), text(record.pw_gecos))))
    }
}

/// GECOS's first field when it has one, else the login name.
pub fn display_name(gecos: &str, login: &str) -> String {
    match gecos.split(',').next().map(str::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => login.to_owned(),
    }
}

pub fn month_label(shown: jiff::civil::Date, today: jiff::civil::Date) -> String {
    if shown.year() == today.year() {
        shown.strftime("%B").to_string()
    } else {
        shown.strftime("%B %Y").to_string()
    }
}

/// Workspace indicator shape: one entry per workspace, `true` for the
/// active one (drawn as the wide pill, the rest as dots). GNOME always
/// shows at least one workspace.
///
/// GNOME's dynamic workspaces (`windowManager.js` `_checkWorkspaces`)
/// always keep one empty workspace at the end and never fewer than two
/// (`MIN_NUM_WORKSPACES`), and the indicator shows them: when the last
/// workspace holds a window (`occupied`) a trailing dot follows, and a
/// lone workspace gets one too.
pub fn workspace_pills(workspaces: &[u32], active: u32, occupied: &[u32]) -> Vec<bool> {
    let mut pills: Vec<bool> = workspaces.iter().map(|ws| *ws == active).collect();
    if pills.is_empty() {
        pills.push(true);
    }
    if workspaces
        .last()
        .is_some_and(|last| occupied.contains(last))
    {
        pills.push(false);
    }
    while pills.len() < 2 {
        pills.push(false);
    }
    pills
}

/// GTK's font settings (`gtk-xft-hinting`, `-hintstyle`, `-antialias`,
/// `-rgba`) for GNOME's `font-hinting`, `font-antialiasing` and
/// `font-rgba-order` keys, the mapping gnome-settings-daemon's xsettings
/// plugin uses (subpixel order only under rgba antialiasing; Clutter
/// reads `rgba` as rgb too).
pub fn font_rendering(
    hinting: &str,
    antialiasing: &str,
    rgba_order: &str,
) -> (i32, &'static str, i32, &'static str) {
    let style = match hinting {
        "none" => "hintnone",
        "medium" => "hintmedium",
        "full" => "hintfull",
        _ => "hintslight",
    };
    let hint = i32::from(hinting != "none");
    let (aa, rgba) = match antialiasing {
        "none" => (0, "none"),
        "rgba" => (
            1,
            match rgba_order {
                "bgr" => "bgr",
                "vrgb" => "vrgb",
                "vbgr" => "vbgr",
                _ => "rgb",
            },
        ),
        _ => (1, "none"),
    };
    (hint, style, aa, rgba)
}

/// `org.gnome.desktop.interface color-scheme` value for the Dark Style
/// quick toggle.
pub fn color_scheme_for(dark: bool) -> &'static str {
    if dark {
        "prefer-dark"
    } else {
        "default"
    }
}

/// Whether a `color-scheme` value means Dark Style is on.
pub fn is_dark(color_scheme: &str) -> bool {
    color_scheme == "prefer-dark"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The unlock prompt's and polkit dialog's account names are read
    /// reentrantly: another thread's `getpwuid` never changes them.
    #[test]
    fn accounts_survive_concurrent_passwd_lookups() {
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let own = account(uid).expect("kernel session account");
        let other = if uid == 0 { 65534 } else { 0 };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let wrong: usize = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // SAFETY: the returned record is never read.
                    unsafe { libc::getpwuid(other) };
                }
            });
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        (0..25_000)
                            .filter(|_| account(uid).as_ref() != Some(&own))
                            .count()
                    })
                })
                .collect();
            let wrong = readers.into_iter().map(|r| r.join().unwrap()).sum();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            wrong
        });
        assert_eq!(wrong, 0);
    }

    fn at(h: i8, m: i8) -> jiff::civil::DateTime {
        jiff::civil::date(2026, 10, 1).at(h, m, 0, 0)
    }

    #[test]
    fn lock_screen_text_matches_gnome_51() {
        let t = jiff::civil::date(2026, 10, 1).at(22, 38, 0, 0);
        assert_eq!(lock_clock_text(&t, ClockFormat::TwentyFourHour), "22:38");
        assert_eq!(lock_clock_text(&t, ClockFormat::TwelveHour), "10:38 PM");
        assert_eq!(lock_date_text(t.date()), "Thursday October 1");
        assert_eq!(lock_offsets(800), (275, 205));
        assert_eq!(display_name("Ada Lovelace,,,", "ada"), "Ada Lovelace");
        assert_eq!(display_name("", "ada"), "ada");
        assert_eq!(display_name(",,,", "ada"), "ada");
    }

    #[test]
    fn lock_screens_follow_monitors_changed() {
        // Locked on A: B plugged in gets a screen, A's is untouched.
        let (gone, added) = lock_monitors_changed(&[Some("A")], &["A", "B"]);
        assert!(gone.is_empty());
        assert_eq!(added, ["B"]);
        // B and C swap: B's screen goes, C gets one, A's stays.
        let (gone, added) = lock_monitors_changed(&[Some("A"), Some("B")], &["A", "C"]);
        assert_eq!(gone, [1]);
        assert_eq!(added, ["C"]);
        // The primary unplugged: only its screen goes.
        let (gone, added) = lock_monitors_changed(&[Some("A"), Some("B"), Some("C")], &["B", "C"]);
        assert_eq!(gone, [0]);
        assert!(added.is_empty());
        // Every monitor gone, then one back: indices ascend.
        let (gone, added) = lock_monitors_changed(&[Some("A"), Some("B")], &[]);
        assert_eq!(gone, [0, 1]);
        assert!(added.is_empty());
        let (gone, added) = lock_monitors_changed::<&str>(&[], &["A"]);
        assert!(gone.is_empty());
        assert_eq!(added, ["A"]);
        // A screen assigned to no monitor is never dropped for it.
        let (gone, added) = lock_monitors_changed(&[None, Some("A")], &["A"]);
        assert!(gone.is_empty());
        assert!(added.is_empty());
    }

    #[test]
    fn lock_notifications_push_the_clock_up_like_unlock_dialog_layout() {
        // 800 rows, the stack 125 down and 450 tall: 225 rows below it.
        let layout = |n| lock_notifications_layout(800, 125, 450, n);
        assert_eq!(layout(0), (0, 0));
        // Fits below the stack: nothing moves.
        assert_eq!(layout(225), (0, 225));
        // Taller: the stack rises as far as the box reaches into it...
        assert_eq!(layout(250), (25, 250));
        // ...until it is a tenth of the height from the top; the rest of
        // the box scrolls.
        assert_eq!(layout(270), (45, 270));
        assert_eq!(layout(1000), (45, 270));
        // A stack too tall for the screen leaves the box no room.
        assert_eq!(lock_notifications_layout(800, 125, 760, 200), (85, 0));
    }

    #[test]
    fn clock_matches_gnome_51_panel_text() {
        let full = ClockParts::default();
        assert_eq!(
            clock_text(&at(13, 6), ClockFormat::TwelveHour, full),
            "Thu Oct 1\u{2002}\u{2007}1:06 PM"
        );
        assert_eq!(
            clock_text(&at(13, 6), ClockFormat::TwentyFourHour, full),
            "Thu Oct 1\u{2002}13:06"
        );
        assert_eq!(
            clock_text(&at(0, 5), ClockFormat::TwelveHour, full),
            "Thu Oct 1\u{2002}12:05 AM"
        );
        // GNOME 51's defaults (no weekday), from gnome-desktop's own
        // GnomeWallClock in the reference session.
        let gnome = ClockParts {
            weekday: false,
            ..ClockParts::default()
        };
        assert_eq!(
            clock_text(&at(20, 4), ClockFormat::TwentyFourHour, gnome),
            "Oct 1\u{2002}20:04"
        );
        assert_eq!(
            clock_text(&at(20, 4), ClockFormat::TwelveHour, gnome),
            "Oct 1\u{2002}\u{2007}8:04 PM"
        );
    }

    #[test]
    fn clock_parts_follow_the_gnome_keys() {
        let parts = |weekday, date, seconds| ClockParts {
            weekday,
            date,
            seconds,
        };
        let t = at(13, 6);
        let h24 = ClockFormat::TwentyFourHour;
        assert_eq!(
            clock_text(&t, h24, parts(false, true, false)),
            "Oct 1\u{2002}13:06"
        );
        assert_eq!(clock_text(&t, h24, parts(true, false, false)), "Thu 13:06");
        assert_eq!(clock_text(&t, h24, parts(false, false, false)), "13:06");
        assert_eq!(clock_text(&t, h24, parts(false, false, true)), "13:06:00");
        assert_eq!(
            clock_text(&t, ClockFormat::TwelveHour, parts(false, false, true)),
            "\u{2007}1:06:00 PM"
        );
    }

    #[test]
    fn clock_format_parses_the_gsettings_value() {
        assert_eq!(ClockFormat::from_setting("12h"), ClockFormat::TwelveHour);
        assert_eq!(
            ClockFormat::from_setting("24h"),
            ClockFormat::TwentyFourHour
        );
        assert_eq!(
            ClockFormat::from_setting("bogus"),
            ClockFormat::TwentyFourHour
        );
    }

    #[test]
    fn time_only_follows_format_time() {
        let (h12, h24) = (ClockFormat::TwelveHour, ClockFormat::TwentyFourHour);
        assert_eq!(time_only(13, 6, h24, true), "13:06");
        assert_eq!(time_only(0, 5, h24, true), "00:05");
        // `ampm` only strips `%p`, which the 24-hour format never has.
        assert_eq!(time_only(9, 0, h24, false), "09:00");
        assert_eq!(time_only(13, 6, h12, true), "\u{2007}1:06 PM");
        assert_eq!(time_only(0, 5, h12, true), "12:05 AM");
        assert_eq!(time_only(12, 0, h12, true), "12:00 PM");
        assert_eq!(time_only(23, 59, h12, true), "11:59 PM");
        assert_eq!(time_only(15, 0, h12, false), "\u{2007}3:00");
        assert_eq!(time_only(10, 30, h12, false), "10:30");
    }

    #[test]
    fn calendar_heading_matches_gnome() {
        assert_eq!(
            calendar_heading(&at(13, 6)),
            ("Thursday".to_owned(), "October 1 2026".to_owned())
        );
    }

    #[test]
    fn pills_mark_the_active_workspace_and_never_vanish() {
        assert_eq!(
            workspace_pills(&[0, 1, 2], 1, &[1]),
            vec![false, true, false]
        );
        assert_eq!(workspace_pills(&[], 0, &[]), vec![true, false]);
    }

    #[test]
    fn font_rendering_follows_gnome_keys() {
        assert_eq!(
            font_rendering("slight", "grayscale", "rgb"),
            (1, "hintslight", 1, "none")
        );
        assert_eq!(
            font_rendering("none", "rgba", "rgb"),
            (0, "hintnone", 1, "rgb")
        );
        assert_eq!(
            font_rendering("slight", "rgba", "bgr"),
            (1, "hintslight", 1, "bgr")
        );
        assert_eq!(
            font_rendering("slight", "rgba", "rgba"),
            (1, "hintslight", 1, "rgb")
        );
        assert_eq!(
            font_rendering("full", "none", "vrgb"),
            (1, "hintfull", 0, "none")
        );
    }

    #[test]
    fn volume_icons_follow_gnome_thirds() {
        assert_eq!(volume_icon(0.0, false), "audio-volume-muted-symbolic");
        assert_eq!(volume_icon(80.0, true), "audio-volume-muted-symbolic");
        assert_eq!(volume_icon(20.0, false), "audio-volume-low-symbolic");
        assert_eq!(volume_icon(33.0, false), "audio-volume-low-symbolic");
        assert_eq!(volume_icon(50.0, false), "audio-volume-medium-symbolic");
        assert_eq!(volume_icon(100.0, false), "audio-volume-high-symbolic");
        assert_eq!(
            volume_icon(150.0, false),
            "audio-volume-overamplified-symbolic"
        );
    }

    #[test]
    fn month_grid_matches_gnome_51() {
        // October 2026 from Sunday: Sep 27 .. Nov 7, as GNOME draws it.
        let grid = month_grid(2026, 10, 0);
        assert_eq!(grid.len(), 42);
        assert_eq!(grid[0], jiff::civil::date(2026, 9, 27));
        assert_eq!(grid[4], jiff::civil::date(2026, 10, 1));
        assert_eq!(grid[41], jiff::civil::date(2026, 11, 7));
        // From Monday the first row starts on Monday Sep 28.
        assert_eq!(month_grid(2026, 10, 1)[0], jiff::civil::date(2026, 9, 28));
        // GNOME pads one preceding week when the month starts on week start.
        assert_eq!(month_grid(2026, 11, 0)[0], jiff::civil::date(2026, 10, 25));
        assert_eq!(month_grid(2010, 2, 1)[0], jiff::civil::date(2010, 1, 25));
    }

    #[test]
    fn calendar_first_weekday_enum_and_locale_reset() {
        for (day, value) in [
            "sunday",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
        ]
        .into_iter()
        .zip(0..7)
        {
            assert_eq!(calendar_week_start(day, 4), value);
        }
        assert_eq!(calendar_week_start("default", 1), 1);
        assert_eq!(calendar_week_start("default", 0), 0);
    }

    #[test]
    fn calendar_iso_weeks_cross_the_year_for_every_first_weekday() {
        for start in 0..7 {
            let grid = month_grid(2021, 1, start);
            let weeks: Vec<_> = grid
                .into_iter()
                .filter(|day| day.weekday().to_sunday_zero_offset() == 4)
                .map(|day| day.iso_week_date().week())
                .collect();
            assert_eq!(weeks, [53, 1, 2, 3, 4, 5]);
        }
    }

    #[test]
    fn calendar_labels_follow_gnome() {
        assert_eq!(weekday_initials(0).concat(), "SMTWTFS");
        assert_eq!(weekday_initials(1).concat(), "MTWTFSS");
        assert!(is_weekend(jiff::civil::date(2026, 10, 3)));
        assert!(!is_weekend(jiff::civil::date(2026, 10, 2)));
        let today = jiff::civil::date(2026, 10, 1);
        assert_eq!(month_label(today, today), "October");
        assert_eq!(
            month_label(jiff::civil::date(2027, 1, 5), today),
            "January 2027"
        );
    }

    #[test]
    fn time_spans_follow_gnome() {
        assert_eq!(time_span(0), "Just now");
        assert_eq!(time_span(299), "Just now");
        assert_eq!(time_span(300), "5 minutes ago");
        assert_eq!(time_span(3600), "1 hour ago");
        assert_eq!(time_span(86_400), "Yesterday");
        assert_eq!(time_span(3 * 86_400), "3 days ago");
        assert_eq!(time_span(20 * 86_400), "2 weeks ago");
        assert_eq!(time_span(100 * 86_400), "3 months ago");
        assert_eq!(time_span(800 * 86_400), "2 years ago");
    }

    #[test]
    fn switcher_icons_shrink_like_gnome() {
        assert_eq!(switcher_icon_size(1, 1280), 96);
        assert_eq!(switcher_icon_size(3, 1280), 96);
        // 9 x 127 + 8 x 12 = 1239 > 1256? no: fits; 10 do not at 96.
        assert_eq!(switcher_icon_size(9, 1280), 96);
        assert_eq!(switcher_icon_size(10, 1280), 64);
        assert_eq!(switcher_icon_size(40, 1280), 22);
    }

    #[test]
    fn pills_show_gnomes_trailing_empty_workspace() {
        // No windows: GNOME still keeps two workspaces.
        assert_eq!(workspace_pills(&[0], 0, &[]), vec![true, false]);
        // A window on it: GNOME adds the empty one after it.
        assert_eq!(workspace_pills(&[0], 0, &[0]), vec![true, false]);
        // Already on the empty last one: nothing more.
        assert_eq!(workspace_pills(&[0, 1], 1, &[0]), vec![false, true]);
        assert_eq!(
            workspace_pills(&[0, 1], 0, &[0, 1]),
            vec![true, false, false]
        );
    }

    #[test]
    fn dark_style_round_trips_through_color_scheme() {
        assert!(is_dark(color_scheme_for(true)));
        assert!(!is_dark(color_scheme_for(false)));
        assert_eq!(color_scheme_for(false), "default");
    }
}

/// GNOME-style app search ranking (#57): names starting with the query
/// first, then names with a word starting with it, then any other match
/// on name, generic name, keywords, or id; ties keep discovery order.
/// With `fuzzy` (`org.tuna.shell.search fuzzy-app-search`, off by
/// default as in GNOME), after those come the apps only a fuzzy match
/// finds, best first, as Fuzzy Application Search (Dakota's default
/// extension) ranks them: the query's characters in order in the name or
/// a keyword ([`tuna_shell_host::fuzzy`], docs/extension-ports.md).
/// Case-insensitive; a blank query matches nothing.
pub fn rank_apps<'a>(
    apps: &'a [tuna_shell_host::apps::AppEntry],
    query: &str,
    limit: usize,
    fuzzy: bool,
) -> Vec<&'a tuna_shell_host::apps::AppEntry> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u8, f64, usize, &tuna_shell_host::apps::AppEntry)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| {
            let name = app.name.to_lowercase();
            let tier = if name.starts_with(&needle) {
                0
            } else if name
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.starts_with(&needle))
            {
                1
            } else {
                let mut hay = format!("{name} {}", app.app_id.to_lowercase());
                if let Some(g) = &app.generic_name {
                    hay.push(' ');
                    hay.push_str(&g.to_lowercase());
                }
                for k in &app.keywords {
                    hay.push(' ');
                    hay.push_str(&k.to_lowercase());
                }
                if hay.contains(&needle) {
                    2
                } else {
                    if !fuzzy {
                        return None;
                    }
                    let score =
                        tuna_shell_host::fuzzy::app_score(&needle, &app.name, &app.keywords);
                    if score > 0.0 {
                        return Some((3, score, i, app));
                    }
                    return None;
                }
            };
            Some((tier, 0.0, i, app))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, app)| app)
        .collect()
}

/// GNOME 51's default dash favorites (gnome-shell's `favorite-apps`
/// default as GNOME 51 ships it), used when the schema is missing;
/// only those installed are shown.
pub const DEFAULT_FAVORITES: &[&str] = &[
    "org.mozilla.firefox.desktop",
    "org.gnome.Calendar.desktop",
    "org.gnome.Nautilus.desktop",
    "org.gnome.Software.desktop",
    "org.gnome.TextEditor.desktop",
    "org.gnome.Calculator.desktop",
];

#[cfg(test)]
mod search_tests {
    use super::*;
    use tuna_shell_host::apps::AppEntry;

    fn app(id: &str, name: &str, generic: Option<&str>, keywords: &[&str]) -> AppEntry {
        AppEntry {
            app_id: id.to_owned(),
            name: name.to_owned(),
            generic_name: generic.map(str::to_owned),
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            argv: vec!["true".into()],
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        }
    }

    #[test]
    fn prefix_beats_word_prefix_beats_substring() {
        let apps = vec![
            app("a.desktop", "Text Editor", None, &[]),
            app("b.desktop", "Edit Tool", None, &[]),
            app("c.desktop", "Credits", None, &["editing"]),
        ];
        let names: Vec<&str> = rank_apps(&apps, "edit", 10, false)
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(names, vec!["Edit Tool", "Text Editor", "Credits"]);
    }

    #[test]
    fn generic_names_and_keywords_match() {
        let apps = vec![app(
            "org.gnome.Nautilus.desktop",
            "Files",
            Some("File Manager"),
            &["folder"],
        )];
        assert_eq!(rank_apps(&apps, "folder", 5, false).len(), 1);
        assert_eq!(rank_apps(&apps, "manager", 5, false).len(), 1);
        assert_eq!(rank_apps(&apps, "nautilus", 5, false).len(), 1);
    }

    fn names(apps: &[AppEntry], query: &str) -> Vec<String> {
        rank_apps(apps, query, 10, true)
            .iter()
            .map(|a| a.name.clone())
            .collect()
    }

    #[test]
    fn fuzzy_matches_follow_substring_matches() {
        let apps = vec![
            app(
                "org.mozilla.firefox.desktop",
                "Firefox",
                None,
                &["browser", "web"],
            ),
            app(
                "org.gnome.Settings.desktop",
                "GNOME Settings",
                None,
                &["preferences"],
            ),
            app("org.gnome.Software.desktop", "Software", None, &["store"]),
            app("org.gnome.Console.desktop", "Console", None, &["terminal"]),
        ];
        // Typo-style queries only a fuzzy match finds.
        assert_eq!(names(&apps, "fx"), vec!["Firefox"]);
        assert_eq!(names(&apps, "gnmset"), vec!["GNOME Settings"]);
        // An exact name ranks first; substring tiers stay ahead of fuzzy ones.
        assert_eq!(names(&apps, "software")[0], "Software");
        let so = names(&apps, "so");
        assert_eq!(&so[..2], ["Software", "Console"]);
        // Keyword matches (weighted 0.9) rank below name matches.
        let kw = vec![
            app("a.desktop", "Brwsr Tool", None, &[]),
            app("b.desktop", "Other", None, &["brwsr thing"]),
        ];
        assert_eq!(names(&kw, "brr"), vec!["Brwsr Tool", "Other"]);
        assert!(names(&apps, "zq").is_empty());
    }

    #[test]
    fn fuzzy_matching_is_off_unless_enabled() {
        let apps = vec![app("org.mozilla.firefox.desktop", "Firefox", None, &[])];
        assert!(
            rank_apps(&apps, "fx", 10, false).is_empty(),
            "GNOME's default"
        );
        assert_eq!(rank_apps(&apps, "fx", 10, true).len(), 1);
        assert_eq!(
            rank_apps(&apps, "fire", 10, false).len(),
            1,
            "substring still matches"
        );
    }

    #[test]
    fn blank_queries_match_nothing_and_limits_apply() {
        let apps: Vec<AppEntry> = (0..20)
            .map(|i| app(&format!("{i}.desktop"), &format!("App {i}"), None, &[]))
            .collect();
        assert!(rank_apps(&apps, "   ", 5, false).is_empty());
        assert_eq!(rank_apps(&apps, "app", 6, false).len(), 6);
    }
}

/// power-profiles-daemon's neutral profile.
pub const BALANCED: &str = "balanced";

/// GNOME 51's Power Mode tile is checked whenever the profile is not
/// balanced.
pub fn power_mode_checked(profile: &str) -> bool {
    profile != BALANCED
}

/// `last-selected-power-profile`'s schema default (GNOME's
/// `org.gnome.shell` key): what the tile switches to until the user has
/// picked another non-balanced profile.
pub const LAST_SELECTED_DEFAULT: &str = "power-saver";

/// Profile a Power Mode tile click switches to (powerProfiles.js
/// `clicked`): back to balanced when checked, else the last non-balanced
/// profile the user had active.
pub fn power_mode_after_click(profile: &str, last_selected: &str) -> String {
    if power_mode_checked(profile) {
        BALANCED.to_owned()
    } else {
        last_selected.to_owned()
    }
}

/// The profile to remember in `last-selected-power-profile` after the
/// daemon reports `profile` (powerProfiles.js `_sync`): any checked one.
pub fn power_mode_remembered(profile: &str) -> Option<&str> {
    power_mode_checked(profile).then_some(profile)
}

/// Alt+Tab icon size (altTab.js `_setIconSize`): the largest of 96, 64,
/// 48, 32 and 22 at which `items` tiles (icon plus 31px of label and
/// padding, 12px apart) fit `width` less the list's 24px padding.
pub fn switcher_icon_size(items: usize, width: i32) -> i32 {
    const SIZES: [i32; 5] = [96, 64, 48, 32, 22];
    if items <= 1 {
        return SIZES[0];
    }
    let n = items as i32;
    let avail = width - 24;
    SIZES
        .into_iter()
        .find(|size| (size + 31) * n + 12 * (n - 1) <= avail)
        .unwrap_or(SIZES[4])
}

/// GNOME's output volume icon (volume.js `getIcon`): muted at zero or
/// when muted, else low, medium or high by thirds of the range.
pub fn volume_icon(percent: f64, muted: bool) -> &'static str {
    if muted || percent <= 0.0 {
        return "audio-volume-muted-symbolic";
    }
    if percent > 100.0 {
        return "audio-volume-overamplified-symbolic";
    }
    match (3.0 * percent / 100.0).ceil().clamp(1.0, 3.0) as u8 {
        1 => "audio-volume-low-symbolic",
        2 => "audio-volume-medium-symbolic",
        _ => "audio-volume-high-symbolic",
    }
}

/// How long ago a notification arrived, in GNOME's words
/// (dateUtils.js `formatTimeSpan`).
pub fn time_span(seconds: u64) -> String {
    let minutes = seconds / 60;
    let hours = seconds / 3600;
    let days = seconds / 86_400;
    let weeks = days / 7;
    let months = days / 30;
    let years = weeks / 52;
    let plural = |n: u64, one: &str, many: &str| {
        if n == 1 {
            format!("{n} {one}")
        } else {
            format!("{n} {many}")
        }
    };
    if minutes < 5 {
        "Just now".to_owned()
    } else if hours < 1 {
        plural(minutes, "minute ago", "minutes ago")
    } else if days < 1 {
        plural(hours, "hour ago", "hours ago")
    } else if days < 2 {
        "Yesterday".to_owned()
    } else if days < 15 {
        plural(days, "day ago", "days ago")
    } else if weeks < 8 {
        plural(weeks, "week ago", "weeks ago")
    } else if years < 1 {
        plural(months, "month ago", "months ago")
    } else {
        plural(years, "year ago", "years ago")
    }
}

/// Icon for a power profile, as GNOME's Power Mode toggle shows it
/// (`PROFILE_PARAMS`, else `FALLBACK_PARAMS`).
pub fn power_mode_icon(profile: &str) -> &'static str {
    match profile {
        "power-saver" => "power-profile-power-saver-symbolic",
        "performance" => "power-profile-performance-symbolic",
        "balanced" => "power-profile-balanced-symbolic",
        // powerProfiles.js FALLBACK_PARAMS.
        _ => "gnome-power-manager-symbolic",
    }
}

/// Tile subtitle for a power profile, in GNOME's words: the active
/// profile's name, `Custom` for one the shell does not know.
pub fn power_mode_label(profile: &str) -> &'static str {
    match profile {
        "power-saver" => "Power Saver",
        "performance" => "Performance",
        "balanced" => "Balanced",
        // A profile GNOME has no name for (powerProfiles.js FALLBACK_PARAMS).
        _ => "Custom",
    }
}

/// GNOME Gvc's PA_VOLUME_UI_MAX: +11dB on PulseAudio's cubic scale,
/// rounded to an integer PA volume (99957 / PA_VOLUME_NORM=65536).
pub fn volume_limit(amplified: bool) -> f64 {
    if amplified {
        99957.0 / 65536.0 * 100.0
    } else {
        100.0
    }
}

/// `wpctl set-volume` argument for a 0..=`limit` slider value.
pub fn wpctl_volume_arg_with_limit(percent: f64, limit: f64) -> String {
    let percent = percent.clamp(0.0, limit);
    if percent <= 100.0 {
        format!("{:.2}", percent / 100.0)
    } else {
        // Four decimals keep the amplified ceiling below PA_VOLUME_UI_MAX.
        format!("{:.4}", percent / 100.0)
    }
}

/// When a volume slider sounds the volume-change feedback, as gnome-shell
/// 51's `StreamSlider`, the base of its output and microphone sliders, does
/// (js/ui/status/volume.js `_sliderChanged`,
/// `drag-begin`/`drag-end`; js/ui/slider.js `_onPanBegin` emits
/// `drag-begin` before the press moves the handle): never during a drag,
/// once when the drag ends whether or not it moved, and after any other
/// change that moved the level (scroll, keys). Volume writes are
/// asynchronous here, so the drag-end sound waits for writes still in
/// flight and plays at the final level.
#[derive(Debug, Default)]
pub struct VolumeFeedback {
    dragging: bool,
    writes: u32,
    after_writes: bool,
}

impl VolumeFeedback {
    pub fn drag_begin(&mut self) {
        self.dragging = true;
    }

    /// A drag ended: true to sound now, else when the last write lands.
    pub fn drag_end(&mut self) -> bool {
        if !std::mem::take(&mut self.dragging) {
            return false;
        }
        self.after_writes = self.writes > 0;
        !self.after_writes
    }

    /// A volume write began; returns whether it belongs to a drag.
    pub fn write_started(&mut self) -> bool {
        self.writes += 1;
        self.dragging
    }

    /// A write landed (`changed`: it moved the level); true to sound.
    pub fn write_finished(&mut self, in_drag: bool, changed: bool) -> bool {
        self.writes = self.writes.saturating_sub(1);
        let drag_end = self.after_writes && self.writes == 0;
        if drag_end {
            self.after_writes = false;
        }
        drag_end || (changed && !in_drag)
    }
}

/// Slider percentage for a backlight reading.
pub fn brightness_percent(value: u32, max: u32) -> f64 {
    if max == 0 {
        return 0.0;
    }
    (value as f64 * 100.0 / max as f64).clamp(0.0, 100.0)
}

/// One brightness-key step from `percent`: GNOME's scale has twenty
/// steps, and a press lands on the next one up or down.
pub fn brightness_step(percent: f64, up: bool) -> f64 {
    let step = 100.0 / 20.0;
    let index = (percent / step).round();
    let next = if up { index + 1.0 } else { index - 1.0 };
    (next * step).clamp(0.0, 100.0)
}

/// Backlight value for a slider percentage, never below `minimum`, the
/// floor's value (`tuna_backlight::floor_value`). GNOME 51's is
/// max(1, max_brightness / 100), so zero percent selects that floor and
/// the screen never goes black; `org.tuna.shell.brightness` `floor` can
/// lower it to 1 or 0.
pub fn brightness_value(percent: f64, max: u32, minimum: u32) -> u32 {
    let raw = (percent.clamp(0.0, 100.0) * max as f64 / 100.0).round() as u32;
    raw.clamp(minimum.min(max), max)
}

#[cfg(test)]
mod service_tests {
    use super::*;

    #[test]
    fn brightness_keys_step_by_a_twentieth() {
        assert_eq!(brightness_step(50.0, true), 55.0);
        assert_eq!(brightness_step(52.0, false), 45.0);
        assert_eq!(brightness_step(100.0, true), 100.0);
        assert_eq!(brightness_step(0.0, false), 0.0);
    }

    #[test]
    fn power_mode_follows_gnome_51() {
        assert!(!power_mode_checked("balanced"));
        assert!(power_mode_checked("power-saver"));
        assert!(power_mode_checked("performance"));
        assert_eq!(power_mode_label("power-saver"), "Power Saver");
        assert_eq!(power_mode_label("balanced"), "Balanced");
        assert_eq!(power_mode_label("unknown"), "Custom");
        assert_eq!(power_mode_icon("unknown"), "gnome-power-manager-symbolic");
        assert_eq!(
            power_mode_icon("balanced"),
            "power-profile-balanced-symbolic"
        );
    }

    #[test]
    fn power_mode_click_returns_to_the_last_non_balanced_profile() {
        // Balanced -> the key's value; any other profile -> balanced.
        assert_eq!(
            power_mode_after_click("balanced", "performance"),
            "performance"
        );
        assert_eq!(
            power_mode_after_click("balanced", LAST_SELECTED_DEFAULT),
            "power-saver"
        );
        assert_eq!(
            power_mode_after_click("performance", "performance"),
            "balanced"
        );
        assert_eq!(
            power_mode_after_click("power-saver", "performance"),
            "balanced"
        );
        // Only checked (non-balanced) profiles are remembered.
        assert_eq!(power_mode_remembered("performance"), Some("performance"));
        assert_eq!(power_mode_remembered("power-saver"), Some("power-saver"));
        assert_eq!(power_mode_remembered("balanced"), None);
    }

    #[test]
    fn amplified_slider_ceiling_matches_gnome_without_rounding_above_it() {
        let max = volume_limit(true);
        assert_eq!(volume_limit(false), 100.0);
        assert_eq!(wpctl_volume_arg_with_limit(104.0, max), "1.0400");
        let capped = wpctl_volume_arg_with_limit(250.0, max)
            .parse::<f64>()
            .unwrap();
        assert!(capped > 1.52 && capped <= max / 100.0);
        assert_eq!(wpctl_volume_arg_with_limit(104.0, 100.0), "1.00");
    }

    #[test]
    fn slider_feedback_sounds_once_at_drag_end_and_after_other_changes() {
        // Scroll/keys: every change that moved the level sounds.
        let mut feedback = VolumeFeedback::default();
        let write = feedback.write_started();
        assert!(feedback.write_finished(write, true));
        let write = feedback.write_started();
        assert!(!feedback.write_finished(write, false));
        // A drag is silent while it moves, then sounds once when it ends,
        // after the writes it started have landed.
        feedback.drag_begin();
        let first = feedback.write_started();
        let last = feedback.write_started();
        assert!(!feedback.write_finished(first, true));
        assert!(!feedback.drag_end());
        assert!(!feedback.dragging);
        assert!(feedback.write_finished(last, true));
        // A press and release that moved nothing still sounds (drag-end).
        feedback.drag_begin();
        assert!(feedback.drag_end());
        // A release without a drag is nothing.
        assert!(!feedback.drag_end());
        // A write that starts after the drag is an ordinary change again.
        let write = feedback.write_started();
        assert!(feedback.write_finished(write, true));
    }

    #[test]
    fn wpctl_volume_argument_is_bounded() {
        assert_eq!(wpctl_volume_arg_with_limit(40.0, 100.0), "0.40");
        assert_eq!(wpctl_volume_arg_with_limit(250.0, 100.0), "1.00");
    }

    #[test]
    fn brightness_round_trips_and_never_goes_black() {
        assert_eq!(brightness_percent(512, 1024), 50.0);
        assert_eq!(brightness_percent(5, 0), 0.0);
        let gnome = |max: u32| {
            tuna_backlight::floor_value(
                tuna_backlight::BacklightKind::Firmware,
                max,
                tuna_backlight::Floor::Gnome,
            )
        };
        assert_eq!(brightness_value(50.0, 1024, gnome(1024)), 512);
        assert_eq!(brightness_value(0.0, 1024, gnome(1024)), 10);
        assert_eq!(brightness_value(0.0, 1000, gnome(1000)), 10);
        assert_eq!(brightness_value(0.0, 20, gnome(20)), 1);
        assert_eq!(brightness_value(100.0, 1024, gnome(1024)), 1024);
        assert_eq!(brightness_value(30.0, 0, gnome(0)), 0);
    }

    #[test]
    fn brightness_value_reaches_each_floor_and_steps_back_up() {
        use tuna_backlight::{floor_value, BacklightKind, Floor};
        for kind in [BacklightKind::Raw, BacklightKind::Firmware] {
            for (floor, bottom) in [(Floor::Gnome, 4), (Floor::Minimum, 1), (Floor::Off, 0)] {
                let min = floor_value(kind, 400, floor);
                assert_eq!(brightness_value(0.0, 400, min), bottom);
                assert_eq!(brightness_value(0.1, 400, min), bottom);
                assert_eq!(brightness_value(100.0, 400, min), 400);
                // A key press up from the bottom lights the panel again.
                let up = brightness_step(brightness_percent(bottom, 400), true);
                assert_eq!(brightness_value(up, 400, min), 20);
                // And down from the first step lands on the floor.
                let down = brightness_step(brightness_percent(20, 400), false);
                assert_eq!(brightness_value(down, 400, min), bottom);
            }
        }
    }
}

/// Idle lock follows the screen shield: fade for ten seconds, then lock,
/// or a longer configured lock-delay. Disabled animations remove that minimum.
pub fn idle_lock_ms(idle_delay_s: u32, lock_enabled: bool, lock_delay_s: u32, fade_ms: u64) -> u64 {
    if idle_delay_s == 0 || !lock_enabled {
        return 0;
    }
    u64::from(idle_delay_s) * 1000 + (u64::from(lock_delay_s) * 1000).max(fade_ms)
}

/// GNOME's idle shield fade (`STANDARD_FADE_TIME`) before motion policy.
pub const IDLE_FADE_MS: u64 = 10_000;

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn idle_lock_follows_gnome_keys() {
        assert_eq!(
            idle_lock_ms(300, true, 0, IDLE_FADE_MS),
            310_000,
            "GNOME 51 default"
        );
        assert_eq!(idle_lock_ms(300, true, 30, IDLE_FADE_MS), 330_000);
        assert_eq!(idle_lock_ms(2, true, 0, 0), 2000);
        assert_eq!(idle_lock_ms(2, true, 20, 0), 22000);
        assert_eq!(
            idle_lock_ms(0, true, 0, IDLE_FADE_MS),
            0,
            "idle-delay 0 is never"
        );
        assert_eq!(
            idle_lock_ms(300, false, 0, IDLE_FADE_MS),
            0,
            "lock disabled"
        );
        // A slowed fade (factor 4) outlasts a short lock delay, as in GNOME.
        assert_eq!(idle_lock_ms(300, true, 30, 4 * IDLE_FADE_MS), 340_000);
    }
}

/// The compositor's wallpaper drop file, from GNOME's background keys:
/// the picture URI on the first line (the dark variant when the dark
/// style is on and one is set; none when `picture-options` is "none"),
/// GNOME's `primary-color` on the second.
pub fn wallpaper_drop(
    uri: &str,
    uri_dark: &str,
    prefer_dark: bool,
    options: &str,
    primary: &str,
    accent: &str,
) -> String {
    let picture = if options == "none" {
        ""
    } else if prefer_dark && !uri_dark.is_empty() {
        uri_dark
    } else {
        uri
    };
    format!("{picture}\n{primary}\n{}\n", accent_hex(accent))
}

/// GNOME's accent colors (`org.gnome.desktop.interface accent-color`,
/// libadwaita's `AdwAccentColor` backgrounds), blue for anything else.
pub fn accent_hex(name: &str) -> &'static str {
    match name {
        "teal" => "#2190a4",
        "green" => "#3a944a",
        "yellow" => "#c88800",
        "orange" => "#ed5b00",
        "red" => "#e62d42",
        "pink" => "#d56199",
        "purple" => "#9141ac",
        "slate" => "#6f8396",
        _ => "#3584e4",
    }
}

/// The red, green and blue of `#rrggbb`, each 0 to 1 (0 for a channel
/// that does not parse).
pub fn hex_rgb(color: &str) -> [f64; 3] {
    let hex = color.trim_start_matches('#');
    [0, 2, 4].map(|i| {
        hex.get(i..i + 2)
            .and_then(|c| u8::from_str_radix(c, 16).ok())
            .map_or(0.0, |c| f64::from(c) / 255.0)
    })
}

/// `st-lighten(color, amount)` as St resolves it
/// (`get_color_from_lighten_term`: HSL luminance plus `amount`, 0 to 1).
/// `color` is `#rrggbb`.
pub fn lighten(color: &str, amount: f64) -> String {
    let [r, g, b] = hex_rgb(color);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let (h, s) = if max == min {
        (0.0, 0.0)
    } else {
        let d = max - min;
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (h / 6.0, s)
    };
    let l = (l + amount).clamp(0.0, 1.0);
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        let hue = |mut t: f64| {
            if t < 0.0 {
                t += 1.0;
            }
            if t > 1.0 {
                t -= 1.0;
            }
            if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            }
        };
        (hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0))
    };
    let byte = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
}

#[cfg(test)]
mod wallpaper_tests {
    use super::wallpaper_drop;

    #[test]
    fn wallpaper_follows_gnome_background_keys() {
        let l = "file:///usr/share/backgrounds/gnome/adwaita-l.jxl";
        let d = "file:///usr/share/backgrounds/gnome/adwaita-d.jxl";
        assert_eq!(
            wallpaper_drop(l, d, false, "zoom", "#023c88", "blue"),
            format!("{l}\n#023c88\n#3584e4\n")
        );
        assert_eq!(
            wallpaper_drop(l, d, true, "zoom", "#023c88", "purple"),
            format!("{d}\n#023c88\n#9141ac\n")
        );
        assert_eq!(
            wallpaper_drop(l, "", true, "zoom", "#023c88", ""),
            format!("{l}\n#023c88\n#3584e4\n")
        );
        assert_eq!(
            wallpaper_drop(l, d, false, "none", "#023c88", "slate"),
            "\n#023c88\n#6f8396\n"
        );
    }
}

/// One event from org.gnome.Shell.CalendarServer: its id (source uid,
/// a newline, then the component's), summary, and Unix start and end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalEvent {
    pub id: String,
    pub summary: String,
    pub start: i64,
    pub end: i64,
}

/// Whether an event overlaps an interval (calendar.js
/// `_eventOverlapsInterval`; zero-length events count).
pub fn event_overlaps(e0: i64, e1: i64, i0: i64, i1: i64) -> bool {
    if e0 >= i0 && e1 < i1 {
        return true;
    }
    !(e1 <= i0 || i1 <= e0)
}

/// A day's bounds as Unix seconds in `tz`: its midnight and the next.
pub fn day_bounds(day: jiff::civil::Date, tz: &jiff::tz::TimeZone) -> (i64, i64) {
    let at = |d: jiff::civil::Date| {
        d.at(0, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .map(|z| z.timestamp().as_second())
            .unwrap_or(0)
    };
    let next = day.tomorrow().unwrap_or(day);
    (at(day), at(next))
}

/// Merge EventsAddedOrUpdated: an occurrence of a recurring event
/// (an id not ending in a newline) first drops every earlier
/// occurrence of its parent, once per batch, as GNOME does.
pub fn events_added(
    events: &mut std::collections::BTreeMap<String, CalEvent>,
    added: Vec<CalEvent>,
) {
    let mut handled: Vec<String> = Vec::new();
    for event in added {
        if !event.id.ends_with('\n') {
            let parent = match event.id.rfind('\n') {
                Some(i) => event.id[..=i].to_owned(),
                None => String::new(),
            };
            if !handled.contains(&parent) {
                events_remove_matching(events, &parent);
                handled.push(parent);
            }
        }
        events.insert(event.id.clone(), event);
    }
}

/// Drop every event whose id starts with `prefix`; whether any went.
pub fn events_remove_matching(
    events: &mut std::collections::BTreeMap<String, CalEvent>,
    prefix: &str,
) -> bool {
    let before = events.len();
    events.retain(|id, _| !id.starts_with(prefix));
    events.len() != before
}

/// The events overlapping `[begin, end)`, in GNOME's order: by start,
/// or by end for events running in from before the interval.
pub fn events_between<'a>(
    events: impl IntoIterator<Item = &'a CalEvent>,
    begin: i64,
    end: i64,
) -> Vec<CalEvent> {
    let mut out: Vec<CalEvent> = events
        .into_iter()
        .filter(|e| event_overlaps(e.start, e.end, begin, end))
        .cloned()
        .collect();
    let key = |e: &CalEvent| {
        if e.start < begin && e.end <= end {
            e.end
        } else {
            e.start
        }
    };
    out.sort_by_key(key);
    out
}

/// The events card's title for the selected day (dateMenu.js
/// `_updateTitle`).
pub fn events_title(selected: jiff::civil::Date, today: jiff::civil::Date) -> String {
    if selected == today {
        "Today".to_owned()
    } else if today.yesterday().ok() == Some(selected) {
        "Yesterday".to_owned()
    } else if today.tomorrow().ok() == Some(selected) {
        "Tomorrow".to_owned()
    } else if selected.year() == today.year() {
        selected.strftime("%B %-d").to_string()
    } else {
        selected.strftime("%B %-d %Y").to_string()
    }
}

/// An event's time line under its summary on `day` (dateMenu.js
/// `_formatEventTime`): "All Day", a time span, or dates and times for
/// events running past the day.
pub fn event_time_text(
    event: &CalEvent,
    day: jiff::civil::Date,
    tz: &jiff::tz::TimeZone,
    format: ClockFormat,
    this_year: i16,
) -> String {
    const EN: char = '\u{2013}';
    let (day_start, day_end) = day_bounds(day, tz);
    let local = |t: i64| {
        jiff::Timestamp::from_second(t)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .to_zoned_datetime(tz.clone())
            .datetime()
    };
    let time_only = |t: i64| {
        let fmt = match format {
            ClockFormat::TwentyFourHour => "%H:%M",
            ClockFormat::TwelveHour => "%l:%M %p",
        };
        local(t).strftime(fmt).to_string()
    };
    if event.start == day_start && event.end == day_end {
        return "All Day".to_owned();
    }
    let (start_time, end_time) = (time_only(event.start), time_only(event.end));
    if event.start < day_start || event.end > day_end {
        let midnight =
            |d: jiff::civil::DateTime| d.hour() == 0 && d.minute() == 0 && d.second() == 0;
        let start = local(event.start);
        let mut end = local(event.end);
        let (starts_midnight, ends_midnight) = (midnight(start), midnight(end));
        if ends_midnight {
            end = end.checked_sub(jiff::Span::new().days(1)).unwrap_or(end);
        }
        let fmt = if start.year() == this_year && end.year() == this_year {
            "%m/%d"
        } else {
            "%x"
        };
        let (sd, ed) = (
            start.strftime(fmt).to_string(),
            end.strftime(fmt).to_string(),
        );
        if starts_midnight && ends_midnight {
            format!("{sd} {EN} {ed}")
        } else {
            format!("{sd} {start_time} {EN} {ed} {end_time}")
        }
    } else {
        format!("{start_time} {EN} {end_time}")
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;
    use jiff::civil::date;
    use std::collections::BTreeMap;

    fn tz() -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::UTC
    }

    fn ev(id: &str, start: i64, end: i64) -> CalEvent {
        CalEvent {
            id: id.into(),
            summary: id.trim().into(),
            start,
            end,
        }
    }

    #[test]
    fn titles_follow_gnome_51() {
        let today = date(2026, 10, 2);
        assert_eq!(events_title(today, today), "Today");
        assert_eq!(events_title(date(2026, 10, 1), today), "Yesterday");
        assert_eq!(events_title(date(2026, 10, 3), today), "Tomorrow");
        assert_eq!(events_title(date(2026, 10, 9), today), "October 9");
        assert_eq!(events_title(date(2027, 1, 9), today), "January 9 2027");
    }

    #[test]
    fn event_times_follow_gnome_51() {
        let day = date(2026, 10, 2);
        let (d0, d1) = day_bounds(day, &tz());
        let h = 3600;
        let all_day = ev("a\n", d0, d1);
        assert_eq!(
            event_time_text(&all_day, day, &tz(), ClockFormat::TwentyFourHour, 2026),
            "All Day"
        );
        let meeting = ev("b\n", d0 + 10 * h, d0 + 10 * h + 1800);
        assert_eq!(
            event_time_text(&meeting, day, &tz(), ClockFormat::TwentyFourHour, 2026),
            "10:00 \u{2013} 10:30"
        );
        assert_eq!(
            event_time_text(&meeting, day, &tz(), ClockFormat::TwelveHour, 2026),
            "10:00 AM \u{2013} 10:30 AM"
        );
        // Three whole days through this one: dates only, the end day
        // inclusive.
        let trip = ev("c\n", d0 - 24 * h, d1 + 24 * h);
        assert_eq!(
            event_time_text(&trip, day, &tz(), ClockFormat::TwentyFourHour, 2026),
            "10/01 \u{2013} 10/03"
        );
        // Overnight: dates and times.
        let night = ev("d\n", d0 - 2 * h, d0 + 6 * h);
        assert_eq!(
            event_time_text(&night, day, &tz(), ClockFormat::TwentyFourHour, 2026),
            "10/01 22:00 \u{2013} 10/02 06:00"
        );
    }

    #[test]
    fn overlap_sort_and_recurrence_follow_gnome() {
        let (d0, d1) = day_bounds(date(2026, 10, 2), &tz());
        let mut events = BTreeMap::new();
        events_added(
            &mut events,
            vec![
                ev("src\nlate\n", d0 + 7200, d0 + 9000),
                ev("src\nearly\n", d0 + 3600, d0 + 5400),
                ev("src\nyesterday\n", d0 - 7200, d0 - 3600),
                ev("src\nzero\n", d0 + 600, d0 + 600),
            ],
        );
        let today: Vec<_> = events_between(events.values(), d0, d1)
            .into_iter()
            .map(|e| e.summary)
            .collect();
        assert_eq!(today, ["src\nzero", "src\nearly", "src\nlate"]);
        // A recurring occurrence replaces its parent's earlier ones.
        events_added(&mut events, vec![ev("src\nrec\n1", d0, d0 + 60)]);
        events_added(&mut events, vec![ev("src\nrec\n2", d0 + 120, d0 + 180)]);
        assert!(!events.contains_key("src\nrec\n1"));
        assert!(events.contains_key("src\nrec\n2"));
        // A source going away takes its events.
        assert!(events_remove_matching(&mut events, "src\n"));
        assert!(events.is_empty());
    }
}

/// One Wi-Fi access point as NetworkManager reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPoint {
    pub path: String,
    pub ssid: Vec<u8>,
    pub strength: u8,
    pub flags: u32,
    pub wpa_flags: u32,
    pub rsn_flags: u32,
    pub mode: u32,
}

/// GNOME's grouping of access points (network.js `WirelessNetwork`):
/// one network per SSID, mode and security, at its best access point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub name: String,
    pub ssid: Vec<u8>,
    /// The strongest access point's path and strength.
    pub ap: String,
    pub strength: u8,
    pub security: WifiSecurity,
    pub active: bool,
    /// A saved connection for it, when NetworkManager has one.
    pub connection: Option<String>,
}

/// What a network asks of a client, as far as GNOME's menu cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WifiSecurity {
    /// No privacy, or OWE (opportunistic encryption, no secret).
    Open,
    /// WEP or WPA/WPA2/WPA3 personal: a password.
    Personal,
    /// 802.1X: GNOME sends these to Settings.
    Enterprise,
}

impl WifiSecurity {
    /// From NM's AP flags (NM80211ApFlags, NM80211ApSecurityFlags).
    pub fn of(flags: u32, wpa: u32, rsn: u32) -> Self {
        const PRIVACY: u32 = 0x1;
        const KEY_MGMT_802_1X: u32 = 0x200;
        const KEY_MGMT_OWE: u32 = 0x800;
        const KEY_MGMT_OWE_TM: u32 = 0x1000;
        if (wpa | rsn) & KEY_MGMT_802_1X != 0 {
            Self::Enterprise
        } else if rsn & (KEY_MGMT_OWE | KEY_MGMT_OWE_TM) != 0
            && (wpa | rsn) & !(KEY_MGMT_OWE | KEY_MGMT_OWE_TM | 0xff) == 0
        {
            Self::Open
        } else if wpa != 0 || rsn != 0 || flags & PRIVACY != 0 {
            Self::Personal
        } else {
            Self::Open
        }
    }

    /// GNOME's lock icon: neither open nor OWE.
    pub fn secure(self) -> bool {
        self != Self::Open
    }
}

/// GNOME's signal icon names (network.js `signalToIcon`).
pub fn signal_icon(strength: u8) -> &'static str {
    match strength {
        0..=19 => "network-wireless-signal-none-symbolic",
        20..=39 => "network-wireless-signal-weak-symbolic",
        40..=49 => "network-wireless-signal-ok-symbolic",
        50..=79 => "network-wireless-signal-good-symbolic",
        _ => "network-wireless-signal-excellent-symbolic",
    }
}

/// GNOME shows at most this many networks (`MAX_VISIBLE_NETWORKS`).
pub const MAX_VISIBLE_NETWORKS: usize = 8;

/// The Wi-Fi menu's networks in GNOME's order: saved first, then
/// stronger, then secure, then by name; hidden SSIDs skipped.
/// `known` maps SSIDs to saved connection paths.
pub fn wifi_networks(
    aps: &[AccessPoint],
    active_ap: Option<&str>,
    known: &[(Vec<u8>, String)],
) -> Vec<WifiNetwork> {
    let mut nets: Vec<(WifiNetwork, u32, Vec<String>)> = Vec::new();
    for ap in aps.iter().filter(|ap| !ap.ssid.is_empty()) {
        let security = WifiSecurity::of(ap.flags, ap.wpa_flags, ap.rsn_flags);
        match nets
            .iter_mut()
            .find(|(n, mode, _)| n.ssid == ap.ssid && *mode == ap.mode && n.security == security)
        {
            Some((net, _, paths)) => {
                paths.push(ap.path.clone());
                if ap.strength > net.strength {
                    net.strength = ap.strength;
                    net.ap = ap.path.clone();
                }
            }
            None => {
                let name = String::from_utf8(ap.ssid.clone())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&ap.ssid).into_owned());
                nets.push((
                    WifiNetwork {
                        name: if name.is_empty() {
                            "<unknown>".into()
                        } else {
                            name
                        },
                        ssid: ap.ssid.clone(),
                        ap: ap.path.clone(),
                        strength: ap.strength,
                        security,
                        active: false,
                        connection: None,
                    },
                    ap.mode,
                    vec![ap.path.clone()],
                ));
            }
        }
    }
    let mut out: Vec<WifiNetwork> = nets
        .into_iter()
        .map(|(mut net, _, paths)| {
            net.active = active_ap.is_some_and(|a| paths.iter().any(|p| p == a));
            net.connection = known
                .iter()
                .find(|(ssid, _)| *ssid == net.ssid)
                .map(|(_, path)| path.clone());
            net
        })
        .collect();
    out.sort_by(|a, b| {
        b.connection
            .is_some()
            .cmp(&a.connection.is_some())
            .then(b.strength.cmp(&a.strength))
            .then(b.security.secure().cmp(&a.security.secure()))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out.truncate(MAX_VISIBLE_NETWORKS);
    out
}

#[cfg(test)]
mod wifi_tests {
    use super::*;

    fn ap(path: &str, ssid: &str, strength: u8, rsn: u32) -> AccessPoint {
        AccessPoint {
            path: path.into(),
            ssid: ssid.as_bytes().to_vec(),
            strength,
            flags: if rsn != 0 { 1 } else { 0 },
            wpa_flags: 0,
            rsn_flags: rsn,
            mode: 2,
        }
    }

    #[test]
    fn signal_icons_follow_gnome() {
        assert_eq!(signal_icon(10), "network-wireless-signal-none-symbolic");
        assert_eq!(signal_icon(20), "network-wireless-signal-weak-symbolic");
        assert_eq!(signal_icon(45), "network-wireless-signal-ok-symbolic");
        assert_eq!(signal_icon(79), "network-wireless-signal-good-symbolic");
        assert_eq!(
            signal_icon(80),
            "network-wireless-signal-excellent-symbolic"
        );
    }

    #[test]
    fn security_follows_nm_flags() {
        assert_eq!(WifiSecurity::of(0, 0, 0), WifiSecurity::Open);
        assert_eq!(WifiSecurity::of(1, 0, 0), WifiSecurity::Personal); // WEP
        assert_eq!(WifiSecurity::of(1, 0, 0x188), WifiSecurity::Personal); // WPA2-PSK
        assert_eq!(WifiSecurity::of(1, 0, 0x288), WifiSecurity::Enterprise);
        assert_eq!(WifiSecurity::of(0, 0, 0x888), WifiSecurity::Open); // OWE
    }

    #[test]
    fn networks_group_and_sort_like_gnome() {
        let aps = vec![
            ap("/ap/1", "Cafe", 40, 0),
            ap("/ap/2", "Home", 30, 0x188),
            ap("/ap/3", "Home", 70, 0x188),
            ap("/ap/4", "Neighbour", 90, 0x188),
            ap("/ap/5", "", 99, 0),
            ap("/ap/6", "Library", 40, 0x188),
        ];
        let known = vec![(b"Home".to_vec(), "/conn/7".to_string())];
        let nets = wifi_networks(&aps, Some("/ap/2"), &known);
        let names: Vec<_> = nets.iter().map(|n| n.name.as_str()).collect();
        // Saved first, then strength, then secure before open at equal
        // strength; the hidden SSID is skipped.
        assert_eq!(names, ["Home", "Neighbour", "Library", "Cafe"]);
        let home = &nets[0];
        assert!(home.active, "any of its access points counts");
        assert_eq!(home.ap, "/ap/3", "the strongest access point");
        assert_eq!(home.strength, 70);
        assert_eq!(home.connection.as_deref(), Some("/conn/7"));
        assert!(!nets[3].security.secure());
    }

    #[test]
    fn at_most_eight_networks_show() {
        let aps: Vec<_> = (0..12)
            .map(|i| ap(&format!("/ap/{i}"), &format!("Net {i:02}"), 50, 0))
            .collect();
        assert_eq!(wifi_networks(&aps, None, &[]).len(), MAX_VISIBLE_NETWORKS);
    }
}

/// One BlueZ device (org.bluez.Device1) as GNOME's menu sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub path: String,
    pub alias: String,
    pub icon: Option<String>,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
}

/// GNOME's device list (bluetooth.js): paired or trusted devices,
/// connected first, then by name; none while the adapter is off.
pub fn bt_devices(devices: &[BtDevice], powered: bool) -> Vec<BtDevice> {
    if !powered {
        return Vec::new();
    }
    let mut out: Vec<BtDevice> = devices
        .iter()
        .filter(|d| d.paired || d.trusted)
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(a.alias.to_lowercase().cmp(&b.alias.to_lowercase()))
    });
    out
}

/// The Bluetooth toggle's subtitle: the one connected device's name,
/// "N Connected", or none.
pub fn bt_subtitle(devices: &[BtDevice]) -> Option<String> {
    let connected: Vec<&BtDevice> = devices.iter().filter(|d| d.connected).collect();
    match connected.as_slice() {
        [] => None,
        [one] => Some(one.alias.clone()),
        many => Some(format!("{} Connected", many.len())),
    }
}

/// A device's symbolic icon from BlueZ's Icon name.
pub fn bt_icon(icon: Option<&str>) -> String {
    match icon {
        Some(name) if name.ends_with("-symbolic") => name.to_owned(),
        Some(name) if !name.is_empty() => format!("{name}-symbolic"),
        _ => "bluetooth-active-symbolic".to_owned(),
    }
}

#[cfg(test)]
mod bt_tests {
    use super::*;

    fn dev(alias: &str, paired: bool, connected: bool) -> BtDevice {
        BtDevice {
            path: format!("/org/bluez/hci0/{alias}"),
            alias: alias.into(),
            icon: Some("audio-headset".into()),
            paired,
            trusted: false,
            connected,
        }
    }

    #[test]
    fn devices_filter_and_sort_like_gnome() {
        let all = vec![
            dev("Speaker", true, false),
            dev("headphones", true, true),
            dev("Stranger", false, false),
            dev("Keyboard", true, false),
        ];
        let names: Vec<_> = bt_devices(&all, true)
            .into_iter()
            .map(|d| d.alias)
            .collect();
        assert_eq!(names, ["headphones", "Keyboard", "Speaker"]);
        assert!(bt_devices(&all, false).is_empty(), "nothing while off");
    }

    #[test]
    fn subtitle_and_icon_follow_gnome() {
        assert_eq!(bt_subtitle(&[dev("A", true, false)]), None);
        assert_eq!(bt_subtitle(&[dev("A", true, true)]).as_deref(), Some("A"));
        assert_eq!(
            bt_subtitle(&[dev("A", true, true), dev("B", true, true)]).as_deref(),
            Some("2 Connected")
        );
        assert_eq!(bt_icon(Some("audio-headset")), "audio-headset-symbolic");
        assert_eq!(bt_icon(None), "bluetooth-active-symbolic");
    }
}

pub fn sink_icon(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("headphone") || lower.contains("headset") {
        "audio-headphones-symbolic"
    } else if lower.contains("hdmi") || lower.contains("displayport") {
        "video-display-symbolic"
    } else {
        "audio-speakers-symbolic"
    }
}

/// GNOME's icon grid modes (iconGrid.js `defaultGridModes`) as
/// (columns, rows): the one whose shape is closest to the grid's area.
pub fn grid_mode(width: i32, height: i32) -> (usize, usize) {
    const MODES: [(usize, usize); 4] = [(3, 8), (4, 6), (6, 4), (8, 3)];
    let ratio = f64::from(width.max(1)) / f64::from(height.max(1));
    let mut best = MODES[3];
    let mut closest = f64::INFINITY;
    for (columns, rows) in MODES {
        let mode = columns as f64 / rows as f64;
        if (ratio - mode).abs() < (ratio - closest).abs() {
            closest = mode;
            best = (columns, rows);
        }
    }
    best
}

#[cfg(test)]
mod grid_mode_tests {
    use super::*;

    #[test]
    fn grid_modes_follow_the_area_like_gnome() {
        // 1280x800: the grid between search and dash is wide.
        assert_eq!(grid_mode(1280, 550), (8, 3));
        assert_eq!(grid_mode(1920, 830), (8, 3));
        // 4:3 screens get six columns of four.
        assert_eq!(grid_mode(1024, 600), (6, 4));
        // Portrait.
        assert_eq!(grid_mode(800, 1100), (4, 6));
        assert_eq!(grid_mode(600, 1600), (3, 8));
    }
}

/// A saved connection a wired device can use (NM `AvailableConnections`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WiredConnection {
    pub path: String,
    /// `connection.id`.
    pub name: String,
    /// `connection.timestamp`: when it was last up, 0 if never.
    pub timestamp: u64,
}

/// One NetworkManager ethernet device as GNOME's wired toggle sees it
/// (network.js `NMWiredDeviceItem`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WiredDevice {
    pub path: String,
    /// NetworkManager device Interface, used to distinguish several adapters.
    pub interface: String,
    /// `NMDeviceState`.
    pub state: u32,
    /// The device's usable connections, any order.
    pub connections: Vec<WiredConnection>,
    /// The connection its active connection runs, and that active
    /// connection's `NMActiveConnectionState`.
    pub active: Option<(String, u32)>,
    /// Its active connection is NetworkManager's primary connection.
    pub primary: bool,
}

/// `NMActiveConnectionState` values GNOME's wired item tells apart.
const AC_ACTIVATING: u32 = 1;
const AC_ACTIVATED: u32 = 2;
const AC_DEACTIVATED: u32 = 4;
/// `NMConnectivityState` FULL.
const CONNECTIVITY_FULL: u32 = 4;

impl WiredDevice {
    /// `NMMenuItem.state`: the active connection's, else DEACTIVATED.
    fn ac_state(&self) -> u32 {
        self.active.as_ref().map_or(AC_DEACTIVATED, |(_, s)| *s)
    }

    /// `is_active`: activating or up.
    pub fn is_active(&self) -> bool {
        self.ac_state() <= AC_ACTIVATED
    }

    /// GNOME lists a device only in these states (`_shouldShowDevice`):
    /// not unmanaged, not unavailable (no cable).
    pub fn shown(&self) -> bool {
        matches!(
            self.state,
            30 | 40 | 50 | 60 | 70 | 80 | 90 | 100 | 110 | 120
        )
    }

    /// `NMWiredDeviceItem.icon_name`, given NetworkManager's
    /// `Connectivity`.
    pub fn icon(&self, connectivity: u32) -> &'static str {
        match self.ac_state() {
            AC_ACTIVATING => "network-wired-acquiring-symbolic",
            AC_ACTIVATED if !self.primary || connectivity == CONNECTIVITY_FULL => {
                "network-wired-symbolic"
            }
            AC_ACTIVATED => "network-wired-no-route-symbolic",
            _ => "network-wired-disconnected-symbolic",
        }
    }

    /// The connections by name (`ItemSorter`'s order).
    fn sorted(&self) -> Vec<&WiredConnection> {
        let mut c: Vec<&WiredConnection> = self.connections.iter().collect();
        c.sort_by(|a, b| a.name.cmp(&b.name));
        c
    }

    /// `_getActivatableItem`: the most recently used connection, else
    /// the first by name; `None` means connect automatically.
    fn activatable(&self) -> Option<&WiredConnection> {
        self.connections
            .iter()
            .filter(|c| c.timestamp > 0)
            .max_by_key(|c| c.timestamp)
            .or_else(|| self.sorted().into_iter().next())
    }

    /// What activating the device does (`NMDeviceItem.activate`).
    pub fn click(&self) -> WiredAction {
        if self.active.is_some() {
            WiredAction::Disconnect
        } else {
            match self.activatable() {
                Some(c) => WiredAction::Activate(c.path.clone()),
                None => WiredAction::AutoConnect,
            }
        }
    }

    /// The device's menu rows (`NMDeviceItem._sync`): one profile is a
    /// single row named for the device; several are radio rows plus
    /// Turn Off while up; none is a Connect row.
    pub fn menu(&self, device_name: &str) -> Vec<WiredRow> {
        let active = self.active.as_ref().map(|(c, _)| c.as_str());
        match self.connections.len() {
            0 => vec![WiredRow::AutoConnect {
                label: device_name.to_owned(),
            }],
            1 => vec![WiredRow::Single {
                label: device_name.to_owned(),
                active: self.is_active(),
                action: self.click(),
            }],
            _ => {
                let mut rows: Vec<WiredRow> = self
                    .sorted()
                    .into_iter()
                    .map(|c| {
                        let on = active == Some(c.path.as_str()) && self.is_active();
                        WiredRow::Radio {
                            label: c.name.clone(),
                            active: on,
                            // Radio mode only activates.
                            action: (!on).then(|| WiredAction::Activate(c.path.clone())),
                        }
                    })
                    .collect();
                if self.is_active() {
                    rows.push(WiredRow::TurnOff);
                }
                rows
            }
        }
    }
}

/// What a wired click asks NetworkManager for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WiredAction {
    /// `Device.Disconnect`.
    Disconnect,
    /// `ActivateConnection` of this saved connection on the device.
    Activate(String),
    /// `AddAndActivateConnection` of an empty connection (`_autoConnect`).
    AutoConnect,
}

/// One row of GNOME's wired menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WiredRow {
    /// No profile yet: the device's name, connecting automatically.
    AutoConnect { label: String },
    /// One profile: the device's name with a Connect/Disconnect subtitle.
    Single {
        label: String,
        active: bool,
        action: WiredAction,
    },
    /// Several profiles: each by name, a dot on the active one.
    Radio {
        label: String,
        active: bool,
        action: Option<WiredAction>,
    },
    /// Disconnect, under radio rows while up.
    TurnOff,
}

/// GNOME's wired toggle (`NMWiredToggle`): shown with any listed
/// device; checked while one is up; its icon is the primary device's
/// (the first active one, else the most recently used); its subtitle
/// is "N connected" with several up, else none (the device's name
/// equals the title).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WiredToggle {
    pub visible: bool,
    pub checked: bool,
    pub icon: &'static str,
    pub subtitle: Option<String>,
}

pub fn wired_toggle(devices: &[WiredDevice], connectivity: u32) -> WiredToggle {
    let shown: Vec<&WiredDevice> = devices.iter().filter(|d| d.shown()).collect();
    let active: Vec<&&WiredDevice> = shown.iter().filter(|d| d.is_active()).collect();
    let primary = wired_primary(devices);
    WiredToggle {
        visible: !shown.is_empty(),
        checked: !active.is_empty(),
        icon: primary.map_or("network-wired-disconnected-symbolic", |d| {
            d.icon(connectivity)
        }),
        subtitle: (active.len() > 1).then(|| format!("{} connected", active.len())),
    }
}

/// `NMToggle._getPrimaryItem`: the first active listed device, else
/// the most recently used, else the first.
pub fn wired_primary(devices: &[WiredDevice]) -> Option<&WiredDevice> {
    let shown: Vec<&WiredDevice> = devices.iter().filter(|d| d.shown()).collect();
    shown.iter().copied().find(|d| d.is_active()).or_else(|| {
        shown
            .iter()
            .copied()
            .filter(|d| d.connections.iter().any(|c| c.timestamp > 0))
            .max_by_key(|d| d.connections.iter().map(|c| c.timestamp).max())
            .or_else(|| shown.first().copied())
    })
}

/// A toggle click (`NMToggle.activate`): every active device goes down;
/// with none up, the primary device comes up.
pub fn wired_click(devices: &[WiredDevice]) -> Vec<(String, WiredAction)> {
    let active: Vec<(String, WiredAction)> = devices
        .iter()
        .filter(|d| d.shown() && d.is_active())
        .map(|d| (d.path.clone(), WiredAction::Disconnect))
        .collect();
    if !active.is_empty() {
        return active;
    }
    wired_primary(devices)
        .map(|d| vec![(d.path.clone(), d.click())])
        .unwrap_or_default()
}

#[cfg(test)]
mod wired_tests {
    use super::*;

    fn conn(path: &str, name: &str, timestamp: u64) -> WiredConnection {
        WiredConnection {
            path: path.into(),
            name: name.into(),
            timestamp,
        }
    }

    #[test]
    fn wired_toggle_and_menu_follow_gnome() {
        // A plugged-in device with no profile: shown, off, Connect row.
        let mut dev = WiredDevice {
            path: "/d/1".into(),
            state: 30,
            ..Default::default()
        };
        let t = wired_toggle(std::slice::from_ref(&dev), 4);
        assert!(t.visible && !t.checked);
        assert_eq!(t.icon, "network-wired-disconnected-symbolic");
        assert_eq!(dev.click(), WiredAction::AutoConnect);
        assert_eq!(
            dev.menu("Wired"),
            [WiredRow::AutoConnect {
                label: "Wired".into()
            }]
        );
        // No cable (unavailable): hidden.
        dev.state = 20;
        assert!(!wired_toggle(std::slice::from_ref(&dev), 4).visible);

        // One profile, up as the primary connection without internet.
        dev.state = 100;
        dev.connections = vec![conn("/c/1", "Wired connection 1", 5)];
        dev.active = Some(("/c/1".into(), 2));
        dev.primary = true;
        let t = wired_toggle(std::slice::from_ref(&dev), 3);
        assert!(t.checked);
        assert_eq!(t.subtitle, None);
        assert_eq!(t.icon, "network-wired-no-route-symbolic");
        assert_eq!(dev.icon(4), "network-wired-symbolic");
        assert_eq!(dev.click(), WiredAction::Disconnect);
        assert_eq!(
            dev.menu("Wired"),
            [WiredRow::Single {
                label: "Wired".into(),
                active: true,
                action: WiredAction::Disconnect
            }]
        );

        // Two profiles, down: the most recently used activates; radio
        // rows by name, no Turn Off.
        dev.connections = vec![conn("/c/2", "Office", 9), conn("/c/1", "Home", 5)];
        dev.active = None;
        dev.state = 30;
        assert_eq!(dev.click(), WiredAction::Activate("/c/2".into()));
        let rows = dev.menu("Wired");
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            WiredRow::Radio {
                label: "Home".into(),
                active: false,
                action: Some(WiredAction::Activate("/c/1".into()))
            }
        );
        // Up on Home: a dot on it, Turn Off last.
        dev.active = Some(("/c/1".into(), 1));
        let rows = dev.menu("Wired");
        assert_eq!(
            rows[0],
            WiredRow::Radio {
                label: "Home".into(),
                active: true,
                action: None
            }
        );
        assert_eq!(rows[2], WiredRow::TurnOff);
        assert_eq!(dev.icon(4), "network-wired-acquiring-symbolic");

        assert_eq!(
            wired_click(std::slice::from_ref(&dev)),
            [("/d/1".to_owned(), WiredAction::Disconnect)]
        );
        // Two devices up: "2 connected".
        let mut other = dev.clone();
        other.path = "/d/2".into();
        assert_eq!(
            wired_toggle(&[dev, other], 4).subtitle.as_deref(),
            Some("2 connected")
        );
    }
}

pub fn mic_icon(percent: f64, muted: bool) -> &'static str {
    if muted || percent <= 0.0 {
        return "microphone-sensitivity-muted-symbolic";
    }
    match (3.0 * percent / 100.0).ceil().clamp(1.0, 3.0) as u8 {
        1 => "microphone-sensitivity-low-symbolic",
        2 => "microphone-sensitivity-medium-symbolic",
        _ => "microphone-sensitivity-high-symbolic",
    }
}

#[cfg(test)]
mod mic_tests {
    use super::*;

    #[test]
    fn recording_shows_like_gnome() {
        assert_eq!(
            mic_icon(50.0, true),
            "microphone-sensitivity-muted-symbolic"
        );
        assert_eq!(mic_icon(20.0, false), "microphone-sensitivity-low-symbolic");
        assert_eq!(
            mic_icon(50.0, false),
            "microphone-sensitivity-medium-symbolic"
        );
        assert_eq!(
            mic_icon(100.0, false),
            "microphone-sensitivity-high-symbolic"
        );
    }
}

/// Where a drop on an app-grid tile lands (iconGrid.js `DragLocation`):
/// within 20px of either side it is between tiles, else on the tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEdge {
    Start,
    OnIcon,
    End,
}

/// GNOME's `LEFT_DIVIDER_LEEWAY` and `RIGHT_DIVIDER_LEEWAY`.
const DIVIDER_LEEWAY: f64 = 20.0;

pub fn drop_edge(x: f64, width: f64) -> DropEdge {
    if x < DIVIDER_LEEWAY {
        DropEdge::Start
    } else if x > width - DIVIDER_LEEWAY {
        DropEdge::End
    } else {
        DropEdge::OnIcon
    }
}

/// The grid's order (appDisplay.js `_compareItems`): items the saved
/// `app-picker-layout` places come first by page and position, the rest
/// by name. `items` are (id, name); returns indices into it.
pub fn grid_order(items: &[(&str, &str)], layout: &[Vec<(String, i32)>]) -> Vec<usize> {
    let place = |id: &str| {
        layout.iter().enumerate().find_map(|(page, entries)| {
            entries
                .iter()
                .find(|(key, _)| key == id)
                .map(|(_, pos)| (page, *pos))
        })
    };
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| match (place(items[a].0), place(items[b].0)) {
        (None, None) => items[a].1.to_lowercase().cmp(&items[b].1.to_lowercase()),
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(pa), Some(pb)) => pa.cmp(&pb),
    });
    order
}

/// GNOME's drop between tiles (appDisplay.js `_getDropTarget` then
/// `_moveItem`): the dragged item takes the target's place, the others
/// reflowing away from where it came from; on an edge the reflow cannot
/// push, the neighbour in that direction is the target instead (not
/// past the row's ends). `None` when nothing moves.
pub fn grid_reorder(
    order: &[String],
    source: &str,
    target: usize,
    edge: DropEdge,
    columns: usize,
) -> Option<Vec<String>> {
    let from = order.iter().position(|id| id == source)?;
    if from == target || edge == DropEdge::OnIcon || target >= order.len() {
        return None;
    }
    let forward = from < target; // the reflow runs back toward `from`
    let column = target % columns.max(1);
    let mut to = target;
    if edge == DropEdge::Start && forward && column > 0 {
        to -= 1;
    } else if edge == DropEdge::End && !forward && column + 1 < columns {
        to += 1;
    }
    let mut out = order.to_vec();
    let item = out.remove(from);
    out.insert(to.min(out.len()), item);
    (out != order).then_some(out)
}

/// The order as `app-picker-layout` pages (appDisplay.js `_savePages`):
/// each item's position on its page.
#[cfg(test)]
pub fn grid_pages(order: &[String], per_page: usize) -> Vec<Vec<(String, i32)>> {
    order
        .chunks(per_page.max(1))
        .map(|page| {
            page.iter()
                .enumerate()
                .map(|(i, id)| (id.clone(), i as i32))
                .collect()
        })
        .collect()
}

/// Saved pages are boundaries, not merely a global sort order. Keep each
/// existing page short and append previously unplaced items at the end.
pub fn grid_layout_pages(
    items: &[(&str, &str)],
    layout: &[Vec<(String, i32)>],
    per_page: usize,
) -> Vec<Vec<String>> {
    let capacity = per_page.max(1);
    let mut pages = Vec::new();
    let mut placed = std::collections::HashSet::new();
    for saved in layout {
        let mut saved = saved.clone();
        saved.sort_by_key(|(_, position)| *position);
        let ids: Vec<String> = saved
            .into_iter()
            .filter_map(|(id, _)| {
                (items.iter().any(|(key, _)| *key == id) && placed.insert(id.clone())).then_some(id)
            })
            .collect();
        pages.extend(ids.chunks(capacity).map(|page| page.to_vec()));
    }
    if pages.is_empty() {
        pages.push(Vec::new());
    }
    for index in grid_order(items, layout) {
        let id = items[index].0;
        if !placed.insert(id.to_owned()) {
            continue;
        }
        if pages.last().is_some_and(|page| page.len() >= capacity) {
            pages.push(Vec::new());
        }
        pages.last_mut().unwrap().push(id.to_owned());
    }
    pages
}

pub fn grid_move_in_pages(
    pages: &[Vec<String>],
    source: &str,
    target: &str,
    edge: DropEdge,
    columns: usize,
    per_page: usize,
) -> Option<Vec<Vec<String>>> {
    let (from_page, from) = pages.iter().enumerate().find_map(|(page, ids)| {
        ids.iter()
            .position(|id| id == source)
            .map(|index| (page, index))
    })?;
    let (to_page, target_index) = pages.iter().enumerate().find_map(|(page, ids)| {
        ids.iter()
            .position(|id| id == target)
            .map(|index| (page, index))
    })?;
    if source == target || edge == DropEdge::OnIcon {
        return None;
    }
    let mut result = pages.to_vec();
    if from_page == to_page {
        result[from_page] = grid_reorder(&pages[from_page], source, target_index, edge, columns)?;
    } else {
        let item = result[from_page].remove(from);
        let index = target_index + usize::from(edge == DropEdge::End);
        result[to_page].insert(index, item);
        let mut page = to_page;
        while result[page].len() > per_page.max(1) {
            let spill = result[page].pop().unwrap();
            page += 1;
            if page == result.len() {
                result.push(Vec::new());
            }
            result[page].insert(0, spill);
        }
    }
    // GNOME removes a page when its last icon leaves; non-empty short
    // pages retain their boundary (iconGrid.js _removeItemData).
    result.retain(|page| !page.is_empty());
    (result != pages).then_some(result)
}

pub fn grid_save_pages(pages: &[Vec<String>]) -> Vec<Vec<(String, i32)>> {
    pages
        .iter()
        .map(|page| {
            page.iter()
                .enumerate()
                .map(|(position, id)| (id.clone(), position as i32))
                .collect()
        })
        .collect()
}

/// A saved layout with `target` replaced by `folder` and `dragged`
/// gone (renumbered), as GNOME's `_createFolder` places a new folder
/// where the target was. `None` when there is no saved layout.
pub fn grid_pages_replace(
    pages: &[Vec<(String, i32)>],
    target: &str,
    folder: &str,
    dragged: &str,
) -> Option<Vec<Vec<(String, i32)>>> {
    if pages.iter().all(|p| p.is_empty()) {
        return None;
    }
    Some(
        pages
            .iter()
            .map(|page| {
                page.iter()
                    .filter(|(id, _)| id != dragged)
                    .map(|(id, _)| {
                        if id == target {
                            folder.to_owned()
                        } else {
                            id.clone()
                        }
                    })
                    .enumerate()
                    .map(|(i, id)| (id, i as i32))
                    .collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod grid_layout_tests {
    use super::*;

    #[test]
    fn moving_between_pages_preserves_the_short_source_page_on_rebuild() {
        let items = [("a", "A"), ("b", "B"), ("c", "C"), ("d", "D"), ("e", "E")];
        let pages = vec![
            vec!["a".into(), "b".into(), "c".into()],
            vec!["d".into(), "e".into()],
        ];
        let moved = grid_move_in_pages(&pages, "b", "d", DropEdge::Start, 3, 3).unwrap();
        assert_eq!(moved, vec![vec!["a", "c"], vec!["b", "d", "e"]]);
        assert_eq!(
            grid_layout_pages(&items, &grid_save_pages(&moved), 3),
            moved
        );
        let mut more = items.to_vec();
        more.push(("f", "F"));
        assert_eq!(
            grid_layout_pages(&more, &grid_save_pages(&moved), 3),
            vec![vec!["a", "c"], vec!["b", "d", "e"], vec!["f"]]
        );
    }

    #[test]
    fn page_moves_spill_only_into_following_pages_and_deduplicate_saved_ids() {
        let pages = vec![vec!["a".into(), "b".into()], vec!["c".into(), "d".into()]];
        let moved = grid_move_in_pages(&pages, "a", "c", DropEdge::End, 2, 2).unwrap();
        assert_eq!(moved, vec![vec!["b"], vec!["c", "a"], vec!["d"]]);
        let saved = vec![
            vec![("a".into(), 1), ("a".into(), 0), ("missing".into(), 2)],
            vec![("b".into(), 0)],
        ];
        assert_eq!(
            grid_layout_pages(&[("a", "A"), ("b", "B")], &saved, 2),
            vec![vec!["a"], vec!["b"]]
        );
    }

    #[test]
    fn moving_the_last_icon_removes_only_the_empty_page() {
        let pages = vec![vec!["a".into()], vec!["b".into(), "c".into()]];
        assert_eq!(
            grid_move_in_pages(&pages, "a", "b", DropEdge::Start, 3, 3).unwrap(),
            vec![vec!["a", "b", "c"]]
        );
        assert_eq!(
            grid_layout_pages(
                &[("b", "B")],
                &[vec![("gone".into(), 0)], vec![("b".into(), 0)]],
                3
            ),
            vec![vec!["b"]]
        );
    }

    #[test]
    fn grid_reorders_and_saves_like_gnome() {
        // The saved layout first, the rest by name.
        let items = [
            ("c", "Cheese"),
            ("a", "Abacus"),
            ("z", "Zebra"),
            ("b", "Boxes"),
        ];
        let layout = vec![vec![("z".to_owned(), 0), ("c".to_owned(), 1)]];
        assert_eq!(grid_order(&items, &layout), [2, 0, 1, 3]);
        assert_eq!(grid_order(&items, &[]), [1, 3, 0, 2]);

        let ids: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).to_vec();
        let ids_of = |v: Vec<String>| v.join("");
        // Dragged forward onto the start edge of "d": it lands before d.
        let moved = grid_reorder(&ids, "a", 3, DropEdge::Start, 8).unwrap();
        assert_eq!(ids_of(moved), "bcade");
        // Dragged back onto the end edge of "b": it lands after b.
        let moved = grid_reorder(&ids, "e", 1, DropEdge::End, 8).unwrap();
        assert_eq!(ids_of(moved), "abecd");
        // Back onto the start edge: before the target.
        assert_eq!(
            ids_of(grid_reorder(&ids, "e", 1, DropEdge::Start, 8).unwrap()),
            "aebcd"
        );
        // On the icon is a folder, not a move; onto itself nothing.
        assert_eq!(grid_reorder(&ids, "a", 3, DropEdge::OnIcon, 8), None);
        assert_eq!(grid_reorder(&ids, "c", 2, DropEdge::End, 8), None);
        // Pages of two.
        assert_eq!(
            grid_pages(&ids, 2),
            [
                vec![("a".to_owned(), 0), ("b".to_owned(), 1)],
                vec![("c".to_owned(), 0), ("d".to_owned(), 1)],
                vec![("e".to_owned(), 0)],
            ]
        );
        let saved = vec![vec![
            ("a".to_owned(), 0),
            ("b".to_owned(), 1),
            ("c".to_owned(), 2),
        ]];
        assert_eq!(
            grid_pages_replace(&saved, "b", "F", "a"),
            Some(vec![vec![("F".to_owned(), 0), ("c".to_owned(), 1)]])
        );
        assert_eq!(grid_pages_replace(&[], "b", "F", "a"), None);
        assert_eq!(drop_edge(10.0, 113.0), DropEdge::Start);
        assert_eq!(drop_edge(56.0, 113.0), DropEdge::OnIcon);
        assert_eq!(drop_edge(100.0, 113.0), DropEdge::End);
    }
}
