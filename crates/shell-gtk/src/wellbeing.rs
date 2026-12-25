//! Wellbeing: screen-time history/limits and break reminders (P-ST-02, #354).
//!
//! A headless port of GNOME Shell 51's `timeLimitsManager.js` (`TimeLimitsManager`)
//! and `breakManager.js` (`BreakManager` + dispatchers), plus the history file
//! GNOME Settings 51's wellbeing panel reads. This module owns no widgets: it is
//! pure state machines, history-file IO and GSettings reads that the GTK shell
//! drives from a timer. Compositor state is read only, through
//! `org.gnome.Mutter.IdleMonitor`'s `GetIdletime` (the same call `notify.rs`
//! makes); nothing here writes compositor state or bumps any protocol version.
//!
//! GNOME 51 baselines (all at the `51.0` tag):
//!
//! - Schemas (defaults and key types):
//!   <https://github.com/GNOME/gsettings-desktop-schemas/tree/51.0/schemas>,
//!   tag object `1a97aa82fe617217ed1b251665f7f3c6b536e407`.
//! - `js/misc/timeLimitsManager.js` and `js/misc/breakManager.js`:
//!   <https://github.com/GNOME/gnome-shell/tree/51.0/js/misc>,
//!   tag object `f50fc2b43906873ecdc3585e765ee01a27ffaa5a`.
//! - `panels/wellbeing/cc-screen-time-statistics-row.c` (history format read by
//!   Settings) and `cc-wellbeing-panel.c` (history path
//!   `$XDG_DATA_HOME/gnome-shell/session-active-history.json`):
//!   <https://github.com/GNOME/gnome-control-center/tree/51.0/panels/wellbeing>,
//!   tag object `0bb754c5f1e793939e504c1d081d846c071c4b7e`.
//!
//! Deliberate deviations from GNOME, all recorded here rather than hidden:
//!
//! - Activity source. GNOME derives active/inactive from logind (`State`,
//!   `IdleHint`, `PreparingForSleep`). Tuna has no logind user tracking in the
//!   shell, so active means "compositor idle time below the session
//!   `idle-delay`", read from IdleMonitor. Lock is a subset of idle (a locked
//!   session accumulates idle time), matching GNOME's accounting. Suspend is
//!   detected as a wall-clock jump with no matching monotonic advance, and the
//!   gap is backdated to inactive from the last poll.
//! - Polling, not watches. GNOME uses idle watches and exact timers; the shell
//!   drives [`ScreenTimeTracker::poll`] (every ~30 s) and [`BreakService::poll`]
//!   (every ~2 s) from GLib timeouts, so edges fire within one poll period.
//!   Clock steps are likewise found by polling rather than GNOME's kernel
//!   time-change source: each poll compares a millisecond wall-minus-monotonic
//!   offset and only a change of [`CLOCK_STEP_THRESHOLD_MS`] or more shifts
//!   history, so ticks at different sub-second phases never do.
//! - `format_time_span` uses integer floors for both the number and the plural
//!   form. GNOME's float counts can render "1 minutes" for 90 s; that quirk is
//!   not reproduced.
//! - The parental session-limit source is polled by the GTK wellbeing runtime
//!   and posts its separate 60 s warning and reached notice. `malcontent.rs`
//!   feeds it from AccountsService and malcontent-timerd on the system bus,
//!   and reports active time back to timerd (`malcontent_usage.rs`) from the
//!   same polls, whether or not history is enabled. Reaching the limit locks
//!   the screen through the compositor lock, and the compositor then refuses
//!   both a verified user and logind's `Unlock` until the limit is released
//!   (`SetParentalLock`). Meanwhile the lock screen shows GNOME's shield in
//!   the password entry's place (`lock.rs`), whose Ignore asks a parent for
//!   more time (`RequestExtension`); only a new estimate from timerd
//!   releases the limit, whatever the parent's answer said.
//! - Grayscale and break fade-screen expose *desired* state
//!   ([`ScreenTimeEvent::GrayscaleChanged`], [`BreakUiEvent::FadeScreen`]);
//!   tuna-compositor has no desaturate/brightness effect hook yet, so applying
//!   them is a union-time compositor item (no protocol bump is made here).

#[cfg(not(test))]
use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;

// ---------------------------------------------------------------------------
// Schemas, paths and GNOME constants
// ---------------------------------------------------------------------------

/// Wellbeing daily-limit settings.
pub const SCREEN_TIME_SCHEMA: &str = "org.gnome.desktop.screen-time-limits";
/// Wellbeing bedtime schedule settings (GNOME 52, `gnome-shell !4140` /
/// `gsettings-desktop-schemas !123`).
pub const BEDTIME_SCHEMA: &str = "org.gnome.desktop.bedtime";
/// Break-reminder parent settings (`selected-breaks`).
pub const BREAK_SCHEMA: &str = "org.gnome.desktop.break-reminders";
/// Per-type child schemas, keyed by [`BreakType::id`].
pub const BREAK_EYESIGHT_SCHEMA: &str = "org.gnome.desktop.break-reminders.eyesight";
/// Per-type child schemas, keyed by [`BreakType::id`].
pub const BREAK_MOVEMENT_SCHEMA: &str = "org.gnome.desktop.break-reminders.movement";

/// History directory under `$XDG_DATA_HOME`, shared with gnome-shell so GNOME
/// Settings 51 shows Tuna's history without changes (`cc-wellbeing-panel.c`).
pub const HISTORY_DIR_NAME: &str = "gnome-shell";
/// History file name, exactly as gnome-shell writes it.
pub const HISTORY_FILE_NAME: &str = "session-active-history.json";

/// `HISTORY_THRESHOLD_SECONDS`: entries older than 14 weeks are dropped.
pub const HISTORY_THRESHOLD_SECONDS: i64 = 14 * 7 * 24 * 60 * 60;
/// `LIMIT_UPCOMING_NOTIFICATION_TIME_SECONDS`: warn 10 min before the limit.
pub const LIMIT_UPCOMING_NOTIFICATION_SECONDS: i64 = 10 * 60;
pub const PARENTAL_LIMIT_WARNING_SECONDS: i64 = 60;
/// `GRAYSCALE_FADE_TIME_SECONDS` / `GRAYSCALE_SATURATION` for limit grayscale.
pub const GRAYSCALE_FADE_SECONDS: f64 = 3.0;
/// Full desaturation factor once the daily limit is reached.
pub const GRAYSCALE_SATURATION: f64 = 1.0;
/// `BREAK_OVERDUE_TIME_SECONDS`: overdue notice 60 s after a break was due.
pub const BREAK_OVERDUE_SECONDS: i64 = 60;
/// `BREAK_UPCOMING_NOTIFICATION_TIME_SECONDS`: warn 2 min before a break.
pub const BREAK_UPCOMING_NOTIFICATION_SECONDS: &[i64] = &[2 * 60];
/// `BREAK_COUNTDOWN_TIME_SECONDS`: prominent countdown for the last 60 s.
pub const BREAK_COUNTDOWN_SECONDS: i64 = 60;
/// `MIN_BREAK_LENGTH_SECONDS`: idle this long before it counts as idle.
pub const MIN_BREAK_LENGTH_SECONDS: i64 = 10;
/// `BRIGHTNESS_FADE_TIME_SECONDS` / `BRIGHTNESS_FACTOR` for break fade-screen.
pub const BREAK_FADE_SECONDS: f64 = 3.0;
/// Brightness multiplier while a fading break is in progress.
pub const BREAK_BRIGHTNESS_FACTOR: f64 = 0.6;
/// GNOME counts the day from 03:00 local to dodge DST transitions at 01:00-02:00.
pub const DAY_START_HOUR: i8 = 3;
/// Break types with pre-defined child schemas, as `SUPPORTED_BREAK_TYPES`.
pub const SUPPORTED_BREAK_TYPES: &[&str] = &["eyesight", "movement"];
/// Recommended screen-time poll period for the shell timer.
pub const SCREEN_TIME_POLL: Duration = Duration::from_secs(30);
/// Recommended break poll period for the shell timer.
pub const BREAK_POLL: Duration = Duration::from_secs(2);

// Schema defaults at the 51.0 tag (plus GNOME 52 bedtime defaults), used
// when a schema or key is not installed.
pub const DEFAULT_HISTORY_ENABLED: bool = true;
pub const DEFAULT_DAILY_LIMIT_ENABLED: bool = false;
pub const DEFAULT_DAILY_LIMIT_SECONDS: i64 = 28800;
pub const DEFAULT_GRAYSCALE: bool = true;
pub const DEFAULT_BEDTIME_ENABLED: bool = false;
pub const DEFAULT_BEDTIME_HOUR: u8 = 22;
pub const DEFAULT_BEDTIME_MINUTE: u8 = 0;
pub const DEFAULT_SESSION_IDLE_DELAY_SECONDS: u32 = 300;

// ---------------------------------------------------------------------------
// History file: `UserState` transitions
// ---------------------------------------------------------------------------

/// Active/inactive user state. The numeric values are the on-disk format, so
/// they must not change (`UserState` in `timeLimitsManager.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i64)]
pub enum UserState {
    Inactive = 0,
    Active = 1,
}

impl UserState {
    fn from_int(v: i64) -> Option<Self> {
        match v {
            0 => Some(Self::Inactive),
            1 => Some(Self::Active),
            _ => None,
        }
    }
}

/// One edge event: the user moved from `old_state` to `new_state` at
/// `wall_time_secs` (wall clock, seconds since the Unix epoch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub old_state: UserState,
    pub new_state: UserState,
    pub wall_time_secs: i64,
}

/// Why a history file could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    /// The file does not exist; the caller should start with empty history.
    // Reserved: loaders report a missing file as empty history, so nothing
    // constructs this yet; kept for API completeness and tests.
    #[allow(dead_code)]
    NotFound,
    /// The file exists but is unreadable or fails validation. The raw text is
    /// kept for logging; the file itself is left untouched.
    Corrupt(String),
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "history file not found"),
            Self::Corrupt(detail) => write!(f, "corrupt history file: {detail}"),
        }
    }
}

/// Parse history with GNOME's loader rules (`_loadTransitions`): a top-level
/// array of `{oldState, newState, wallTimeSecs}` with states in {0, 1},
/// `oldState != newState`, and non-decreasing integer wall times.
pub fn parse_history(text: &str) -> Result<Vec<Transition>, HistoryError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| HistoryError::Corrupt(e.to_string()))?;
    let array = value
        .as_array()
        .ok_or_else(|| HistoryError::Corrupt("not an array".into()))?;
    let mut out = Vec::with_capacity(array.len());
    let mut previous = 0i64;
    for (i, entry) in array.iter().enumerate() {
        let detail = |why: &str| HistoryError::Corrupt(format!("entry {i}: {why}"));
        let obj = entry.as_object().ok_or_else(|| detail("not an object"))?;
        let int = |key: &str| {
            obj.get(key)
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| detail(key))
        };
        let old = UserState::from_int(int("oldState")?).ok_or_else(|| detail("oldState"))?;
        let new = UserState::from_int(int("newState")?).ok_or_else(|| detail("newState"))?;
        let wall = int("wallTimeSecs")?;
        if old == new {
            return Err(detail("oldState == newState"));
        }
        if wall < previous {
            return Err(detail("wallTimeSecs decreased"));
        }
        previous = wall;
        out.push(Transition {
            old_state: old,
            new_state: new,
            wall_time_secs: wall,
        });
    }
    Ok(out)
}

/// Serialize history exactly as gnome-shell does: a JSON array of
/// `{oldState, newState, wallTimeSecs}` objects.
pub fn render_history(transitions: &[Transition]) -> String {
    let array: Vec<serde_json::Value> = transitions
        .iter()
        .map(|t| {
            serde_json::json!({
                "oldState": t.old_state as i64,
                "newState": t.new_state as i64,
                "wallTimeSecs": t.wall_time_secs,
            })
        })
        .collect();
    serde_json::Value::Array(array).to_string()
}

/// GNOME's `_filterOldTransition`: always drop future entries; drop entries
/// older than the retention threshold except the newest one, which seeds the
/// current open interval.
pub fn keep_transition(entry: &Transition, idx: usize, len: usize, now_secs: i64) -> bool {
    entry.wall_time_secs <= now_secs
        && (entry.wall_time_secs >= now_secs - HISTORY_THRESHOLD_SECONDS || idx + 1 == len)
}

/// Drop the first entry of consecutive equal-time pairs whose states cancel out
/// (an on/off toggle within the same second), exactly as `_storeTransitions`
/// does: the loop skips pushing `first` when it pairs with `second`, and
/// `second` itself survives unless it also pairs forward.
///
/// Micro-deviation: a leading `ACTIVE → INACTIVE` left behind by the collapse
/// is dropped too. It closes an interval that no longer exists, and keeping it
/// would count the whole day as active (e.g. a suspend backdated into the
/// startup second). GNOME Settings already skips such a leading edge when it
/// renders history, so dropping it keeps the limit accounting and the panel
/// in agreement.
pub fn collapse_equal_time_pairs(transitions: &mut Vec<Transition>) {
    let mut kept = Vec::with_capacity(transitions.len());
    for (i, first) in transitions.iter().enumerate() {
        let pairs = transitions.get(i + 1).is_some_and(|next| {
            next.wall_time_secs == first.wall_time_secs && first.old_state == next.new_state
        });
        if !pairs {
            kept.push(*first);
        }
    }
    if kept
        .first()
        .is_some_and(|t| t.old_state == UserState::Active && t.new_state == UserState::Inactive)
    {
        kept.remove(0);
    }
    *transitions = kept;
}

/// The history path GNOME Settings 51 reads:
/// `$XDG_DATA_HOME/gnome-shell/session-active-history.json`.
pub fn history_path() -> PathBuf {
    glib::user_data_dir()
        .join(HISTORY_DIR_NAME)
        .join(HISTORY_FILE_NAME)
}

/// In-memory history plus its backing file. Load failures other than
/// "missing" leave the file on disk untouched and report [`HistoryError`];
/// the tracker then starts from empty history without fabricating usage.
#[derive(Debug)]
pub struct HistoryStore {
    path: PathBuf,
    transitions: Vec<Transition>,
}

impl HistoryStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            transitions: Vec::new(),
        }
    }

    // Inspection API for tests and diagnostics; the runtime holds the path.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }

    /// Load, validate and apply retention, mirroring `_loadTransitions`.
    /// Returns the number of transitions kept.
    pub fn load(&mut self, now_secs: i64) -> Result<usize, HistoryError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.transitions.clear();
                return Ok(0);
            }
            Err(e) => return Err(HistoryError::Corrupt(e.to_string())),
        };
        let parsed = parse_history(&text)?;
        let len = parsed.len();
        self.transitions = parsed
            .into_iter()
            .enumerate()
            .filter(|(i, t)| keep_transition(t, *i, len, now_secs))
            .map(|(_, t)| t)
            .collect();
        Ok(self.transitions.len())
    }

    pub fn push(&mut self, transition: Transition) {
        self.transitions.push(transition);
    }

    /// Trim retention, collapse equal-time pairs and write atomically
    /// (temp file plus rename) with owner-only permissions, as
    /// `_storeTransitions` does with `Gio.FileCreateFlags.PRIVATE`. An empty
    /// store deletes the file instead.
    pub fn store(&mut self, now_secs: i64) -> io::Result<()> {
        let len = self.transitions.len();
        let kept: Vec<Transition> = std::mem::take(&mut self.transitions)
            .into_iter()
            .enumerate()
            .filter(|(i, t)| keep_transition(t, *i, len, now_secs))
            .map(|(_, t)| t)
            .collect();
        self.transitions = kept;
        collapse_equal_time_pairs(&mut self.transitions);
        if self.transitions.is_empty() {
            return self.delete();
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let body = render_history(&self.transitions);
        let tmp = self.path.with_extension("json.tmp");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true).mode(0o600);
            let mut file = opts.open(&tmp)?;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Delete the backing file, ignoring "not found" (`_deleteTransitions`).
    /// Recording can only resume by writing fresh transitions afterwards.
    pub fn delete(&mut self) -> io::Result<()> {
        self.transitions.clear();
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

// ---------------------------------------------------------------------------
// Day boundaries and usage accounting
// ---------------------------------------------------------------------------

/// Start of today and start of tomorrow as Unix seconds, in an explicit
/// time zone, with GNOME's 03:00 local day boundary (`_getStartOfTodaySecs`).
/// Times in [00:00, 03:00) count towards the previous day. Civil-day
/// arithmetic keeps DST days correct (a 23/25-hour day still starts at
/// 03:00 local).
pub fn start_of_today_in(tz: &jiff::tz::TimeZone, now_secs: i64) -> (i64, i64) {
    let now = jiff::Timestamp::from_second(now_secs).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let at3 = |day: jiff::civil::Date| {
        day.at(DAY_START_HOUR, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .map(|z| z.timestamp())
            .unwrap_or(now)
    };
    let mut day = now.to_zoned_datetime(tz.clone()).date();
    if at3(day) > now {
        day = day.yesterday().unwrap_or(day);
    }
    let today_secs = at3(day).as_second();
    let tomorrow_secs = at3(day.tomorrow().unwrap_or(day)).as_second();
    debug_assert!(today_secs <= now_secs, "start of today in the future");
    debug_assert!(
        tomorrow_secs > now_secs,
        "start of tomorrow not in the future"
    );
    (today_secs, tomorrow_secs)
}

/// Wall time (Unix seconds) for today's bedtime in `tz` (`_calculateWellbeingBedtimeSecs`
/// in `gnome-shell !4140`). Bedtimes from `00:00` to `02:59` belong to the next
/// calendar day, matching [`DAY_START_HOUR`].
pub fn bedtime_today_in(
    tz: &jiff::tz::TimeZone,
    start_of_today_secs: i64,
    hour: u8,
    minute: u8,
) -> i64 {
    let start =
        jiff::Timestamp::from_second(start_of_today_secs).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let mut day = start.to_zoned_datetime(tz.clone()).date();
    let h = i8::try_from(hour.min(23)).unwrap_or(DEFAULT_BEDTIME_HOUR as i8);
    let m = i8::try_from(minute.min(59)).unwrap_or(DEFAULT_BEDTIME_MINUTE as i8);
    if h < DAY_START_HOUR {
        day = day.tomorrow().unwrap_or(day);
    }
    day.at(h, m, 0, 0)
        .to_zoned_datetime(tz.clone())
        .map(|z| z.timestamp().as_second())
        .unwrap_or(start_of_today_secs)
}

/// Active screen seconds since `start_of_today_secs`, ported from
/// `_calculateActiveTimeTodaySecs`. An open trailing ACTIVE interval counts up
/// to `now_secs`; a first transition that ends an interval started before
/// today counts from the day boundary. Never negative.
pub fn active_time_today(
    transitions: &[Transition],
    now_secs: i64,
    start_of_today_secs: i64,
) -> i64 {
    let first = transitions
        .iter()
        .position(|t| t.wall_time_secs >= start_of_today_secs);
    let mut total = 0i64;
    let mut active_start = start_of_today_secs;
    if let Some(first) = first {
        for t in &transitions[first..] {
            if t.new_state == UserState::Active {
                active_start = t.wall_time_secs;
            } else if t.old_state == UserState::Active {
                total += (t.wall_time_secs - active_start).max(0);
            }
        }
    }
    if transitions
        .last()
        .is_some_and(|t| t.new_state == UserState::Active)
    {
        total += (now_secs - active_start).max(0);
    }
    debug_assert!(total >= 0, "active time must be non-negative");
    total.max(0)
}

/// When the daily limit was (or will be) reached, ported from
/// `_calculateWellbeingDailyLimitReachedAtSecs`. Returns 0 while the limit is
/// not reached yet today.
// Reached only through `daily_limit_time` (pending D-Bus property surface).
#[allow(dead_code)]
pub fn limit_reached_at(
    transitions: &[Transition],
    now_secs: i64,
    limit_secs: i64,
    start_of_today_secs: i64,
) -> i64 {
    let first = transitions
        .iter()
        .position(|t| t.wall_time_secs >= start_of_today_secs);
    let mut total = 0i64;
    let mut active_start = start_of_today_secs;
    if let Some(first) = first {
        for t in &transitions[first..] {
            if t.new_state == UserState::Active {
                active_start = t.wall_time_secs;
            } else if t.old_state == UserState::Active {
                total += (t.wall_time_secs - active_start).max(0);
            }
            if total >= limit_secs {
                return t.wall_time_secs - (total - limit_secs);
            }
        }
    }
    if transitions
        .last()
        .is_some_and(|t| t.new_state == UserState::Active)
    {
        total += (now_secs - active_start).max(0);
    }
    if total >= limit_secs {
        now_secs - (total - limit_secs)
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Screen-time tracker (TimeLimitsManager, wellbeing branch)
// ---------------------------------------------------------------------------

/// `TimeLimitsState`: history disabled, recording, or the daily limit hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum TimeLimitsState {
    Disabled = 0,
    Active = 1,
    LimitReached = 2,
}

/// Snapshot of `org.gnome.desktop.screen-time-limits` and
/// `org.gnome.desktop.bedtime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenTimeSettings {
    pub history_enabled: bool,
    pub daily_limit_enabled: bool,
    pub daily_limit_secs: i64,
    pub grayscale: bool,
    pub bedtime_enabled: bool,
    pub bedtime_hour: u8,
    pub bedtime_minute: u8,
}

impl Default for ScreenTimeSettings {
    fn default() -> Self {
        Self {
            history_enabled: DEFAULT_HISTORY_ENABLED,
            daily_limit_enabled: DEFAULT_DAILY_LIMIT_ENABLED,
            daily_limit_secs: DEFAULT_DAILY_LIMIT_SECONDS,
            grayscale: DEFAULT_GRAYSCALE,
            bedtime_enabled: DEFAULT_BEDTIME_ENABLED,
            bedtime_hour: DEFAULT_BEDTIME_HOUR,
            bedtime_minute: DEFAULT_BEDTIME_MINUTE,
        }
    }
}

/// What the shell must do after a [`ScreenTimeTracker::poll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenTimeEvent {
    StateChanged(TimeLimitsState),
    /// The daily limit is exactly 10 min away (GNOME's
    /// `Math.ceil(remainingSecs) === timeoutLimit`): its source schedules an
    /// update for that instant and posts nothing at any other remaining
    /// time, so a limit set at or below 10 min gets no warning.
    LimitUpcoming {
        remaining_secs: i64,
    },
    /// The bedtime schedule is the active limit and is exactly 10 min away.
    BedtimeUpcoming {
        remaining_secs: i64,
    },
    LimitReached,
    BedtimeReached,
    /// Remove the resident limit notification (GNOME destroys it when the
    /// limit is off, history is disabled, or over 10 min remain again, as
    /// after the day rolls over or the limit is raised).
    LimitNoticeCleared,
    /// Desired grayscale state; applying it needs the compositor effect hook.
    GrayscaleChanged(bool),
}

/// Which text the resident limit notification carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitNotice {
    Upcoming { bedtime: bool },
    Reached,
}

/// Outcome of one poll: shell events plus the history load/store results.
/// A corrupt history file reports [`HistoryError`] here while the tracker
/// carries on with empty history; the file on disk is left untouched.
#[derive(Debug)]
pub struct ScreenTimePoll {
    pub events: Vec<ScreenTimeEvent>,
    pub loaded: Option<Result<usize, HistoryError>>,
    pub stored: io::Result<()>,
}

/// Wall-clock jump (with no matching monotonic advance) above which a gap is
/// treated as suspend/inactive rather than an NTP-style clock step.
pub const SUSPEND_GAP_SECONDS: i64 = 120;

/// Smallest change of the wall-minus-monotonic offset treated as a clock
/// step. GNOME only re-reads the offset when the kernel reports a
/// discontinuous `CLOCK_REALTIME` change (`Shell.time_change_source_new`),
/// so poll-to-poll jitter never reaches `_adjustAllTimes` there. This tracker
/// polls, and `CLOCK_REALTIME` and `CLOCK_MONOTONIC` slew together, so a
/// precise offset only moves on a step or suspend; jitter between the two
/// back-to-back reads is microseconds. History stores whole seconds, so a
/// shift below one second is not representable anyway.
pub const CLOCK_STEP_THRESHOLD_MS: i64 = 1000;

/// One back-to-back reading of the wall and monotonic clocks, in
/// milliseconds (wall since the Unix epoch, monotonic on any steady base).
/// Sub-second precision keeps `wall - mono` stable between polls that land at
/// different points within a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockSample {
    pub wall_ms: i64,
    pub mono_ms: i64,
}

impl ClockSample {
    /// Wall time in whole Unix seconds, the history's resolution.
    pub fn wall_secs(self) -> i64 {
        self.wall_ms.div_euclid(1000)
    }

    pub(crate) fn offset_ms(self) -> i64 {
        self.wall_ms - self.mono_ms
    }
}

/// What the wall clock did between two polls, beyond keeping time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClockJump {
    None,
    /// The machine slept: the gap was not use.
    Suspend,
    /// The clock was set: earlier wall times shift by this many seconds.
    Step(i64),
}

impl ClockJump {
    /// Compare two samples and move the baseline `offset_ms`
    /// (wall-minus-monotonic) that recorded wall times agree with.
    pub(crate) fn between(last: ClockSample, now: ClockSample, offset_ms: &mut i64) -> Self {
        let wall_elapsed_ms = now.wall_ms - last.wall_ms;
        let mono_elapsed_ms = now.mono_ms - last.mono_ms;
        if wall_elapsed_ms > 0 && wall_elapsed_ms - mono_elapsed_ms > SUSPEND_GAP_SECONDS * 1000 {
            *offset_ms = now.offset_ms();
            return Self::Suspend;
        }
        let delta_ms = now.offset_ms() - *offset_ms;
        if delta_ms.abs() < CLOCK_STEP_THRESHOLD_MS {
            return Self::None;
        }
        // Round to the history's whole seconds; the sub-second remainder
        // stays pending in the baseline.
        let delta_secs = (delta_ms + 500).div_euclid(1000);
        *offset_ms += delta_secs * 1000;
        Self::Step(delta_secs)
    }
}

/// One Malcontent `GetEstimatedTimes("login-session")` result, or the latest
/// `EstimatedTimesChanged` update. `limit_at_secs` is the estimated wall-clock
/// deadline; `timerd_available` distinguishes a missing service from no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MalcontentTimerSnapshot {
    pub timerd_available: bool,
    pub session_limits_enabled: bool,
    pub limit_at_secs: Option<i64>,
}

/// What the shell knows before any Malcontent feed has reported: no timerd,
/// but also no session limits that would need it.
const NO_MALCONTENT_FEED: MalcontentTimerSnapshot = MalcontentTimerSnapshot {
    timerd_available: false,
    session_limits_enabled: false,
    limit_at_secs: None,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentalLimitState {
    Disabled,
    Active,
    ParentalLimitReached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentalLimitEvent {
    Warning { remaining_secs: i64 },
    ParentalLimitReached,
    NoticeCleared,
}

/// The parental notice the last [`ParentalLimitSource::poll`] left on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParentalNotice {
    Warning,
    Reached,
    /// A reached notice whose lock has since been released. A new lock is
    /// announced again rather than taken for the one already on screen.
    Released,
}

/// Pure state for Malcontent's `login-session` estimate. The GTK shell feeds
/// it from `malcontent.rs`; this model knows neither D-Bus nor the
/// authentication paths.
#[derive(Debug)]
pub struct ParentalLimitSource {
    snapshot: MalcontentTimerSnapshot,
    state: ParentalLimitState,
    notice: Option<ParentalNotice>,
    fallback_logged: bool,
}

impl ParentalLimitSource {
    pub fn new(snapshot: MalcontentTimerSnapshot) -> Self {
        let mut source = Self {
            snapshot,
            state: Self::unlocked_state(snapshot),
            notice: None,
            fallback_logged: false,
        };
        source.log_fallback();
        source
    }

    pub fn state(&self) -> ParentalLimitState {
        self.state
    }

    /// False while the parental limit is hard-locked: from reaching the
    /// deadline until timerd reports an extended deadline, no limit, or
    /// limits disabled. Losing timerd keeps the lock. The compositor
    /// enforces it, from the [`verdict`](Self::verdict) it is sent.
    pub fn unlock_allowed(&self) -> bool {
        self.state != ParentalLimitState::ParentalLimitReached
    }

    /// Whether the compositor must refuse to unlock: `Some(true)` while the
    /// limit is reached, `Some(false)` when the feed says it is not. `None`
    /// is no answer: a shell that has just started, or that has no timerd to
    /// ask, must not clear what an earlier one told the compositor.
    pub fn verdict(&self) -> Option<bool> {
        if self.unlock_allowed() {
            self.snapshot.timerd_available.then_some(false)
        } else {
            Some(true)
        }
    }

    fn next_wakeup_delay(&self, now_secs: i64) -> Option<Duration> {
        if self.state != ParentalLimitState::Active {
            return None;
        }
        let limit_at_secs = self.snapshot.limit_at_secs?;
        let target_secs = if self.notice == Some(ParentalNotice::Warning) {
            limit_at_secs
        } else {
            limit_at_secs.saturating_sub(PARENTAL_LIMIT_WARNING_SECONDS)
        };
        Some(Duration::from_secs(
            target_secs.saturating_sub(now_secs).max(0) as u64,
        ))
    }

    /// Evaluate the latest estimate and report how the notice on screen has
    /// to change, if at all. The warning is emitted once when polling reaches
    /// or crosses 60 seconds remaining, provided the deadline has not passed,
    /// and again only after it was cleared or the limit was reached. The
    /// reached event fires once for each time the limit is entered.
    pub fn poll(&mut self, now_secs: i64) -> Vec<ParentalLimitEvent> {
        self.enter_passed_limit(now_secs);
        let remaining_secs = self
            .snapshot
            .limit_at_secs
            .map(|limit_at_secs| limit_at_secs.saturating_sub(now_secs));
        let (notice, event) = match (self.state, remaining_secs) {
            (ParentalLimitState::ParentalLimitReached, _) => (
                Some(ParentalNotice::Reached),
                ParentalLimitEvent::ParentalLimitReached,
            ),
            (ParentalLimitState::Active, Some(remaining_secs))
                if remaining_secs <= PARENTAL_LIMIT_WARNING_SECONDS =>
            {
                (
                    Some(ParentalNotice::Warning),
                    ParentalLimitEvent::Warning { remaining_secs },
                )
            }
            _ => (None, ParentalLimitEvent::NoticeCleared),
        };
        if notice == self.notice {
            return Vec::new();
        }
        self.notice = notice;
        vec![event]
    }

    /// Apply a fresh `EstimatedTimesChanged` payload.
    ///
    /// A deadline that passed before this update is reached first, even if no
    /// [`poll`](Self::poll) saw it. Only an available timerd then releases the
    /// limit: to `Disabled` when session limits are off, or to `Active` when
    /// there is no limit or the deadline is in the future and later than the
    /// one that locked. A missing timerd keeps the lock whatever else the
    /// snapshot says, so a service crash cannot bypass it.
    pub fn estimated_times_changed(&mut self, snapshot: MalcontentTimerSnapshot, now_secs: i64) {
        self.enter_passed_limit(now_secs);
        let locked_limit = self.snapshot.limit_at_secs;
        self.snapshot = snapshot;
        self.log_fallback();
        if self.state == ParentalLimitState::ParentalLimitReached {
            let extended = snapshot
                .limit_at_secs
                .is_none_or(|new_limit| new_limit > now_secs && Some(new_limit) > locked_limit);
            let released =
                snapshot.timerd_available && (!snapshot.session_limits_enabled || extended);
            if !released {
                // A later extension is compared with the deadline that
                // locked, not with the estimate refused here.
                self.snapshot.limit_at_secs = locked_limit;
                return;
            }
            if self.notice == Some(ParentalNotice::Reached) {
                self.notice = Some(ParentalNotice::Released);
            }
        }
        self.state = Self::unlocked_state(snapshot);
    }

    fn unlocked_state(snapshot: MalcontentTimerSnapshot) -> ParentalLimitState {
        if snapshot.timerd_available && snapshot.session_limits_enabled {
            ParentalLimitState::Active
        } else {
            ParentalLimitState::Disabled
        }
    }

    fn enter_passed_limit(&mut self, now_secs: i64) {
        if self.state == ParentalLimitState::Active
            && self
                .snapshot
                .limit_at_secs
                .is_some_and(|limit_at_secs| now_secs >= limit_at_secs)
        {
            self.state = ParentalLimitState::ParentalLimitReached;
        }
    }

    /// Log a timerd that is missing while session limits need it, once per
    /// loss. Limits that are simply off are not a fault.
    fn log_fallback(&mut self) {
        if self.snapshot.timerd_available {
            self.fallback_logged = false;
        } else if self.snapshot.session_limits_enabled && !self.fallback_logged {
            eprintln!(
                "tuna-shell-gtk: wellbeing: malcontent-timerd is unavailable while session limits are enabled; keeping a reached parental limit, otherwise using wellbeing limits only"
            );
            self.fallback_logged = true;
        }
    }

    #[cfg(test)]
    fn fallback_logged(&self) -> bool {
        self.fallback_logged
    }
}

/// The delay to the next screen tick. A verdict the compositor has not
/// confirmed (`verdict_applied` false) is checked again after a second: until
/// then the limit is not enforced, or its release not known.
fn parental_screen_tick_delay(
    now: Duration,
    tracker_delay: Duration,
    parental: &ParentalLimitSource,
    verdict_applied: bool,
) -> Duration {
    let parental_delay = parental.next_wakeup_delay(now.as_secs() as i64);
    let mut whole = parental_delay.map_or(tracker_delay, |delay| delay.min(tracker_delay));
    if !verdict_applied {
        whole = whole.min(Duration::from_secs(1));
    }
    // Both sources use whole wall seconds. Land 50 ms into the target second
    // so the poll sees the warning/deadline instead of waking just before it.
    let into_second = Duration::from_nanos(u64::from(now.subsec_nanos()));
    (whole + Duration::from_millis(50)).saturating_sub(into_second)
}

/// Screen-time recording, daily limits and bedtime schedules. Poll with a
/// [`ClockSample`] and whether the user is currently active.
/// The separate [`ParentalLimitSource`] evaluates Malcontent session limits.
#[derive(Debug)]
pub struct ScreenTimeTracker {
    settings: ScreenTimeSettings,
    store: HistoryStore,
    tz: jiff::tz::TimeZone,
    user_state: UserState,
    state: TimeLimitsState,
    last_state_change: i64,
    /// Wall-minus-monotonic offset (ms) the stored wall times agree with.
    clock_offset_ms: i64,
    last_poll: Option<ClockSample>,
    /// The resident limit notification, while it lives
    /// (`TimeLimitsNotificationSource._notification`).
    limit_notice: Option<LimitNotice>,
    grayscale_on: bool,
    started: bool,
}

impl ScreenTimeTracker {
    pub fn new(settings: ScreenTimeSettings, store: HistoryStore) -> Self {
        Self {
            settings,
            store,
            tz: jiff::tz::TimeZone::system(),
            user_state: UserState::Active,
            state: TimeLimitsState::Disabled,
            last_state_change: 0,
            clock_offset_ms: 0,
            last_poll: None,
            limit_notice: None,
            grayscale_on: false,
            started: false,
        }
    }

    #[cfg(test)]
    pub fn with_timezone(mut self, tz: jiff::tz::TimeZone) -> Self {
        self.tz = tz;
        self
    }

    fn bedtime_at(&self, start_today_secs: i64) -> i64 {
        bedtime_today_in(
            &self.tz,
            start_today_secs,
            self.settings.bedtime_hour,
            self.settings.bedtime_minute,
        )
    }

    // Inspection API for tests and pending status surfaces.
    #[allow(dead_code)]
    pub fn state(&self) -> TimeLimitsState {
        self.state
    }

    // Inspection API for tests and pending status surfaces.
    #[allow(dead_code)]
    pub fn user_state(&self) -> UserState {
        self.user_state
    }

    // Inspection API for tests and pending status surfaces.
    #[allow(dead_code)]
    pub fn settings(&self) -> ScreenTimeSettings {
        self.settings
    }

    pub fn set_settings(&mut self, settings: ScreenTimeSettings) {
        self.settings = settings;
    }

    // Inspection API for tests and pending status surfaces.
    #[allow(dead_code)]
    pub fn store(&self) -> &HistoryStore {
        &self.store
    }

    /// Whether a wellbeing daily or bedtime limit is enabled (`dailyLimitEnabled`).
    #[cfg(test)]
    pub fn daily_limit_enabled(&self) -> bool {
        self.settings.daily_limit_enabled || self.settings.bedtime_enabled
    }

    /// Mirror of GNOME's `dailyLimitTime` (`gnome-shell !4140`): earliest of the
    /// daily usage limit (when active) and the bedtime wall-clock deadline, or 0
    /// when disabled/unscheduled.
    #[allow(dead_code)]
    pub fn daily_limit_time(&self, now_secs: i64) -> i64 {
        match self.state {
            TimeLimitsState::Disabled => 0,
            TimeLimitsState::Active => {
                if !self.settings.daily_limit_enabled && !self.settings.bedtime_enabled {
                    return 0;
                }
                let (start_today, _) = start_of_today_in(&self.tz, now_secs);
                let mut earliest: Option<i64> = None;
                if self.settings.daily_limit_enabled && self.user_state == UserState::Active {
                    let active = active_time_today(self.store.transitions(), now_secs, start_today);
                    let t = now_secs + (self.settings.daily_limit_secs - active).max(0);
                    earliest = Some(t);
                }
                if self.settings.bedtime_enabled {
                    let bedtime = self.bedtime_at(start_today);
                    earliest = Some(earliest.map_or(bedtime, |e| e.min(bedtime)));
                }
                earliest.unwrap_or(0)
            }
            TimeLimitsState::LimitReached => {
                let (start_today, _) = start_of_today_in(&self.tz, now_secs);
                let mut earliest: Option<i64> = None;
                if self.settings.daily_limit_enabled {
                    let reached = limit_reached_at(
                        self.store.transitions(),
                        now_secs,
                        self.settings.daily_limit_secs,
                        start_today,
                    );
                    if reached > 0 {
                        earliest = Some(reached);
                    }
                }
                if self.settings.bedtime_enabled {
                    let bedtime = self.bedtime_at(start_today);
                    if now_secs >= bedtime {
                        earliest = Some(earliest.map_or(bedtime, |e| e.min(bedtime)));
                    }
                }
                earliest.unwrap_or(0)
            }
        }
    }

    /// Whether the current active or reached wellbeing limit is the bedtime
    /// schedule (`bedtimeLimitActive` in `gnome-shell !4140`).
    pub fn bedtime_limit_active(&self, now_secs: i64) -> bool {
        if !self.settings.bedtime_enabled || self.state == TimeLimitsState::Disabled {
            return false;
        }
        let (start_today, _) = start_of_today_in(&self.tz, now_secs);
        self.daily_limit_time(now_secs) == self.bedtime_at(start_today)
    }

    /// One poll step. `active` is the compositor-idle verdict (idle time below
    /// the session `idle-delay`).
    pub fn poll(&mut self, now: ClockSample, active: bool) -> ScreenTimePoll {
        let now_wall = now.wall_secs();
        let mut events = Vec::new();
        let mut loaded = None;

        if !self.settings.history_enabled {
            if self.state != TimeLimitsState::Disabled {
                self.state = TimeLimitsState::Disabled;
                events.push(ScreenTimeEvent::StateChanged(TimeLimitsState::Disabled));
            }
            if self.grayscale_on {
                self.grayscale_on = false;
                events.push(ScreenTimeEvent::GrayscaleChanged(false));
            }
            // `TimeLimitsState.DISABLED` destroys the notification source.
            self.clear_limit_notice(&mut events);
            let stored = self.store.delete();
            self.started = false;
            self.last_poll = None;
            return ScreenTimePoll {
                events,
                loaded,
                stored,
            };
        }

        if !self.started {
            self.started = true;
            self.user_state = UserState::Active;
            self.state = TimeLimitsState::Active;
            loaded = Some(self.store.load(now_wall));
            let needs_startup_edge = self
                .store
                .transitions()
                .last()
                .is_none_or(|t| t.new_state != UserState::Active);
            if needs_startup_edge {
                self.push_clamped(UserState::Inactive, UserState::Active, now_wall);
            }
            self.clock_offset_ms = now.offset_ms();
            self.last_poll = Some(now);
            events.push(ScreenTimeEvent::StateChanged(TimeLimitsState::Active));
            let stored = self.store.store(now_wall);
            self.update_limit_state(now_wall, &mut events);
            self.update_grayscale(&mut events);
            return ScreenTimePoll {
                events,
                loaded,
                stored,
            };
        }

        // Suspend gap vs. clock step, from the wall/monotonic comparison.
        let mut dirty = false;
        if let Some(last) = self.last_poll {
            match ClockJump::between(last, now, &mut self.clock_offset_ms) {
                ClockJump::None => {}
                // Suspend (or hibernate): the gap counts as inactive,
                // backdated to the last poll, as PreparingForSleep does.
                ClockJump::Suspend => {
                    if self.user_state == UserState::Active {
                        self.push_clamped(UserState::Active, UserState::Inactive, last.wall_secs());
                        self.user_state = UserState::Inactive;
                        dirty = true;
                    }
                }
                ClockJump::Step(delta_secs) => {
                    self.adjust_all_times(delta_secs);
                    dirty = true;
                }
            }
        }
        self.last_poll = Some(now);

        let new_state = if active {
            UserState::Active
        } else {
            UserState::Inactive
        };
        if new_state != self.user_state {
            self.push_clamped(self.user_state, new_state, now_wall);
            self.user_state = new_state;
            dirty = true;
        }

        let stored = if dirty {
            self.store.store(now_wall)
        } else {
            Ok(())
        };
        self.update_limit_state(now_wall, &mut events);
        self.update_grayscale(&mut events);
        ScreenTimePoll {
            events,
            loaded,
            stored,
        }
    }

    #[cfg(not(test))]
    fn resync_clock_baseline(&mut self, sample: ClockSample) {
        if self.started {
            self.clock_offset_ms = sample.offset_ms();
            self.last_poll = Some(sample);
        }
    }

    /// Background samples stay at most 30 seconds apart, while limit,
    /// upcoming-warning and local-day boundaries get their own earlier wake.
    /// GNOME 51 schedules the remaining active-time limit explicitly in
    /// TimeLimitsManager._updateState; a fixed history poll misses short limits.
    fn next_check_delay(&self, now_wall: i64) -> Duration {
        let mut seconds = SCREEN_TIME_POLL.as_secs();
        if !self.settings.history_enabled {
            return SCREEN_TIME_POLL;
        }
        let (today, tomorrow) = start_of_today_in(&self.tz, now_wall);
        seconds = seconds.min(tomorrow.saturating_sub(now_wall).max(1) as u64);
        if self.state == TimeLimitsState::Active {
            let mut schedule_remaining = |remaining: i64| {
                seconds = seconds.min(remaining.max(1) as u64);
                let warning_in = remaining.saturating_sub(LIMIT_UPCOMING_NOTIFICATION_SECONDS);
                if warning_in > 0 {
                    seconds = seconds.min(warning_in as u64);
                }
            };
            if self.settings.daily_limit_enabled && self.user_state == UserState::Active {
                let used = active_time_today(self.store.transitions(), now_wall, today);
                let remaining = self.settings.daily_limit_secs.saturating_sub(used);
                schedule_remaining(remaining);
            }
            if self.settings.bedtime_enabled {
                let remaining = self.bedtime_at(today).saturating_sub(now_wall);
                schedule_remaining(remaining);
            }
        }
        Duration::from_secs(seconds.max(1))
    }

    /// Record the shutdown edge and flush, as `_stopStateMachine` does. The
    /// shell calls this on session exit while history is still enabled.
    pub fn shutdown(&mut self, now_wall: i64) -> io::Result<()> {
        if self.started && self.settings.history_enabled {
            if self.user_state != UserState::Inactive {
                self.push_clamped(UserState::Active, UserState::Inactive, now_wall);
                self.user_state = UserState::Inactive;
            }
            self.store.store(now_wall)?;
        }
        self.started = false;
        Ok(())
    }

    /// Push a transition, clamped to keep wall times non-decreasing so the
    /// file stays valid when the clock stepped backwards while offline.
    fn push_clamped(&mut self, old: UserState, new: UserState, wall: i64) {
        let wall = self
            .store
            .transitions()
            .last()
            .map(|t| wall.max(t.wall_time_secs))
            .unwrap_or(wall);
        self.store.push(Transition {
            old_state: old,
            new_state: new,
            wall_time_secs: wall,
        });
    }

    /// Shift every stored wall time after a clock step (`_adjustAllTimes`).
    fn adjust_all_times(&mut self, delta: i64) {
        for t in self.store.transitions.iter_mut() {
            t.wall_time_secs += delta;
        }
        if self.last_state_change != 0 {
            self.last_state_change += delta;
        }
    }

    /// GNOME `_updateState`, wellbeing branch (`gnome-shell !4140`, no parental
    /// controls).
    fn update_limit_state(&mut self, now_wall: i64, events: &mut Vec<ScreenTimeEvent>) {
        let (start_today, _) = start_of_today_in(&self.tz, now_wall);
        let active_today = active_time_today(self.store.transitions(), now_wall, start_today);
        let daily_reached =
            self.settings.daily_limit_enabled && active_today >= self.settings.daily_limit_secs;
        let bedtime_reached =
            self.settings.bedtime_enabled && now_wall >= self.bedtime_at(start_today);
        let new_state = if daily_reached || bedtime_reached {
            TimeLimitsState::LimitReached
        } else {
            TimeLimitsState::Active
        };
        if new_state != self.state {
            self.state = new_state;
            self.last_state_change = now_wall;
            events.push(ScreenTimeEvent::StateChanged(new_state));
            if new_state == TimeLimitsState::LimitReached {
                let bedtime = self.bedtime_limit_active(now_wall);
                self.limit_notice = Some(LimitNotice::Reached);
                events.push(if bedtime {
                    ScreenTimeEvent::BedtimeReached
                } else {
                    ScreenTimeEvent::LimitReached
                });
            }
        }
        self.update_limit_notice(now_wall, events);
    }

    /// `TimeLimitsNotificationSource._updateState`, `ACTIVE` branch (the
    /// `LIMIT_REACHED` branch is the transition handled above). Bedtime is a
    /// wall-clock deadline and applies regardless of user activity state.
    fn update_limit_notice(&mut self, now_wall: i64, events: &mut Vec<ScreenTimeEvent>) {
        if self.state != TimeLimitsState::Active {
            return;
        }
        if !self.settings.daily_limit_enabled && !self.settings.bedtime_enabled {
            self.clear_limit_notice(events);
            return;
        }
        let limit_time = self.daily_limit_time(now_wall);
        if limit_time == 0 {
            return;
        }
        let remaining = limit_time - now_wall;
        if remaining > LIMIT_UPCOMING_NOTIFICATION_SECONDS {
            self.clear_limit_notice(events);
        } else if remaining == LIMIT_UPCOMING_NOTIFICATION_SECONDS {
            let bedtime = self.bedtime_limit_active(now_wall);
            if self.limit_notice != Some(LimitNotice::Upcoming { bedtime }) {
                self.limit_notice = Some(LimitNotice::Upcoming { bedtime });
                events.push(if bedtime {
                    ScreenTimeEvent::BedtimeUpcoming {
                        remaining_secs: remaining,
                    }
                } else {
                    ScreenTimeEvent::LimitUpcoming {
                        remaining_secs: remaining,
                    }
                });
            }
        }
    }

    fn clear_limit_notice(&mut self, events: &mut Vec<ScreenTimeEvent>) {
        if self.limit_notice.take().is_some() {
            events.push(ScreenTimeEvent::LimitNoticeCleared);
        }
    }

    fn update_grayscale(&mut self, events: &mut Vec<ScreenTimeEvent>) {
        let want = self.state == TimeLimitsState::LimitReached && self.settings.grayscale;
        if want != self.grayscale_on {
            self.grayscale_on = want;
            events.push(ScreenTimeEvent::GrayscaleChanged(want));
        }
    }
}

// ---------------------------------------------------------------------------
// Break reminders (BreakManager)
// ---------------------------------------------------------------------------

/// A break type with its own child schema (`SUPPORTED_BREAK_TYPES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BreakType {
    Eyesight,
    Movement,
}

impl BreakType {
    // Inspection API for tests; identifies breaks in selection round-trips.
    #[allow(dead_code)]
    pub fn id(self) -> &'static str {
        match self {
            Self::Eyesight => "eyesight",
            Self::Movement => "movement",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "eyesight" => Some(Self::Eyesight),
            "movement" => Some(Self::Movement),
            _ => None,
        }
    }

    pub fn schema_id(self) -> &'static str {
        match self {
            Self::Eyesight => BREAK_EYESIGHT_SCHEMA,
            Self::Movement => BREAK_MOVEMENT_SCHEMA,
        }
    }

    /// Schema defaults at the 51.0 tag.
    pub fn defaults(self) -> BreakTypeSettings {
        match self {
            Self::Eyesight => BreakTypeSettings {
                interval_secs: 1200,
                duration_secs: 20,
                delay_secs: 180,
                fade_screen: true,
                lock_screen: false,
                play_sound: true,
                notify: true,
                notify_upcoming: false,
                notify_overdue: true,
                countdown: false,
            },
            Self::Movement => BreakTypeSettings {
                interval_secs: 1800,
                duration_secs: 300,
                delay_secs: 180,
                fade_screen: true,
                lock_screen: false,
                play_sound: true,
                notify: true,
                notify_upcoming: true,
                notify_overdue: true,
                countdown: false,
            },
        }
    }
}

/// Snapshot of one `org.gnome.desktop.break-reminders.*` child schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakTypeSettings {
    pub interval_secs: i64,
    pub duration_secs: i64,
    pub delay_secs: i64,
    pub fade_screen: bool,
    pub lock_screen: bool,
    pub play_sound: bool,
    pub notify: bool,
    pub notify_upcoming: bool,
    pub notify_overdue: bool,
    pub countdown: bool,
}

impl Default for BreakTypeSettings {
    fn default() -> Self {
        BreakType::Eyesight.defaults()
    }
}

/// `BreakState`, exposed over D-Bus by gnome-shell, so values are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum BreakState {
    #[default]
    Disabled = 0,
    Active = 1,
    Idle = 2,
    InBreak = 3,
    BreakDue = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum IdlePhase {
    #[default]
    Active,
    Idle,
}

/// Manager signals (`break-due`, `break-finished`); `take-break` is raised by
/// [`BreakService::take_break`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakSignal {
    Due,
    Finished,
}

/// Break scheduling state machine. Poll with wall time and the compositor
/// idle time in seconds; idle edges at [`MIN_BREAK_LENGTH_SECONDS`] emulate
/// GNOME's idle watch. Settings changes arrive via [`BreakManager::set_selected`]
/// and [`BreakManager::set_break_settings`], then take effect on the next poll.
#[derive(Debug, Default)]
pub struct BreakManager {
    configs: BTreeMap<BreakType, BreakTypeSettings>,
    last_end: BTreeMap<BreakType, i64>,
    state: BreakState,
    current_break: Option<BreakType>,
    current_start: i64,
    idle_phase: IdlePhase,
    idle_start: i64,
}

impl BreakManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> BreakState {
        self.state
    }

    pub fn current_break_type(&self) -> Option<BreakType> {
        self.current_break
    }

    /// Start of the in-progress break, or 0 unless [`BreakState::InBreak`].
    pub fn current_break_start_time(&self) -> i64 {
        if self.state == BreakState::InBreak {
            self.current_start
        } else {
            0
        }
    }

    /// End of the most recent break, or 0 while a break is in progress.
    // No D-Bus property surface reads this yet; exercised by tests.
    #[allow(dead_code)]
    pub fn last_break_end_time(&self) -> i64 {
        if self.state == BreakState::InBreak {
            return 0;
        }
        self.last_end.values().copied().max().unwrap_or(0).max(0)
    }

    pub fn next_break_due_time(&self, now: i64) -> i64 {
        self.get_next_break_due(now).1
    }

    // Inspection API for tests.
    #[allow(dead_code)]
    pub fn config(&self, break_type: BreakType) -> Option<BreakTypeSettings> {
        self.configs.get(&break_type).copied()
    }

    pub fn should_notify(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.notify)
    }

    pub fn should_notify_upcoming(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.notify_upcoming)
    }

    pub fn should_notify_overdue(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.notify_overdue)
    }

    pub fn should_countdown(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.countdown)
    }

    pub fn should_play_sound(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.play_sound)
    }

    pub fn should_fade_screen(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.fade_screen)
    }

    pub fn should_lock_screen(&self, t: BreakType) -> bool {
        self.configs.get(&t).is_some_and(|c| c.lock_screen)
    }

    pub fn duration_for(&self, t: BreakType) -> i64 {
        self.configs.get(&t).map(|c| c.duration_secs).unwrap_or(0)
    }

    /// Apply the `selected-breaks` list (`_updateSettings`). Newly enabled
    /// types start their interval at `now`; an empty list stops the machine.
    pub fn set_selected(&mut self, selected: &[(BreakType, BreakTypeSettings)], now: i64) {
        if selected.is_empty() {
            *self = Self::new();
            return;
        }
        let mut next_configs = BTreeMap::new();
        let mut next_last_end = BTreeMap::new();
        for (break_type, settings) in selected {
            next_configs.insert(*break_type, *settings);
            let last = self.last_end.get(break_type).copied().unwrap_or(now);
            next_last_end.insert(*break_type, last);
        }
        self.configs = next_configs;
        self.last_end = next_last_end;
        if self.state == BreakState::Disabled {
            self.state = BreakState::Active;
            self.current_break = None;
            self.current_start = 0;
            self.idle_phase = IdlePhase::Active;
            self.idle_start = 0;
        }
    }

    /// Live-update one break type's settings (the `changed` handler path).
    pub fn set_break_settings(&mut self, break_type: BreakType, settings: BreakTypeSettings) {
        if self.configs.contains_key(&break_type) {
            self.configs.insert(break_type, settings);
        }
    }

    /// One poll step: `idle_secs` is the compositor idle time. Returns manager
    /// signals; UI effects are derived by [`BreakDispatcher::update`].
    pub fn poll(&mut self, now: i64, idle_secs: i64) -> Vec<BreakSignal> {
        if self.state == BreakState::Disabled {
            return Vec::new();
        }
        if self.idle_phase == IdlePhase::Active && idle_secs >= MIN_BREAK_LENGTH_SECONDS {
            self.idle_phase = IdlePhase::Idle;
            self.idle_start = now - MIN_BREAK_LENGTH_SECONDS;
        } else if self.idle_phase == IdlePhase::Idle && idle_secs < MIN_BREAK_LENGTH_SECONDS {
            self.idle_phase = IdlePhase::Active;
        }
        self.update(now)
    }

    /// Port of `_updateState` (timers replaced by polling).
    fn update(&mut self, now: i64) -> Vec<BreakSignal> {
        let mut signals = Vec::new();
        let idle_secs = now - self.idle_start;
        if self.idle_phase == IdlePhase::Idle {
            let (due, next_due) = self.get_next_break_due(now);
            let mut in_break = false;
            let mut start = 0;
            if due.is_some() && next_due <= now {
                let duration = due.map(|t| self.duration_for(t)).unwrap_or(0);
                if next_due + duration <= now {
                    if self.state == BreakState::InBreak {
                        signals.push(BreakSignal::Finished);
                    }
                } else {
                    in_break = true;
                    start = next_due;
                }
            }
            let new_state = if in_break {
                BreakState::InBreak
            } else {
                BreakState::Idle
            };
            if self.state != new_state {
                self.state = new_state;
                self.current_break = due;
                self.current_start = start;
            }
        } else {
            if self.idle_start > 0 {
                // Idle long enough to have taken a break counts as taking it.
                for (break_type, cfg) in &self.configs {
                    if idle_secs >= cfg.duration_secs {
                        self.last_end.insert(*break_type, now);
                    }
                }
            }
            self.idle_start = 0;
            let (due, next_due) = self.get_next_break_due(now);
            let is_due = due.is_some() && next_due <= now;
            if is_due {
                if self.state == BreakState::Active {
                    self.state = BreakState::BreakDue;
                    self.current_break = due;
                    self.current_start = next_due;
                    signals.push(BreakSignal::Due);
                }
            } else if self.state != BreakState::Active {
                self.state = BreakState::Active;
                self.current_break = None;
                self.current_start = 0;
            }
        }
        signals
    }

    /// Port of `getNextBreakDue`: the due (or next-due) break type and its due
    /// time. Among simultaneously due types the longest break wins; otherwise
    /// the earliest due time wins. Zero with `None` when nothing is enabled.
    pub fn get_next_break_due(&self, from: i64) -> (Option<BreakType>, i64) {
        let mut max_duration = 0i64;
        let mut winner: Option<BreakType> = None;
        let mut next_due = 0i64;
        for (break_type, cfg) in &self.configs {
            let last = self.last_end.get(break_type).copied().unwrap_or(from);
            let due_at = last + cfg.interval_secs;
            if due_at <= from {
                if max_duration == 0 || cfg.duration_secs > max_duration {
                    max_duration = cfg.duration_secs;
                    winner = Some(*break_type);
                }
                next_due = due_at;
            } else if next_due == 0 || next_due > due_at {
                next_due = due_at;
                winner = Some(*break_type);
            }
        }
        (winner, next_due)
    }

    /// Delay every currently due break by its `delay-seconds`.
    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn delay_break(&mut self, now: i64) {
        if self.state == BreakState::Disabled {
            return;
        }
        for (break_type, cfg) in &self.configs {
            let last = self.last_end.get(break_type).copied().unwrap_or(now);
            if last + cfg.interval_secs <= now {
                self.last_end.insert(*break_type, last + cfg.delay_secs);
            }
        }
        let _ = self.update(now);
    }

    /// Skip every currently due break (their intervals restart at `now`).
    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn skip_break(&mut self, now: i64) {
        if self.state == BreakState::Disabled {
            return;
        }
        for (break_type, cfg) in &self.configs {
            let last = self.last_end.get(break_type).copied().unwrap_or(now);
            if last + cfg.interval_secs <= now {
                self.last_end.insert(*break_type, now);
            }
        }
        let _ = self.update(now);
    }
}

// ---------------------------------------------------------------------------
// Break dispatcher (BreakDispatcher + BreakNotificationSource)
// ---------------------------------------------------------------------------

/// A resident wellbeing notification. Titles and bodies are GNOME 51's exact
/// strings; `urgent` is HIGH when the break type's `notify` toggle is on and
/// LOW (tray only) otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub urgent: bool,
    pub allow_delay: bool,
    pub allow_skip: bool,
    pub allow_take: bool,
}

/// What the shell must do after a [`BreakService::poll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakUiEvent {
    StateChanged(BreakState),
    /// Show the single resident break notification, updating it in place.
    Notify(Notice),
    /// Remove it (GNOME's `destroy(SOURCE_CLOSED)`: break complete, break
    /// over, or reminders disabled).
    DismissNotice,
    /// Show the prominent "Break in N seconds" countdown until due.
    StartCountdown {
        break_type: BreakType,
        due_in_secs: i64,
    },
    StopCountdown,
    /// Desired fade-screen state; applying it needs the compositor hook.
    FadeScreen(bool),
    LockScreen,
    /// The break-complete sound (`complete.oga` in GNOME).
    PlayCompleteSound,
}

/// Format a span as "(text, plural value)", ported from `_formatTimeSpan`
/// with integer floors (see the module docs for the deliberate plural
/// deviation from GNOME's float counts).
pub fn format_time_span(secs: i64) -> (String, i64) {
    let secs = secs.max(0);
    if secs < 60 {
        (plural(secs, "second"), secs)
    } else if secs < 3600 {
        let m = secs / 60;
        (plural(m, "minute"), m)
    } else if secs < 86400 {
        let h = secs / 3600;
        (plural(h, "hour"), h)
    } else {
        let d = secs / 86400;
        (plural(d, "day"), d)
    }
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 {
        format!("{n} {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// "Screen Time Limit in 10 Minutes" / "Your screen time limit is approaching".
pub fn limit_upcoming_notice() -> Notice {
    let minutes = LIMIT_UPCOMING_NOTIFICATION_SECONDS / 60;
    Notice {
        title: format!("Screen Time Limit in {}", plural(minutes, "Minute")),
        body: "Your screen time limit is approaching".into(),
        urgent: true,
        allow_delay: false,
        allow_skip: false,
        allow_take: false,
    }
}

/// "Screen Time Limit Reached" / "It's time to stop using the device".
pub fn limit_reached_notice() -> Notice {
    Notice {
        title: "Screen Time Limit Reached".into(),
        body: "It's time to stop using the device".into(),
        urgent: true,
        allow_delay: false,
        allow_skip: false,
        allow_take: false,
    }
}

/// "Bedtime in 10 Minutes" / "Your bedtime is approaching" (`gnome-shell !4140`).
pub fn bedtime_upcoming_notice() -> Notice {
    let minutes = LIMIT_UPCOMING_NOTIFICATION_SECONDS / 60;
    Notice {
        title: format!("Bedtime in {}", plural(minutes, "Minute")),
        body: "Your bedtime is approaching".into(),
        urgent: true,
        allow_delay: false,
        allow_skip: false,
        allow_take: false,
    }
}

/// "Time for bed" / "It's time to stop using the device" (`gnome-shell !4140`).
pub fn bedtime_reached_notice() -> Notice {
    Notice {
        title: "Time for bed".into(),
        body: "It's time to stop using the device".into(),
        urgent: true,
        allow_delay: false,
        allow_skip: false,
        allow_take: false,
    }
}

fn break_notice(
    title: &str,
    body: String,
    urgent: bool,
    allow_delay: bool,
    allow_skip: bool,
    allow_take: bool,
) -> Notice {
    Notice {
        title: title.into(),
        body,
        urgent,
        allow_delay,
        allow_skip,
        allow_take,
    }
}

/// Upcoming-break notice ("Movement/Eyesight Break Soon").
pub fn upcoming_notice(break_type: BreakType, remaining_secs: i64, urgent: bool) -> Notice {
    let (span, _) = format_time_span(remaining_secs);
    let title = match break_type {
        BreakType::Movement => "Movement Break Soon",
        BreakType::Eyesight => "Eyesight Break Soon",
    };
    break_notice(
        title,
        format!("It will be time for a break in {span}"),
        urgent,
        true,
        true,
        false,
    )
}

/// Due-break notice ("Time for a Movement/an Eyesight Break").
pub fn due_notice(break_type: BreakType, duration_secs: i64, urgent: bool) -> Notice {
    let (span, _) = format_time_span(duration_secs);
    let (title, body) = match break_type {
        BreakType::Movement => (
            "Time for a Movement Break",
            format!("Take a break from the device and move around for {span}"),
        ),
        BreakType::Eyesight => (
            "Time for an Eyesight Break",
            format!(
                "Take a break from the screen. Look at least 6 meters away for at least {span}"
            ),
        ),
    };
    break_notice(title, body, urgent, true, false, true)
}

/// Overdue-break notice ("Break Overdue").
pub fn overdue_notice(due_ago_secs: i64, urgent: bool) -> Notice {
    let (span, _) = format_time_span(due_ago_secs);
    break_notice(
        "Break Overdue",
        format!("You were due to take a break {span} ago"),
        urgent,
        true,
        false,
        true,
    )
}

/// In-progress notice ("Movement/Eyesight Break in Progress").
pub fn in_progress_notice(break_type: BreakType, remaining_secs: i64, urgent: bool) -> Notice {
    let (span, _) = format_time_span(remaining_secs);
    let (title, body) = match break_type {
        BreakType::Movement => (
            "Movement Break in Progress",
            format!("Continue moving around for {span}"),
        ),
        BreakType::Eyesight => (
            "Eyesight Break in Progress",
            format!("Continue looking away for {span}"),
        ),
    };
    break_notice(title, body, urgent, false, false, false)
}

/// Interrupted-break notice ("Break Interrupted").
pub fn interrupted_notice(remaining_secs: i64, urgent: bool) -> Notice {
    let (span, value) = format_time_span(remaining_secs);
    let body = if value == 1 {
        format!("There is {span} remaining in your break")
    } else {
        format!("There are {span} remaining in your break")
    };
    break_notice("Break Interrupted", body, urgent, false, false, false)
}

/// Countdown label ("Break in N second(s)").
pub fn countdown_text(due_in_secs: i64) -> String {
    format!("Break in {}", plural(due_in_secs.max(1), "second"))
}

/// Poll-driven port of GNOME's `BreakDispatcher` plus `BreakNotificationSource`.
/// GNOME arms exact timers; the same branches run here on every poll, with
/// fired-markers so each notice fires once per cycle and refreshes only when
/// its text changes.
#[derive(Debug, Default)]
pub struct BreakDispatcher {
    prev_state: BreakState,
    prev_type: Option<BreakType>,
    upcoming_fired: Option<(BreakType, i64)>,
    due_fired: Option<(BreakType, i64)>,
    overdue_fired: bool,
    interrupted_fired: bool,
    countdown_for: Option<(BreakType, i64)>,
    notice_shown: bool,
    last_body: Option<String>,
    faded: bool,
}

impl BreakDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Derive UI events from the manager after [`BreakManager::poll`].
    pub fn update(&mut self, manager: &BreakManager, now: i64) -> Vec<BreakUiEvent> {
        let mut events = Vec::new();
        let state = manager.state();
        if state != self.prev_state {
            events.push(BreakUiEvent::StateChanged(state));
        }
        match state {
            BreakState::Disabled => {
                self.reset(&mut events);
            }
            BreakState::Active => {
                if self.prev_state == BreakState::InBreak {
                    self.break_complete(manager, &mut events);
                }
                self.unfade(&mut events);
                let (next_type, next_due) = manager.get_next_break_due(now);
                if let Some(t) = next_type {
                    let remaining = next_due - now;
                    if manager.should_notify_upcoming(t)
                        && remaining > 0
                        && self.upcoming_due(remaining)
                        && self.upcoming_fired != Some((t, next_due))
                    {
                        self.upcoming_fired = Some((t, next_due));
                        let urgent = manager.should_notify(t);
                        self.show(upcoming_notice(t, remaining, urgent), &mut events);
                    }
                    self.update_countdown(manager, t, next_due, now, &mut events);
                } else {
                    self.stop_countdown(&mut events);
                }
            }
            BreakState::Idle => {
                if self.prev_state == BreakState::InBreak {
                    self.break_complete(manager, &mut events);
                }
                self.unfade(&mut events);
                self.stop_countdown(&mut events);
            }
            BreakState::InBreak => {
                if let Some(t) = manager.current_break_type() {
                    if self.prev_state != BreakState::InBreak {
                        if manager.should_lock_screen(t) {
                            events.push(BreakUiEvent::LockScreen);
                        } else if manager.should_fade_screen(t) && !self.faded {
                            self.faded = true;
                            events.push(BreakUiEvent::FadeScreen(true));
                        }
                    }
                    let elapsed = now - manager.current_break_start_time();
                    let remaining = manager.duration_for(t) - elapsed;
                    if remaining >= 1 {
                        let urgent = manager.should_notify(t);
                        let notice = in_progress_notice(t, remaining, urgent);
                        if self.last_body.as_deref() != Some(notice.body.as_str()) {
                            self.show(notice, &mut events);
                        }
                    } else if self.notice_shown {
                        self.dismiss(&mut events);
                    }
                }
                self.stop_countdown(&mut events);
            }
            BreakState::BreakDue => {
                self.stop_countdown(&mut events);
                let (next_type, next_due) = manager.get_next_break_due(now);
                if let Some(t) = next_type {
                    let urgent = manager.should_notify(t);
                    let due_ago = (now - next_due).max(0);
                    let fresh = self.prev_state == BreakState::Active
                        || self.prev_state == BreakState::Disabled;
                    if fresh && due_ago < BREAK_OVERDUE_SECONDS {
                        if self.due_fired != Some((t, next_due)) {
                            self.due_fired = Some((t, next_due));
                            self.show(due_notice(t, manager.duration_for(t), urgent), &mut events);
                        }
                    } else if due_ago >= BREAK_OVERDUE_SECONDS && manager.should_notify_overdue(t) {
                        let notice = overdue_notice(due_ago, urgent);
                        if !self.overdue_fired
                            || self.last_body.as_deref() != Some(notice.body.as_str())
                        {
                            self.overdue_fired = true;
                            self.show(notice, &mut events);
                        }
                    } else if self.prev_state == BreakState::InBreak && !self.interrupted_fired {
                        self.interrupted_fired = true;
                        let remaining = manager.duration_for(t) - due_ago;
                        self.show(interrupted_notice(remaining, urgent), &mut events);
                    }
                }
            }
        }
        // Leaving due/dismissing cycles resets the one-shot markers.
        if state == BreakState::Active || state == BreakState::Idle {
            self.due_fired = None;
            self.overdue_fired = false;
            self.interrupted_fired = false;
        }
        if state != BreakState::Active {
            self.upcoming_fired = None;
        }
        self.prev_state = state;
        self.prev_type = manager.current_break_type();
        events
    }

    /// The user pressed Take (or the notification action): lock or fade now.
    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn take_break(&mut self, manager: &BreakManager) -> Vec<BreakUiEvent> {
        let mut events = Vec::new();
        if let Some(t) = manager.current_break_type() {
            if manager.should_lock_screen(t) {
                events.push(BreakUiEvent::LockScreen);
            } else if manager.should_fade_screen(t) && !self.faded {
                self.faded = true;
                events.push(BreakUiEvent::FadeScreen(true));
            }
        }
        events
    }

    fn upcoming_due(&self, remaining: i64) -> bool {
        BREAK_UPCOMING_NOTIFICATION_SECONDS
            .iter()
            .any(|t| remaining <= *t)
    }

    fn update_countdown(
        &mut self,
        manager: &BreakManager,
        break_type: BreakType,
        next_due: i64,
        now: i64,
        events: &mut Vec<BreakUiEvent>,
    ) {
        let due_in = next_due - now;
        let want =
            manager.should_countdown(break_type) && due_in > 0 && due_in <= BREAK_COUNTDOWN_SECONDS;
        match self.countdown_for {
            Some((t, due)) if t == break_type && due == next_due => {
                if !want {
                    self.stop_countdown(events);
                }
            }
            _ => {
                self.stop_countdown(events);
                if want {
                    self.countdown_for = Some((break_type, next_due));
                    events.push(BreakUiEvent::StartCountdown {
                        break_type,
                        due_in_secs: due_in,
                    });
                }
            }
        }
    }

    fn stop_countdown(&mut self, events: &mut Vec<BreakUiEvent>) {
        if self.countdown_for.take().is_some() {
            events.push(BreakUiEvent::StopCountdown);
        }
    }

    fn break_complete(&mut self, manager: &BreakManager, events: &mut Vec<BreakUiEvent>) {
        if self.notice_shown {
            self.dismiss(events);
        }
        if let Some(t) = self.prev_type {
            if manager.should_play_sound(t) {
                events.push(BreakUiEvent::PlayCompleteSound);
            }
        }
    }

    fn unfade(&mut self, events: &mut Vec<BreakUiEvent>) {
        if self.faded {
            self.faded = false;
            events.push(BreakUiEvent::FadeScreen(false));
        }
    }

    fn show(&mut self, notice: Notice, events: &mut Vec<BreakUiEvent>) {
        self.notice_shown = true;
        self.last_body = Some(notice.body.clone());
        events.push(BreakUiEvent::Notify(notice));
    }

    fn dismiss(&mut self, events: &mut Vec<BreakUiEvent>) {
        self.notice_shown = false;
        self.last_body = None;
        events.push(BreakUiEvent::DismissNotice);
    }

    fn reset(&mut self, events: &mut Vec<BreakUiEvent>) {
        if self.notice_shown {
            self.dismiss(events);
        }
        self.unfade(events);
        self.stop_countdown(events);
        self.upcoming_fired = None;
        self.due_fired = None;
        self.overdue_fired = false;
        self.interrupted_fired = false;
        self.prev_type = None;
    }
}

/// Manager plus dispatcher as the shell drives them: one [`BreakService::poll`]
/// per timer tick, with delay/skip/take wired to notification actions.
#[derive(Debug, Default)]
pub struct BreakService {
    pub manager: BreakManager,
    dispatcher: BreakDispatcher,
}

impl BreakService {
    pub fn new() -> Self {
        Self {
            manager: BreakManager::new(),
            dispatcher: BreakDispatcher::new(),
        }
    }

    pub fn poll(&mut self, now: i64, idle_secs: i64) -> Vec<BreakUiEvent> {
        let _ = self.manager.poll(now, idle_secs);
        self.dispatcher.update(&self.manager, now)
    }

    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn delay_break(&mut self, now: i64) -> Vec<BreakUiEvent> {
        self.manager.delay_break(now);
        self.dispatcher.update(&self.manager, now)
    }

    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn skip_break(&mut self, now: i64) -> Vec<BreakUiEvent> {
        self.manager.skip_break(now);
        self.dispatcher.update(&self.manager, now)
    }

    /// The user chose Take: ask them to go idle (lock or fade, per toggles).
    // Pending notification actions (notify action support); used by tests.
    #[allow(dead_code)]
    pub fn take_break(&mut self) -> Vec<BreakUiEvent> {
        self.dispatcher.take_break(&self.manager)
    }
}

// ---------------------------------------------------------------------------
// GSettings, idle state and clocks
// ---------------------------------------------------------------------------

/// Whether a settings schema is installed. The shell keeps working with
/// schema defaults when one is missing (older `gsettings-desktop-schemas`).
pub fn settings_schema_available(id: &str) -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(id, true))
        .is_some()
}

/// Open a schema, or `None` when it is not installed.
pub fn open_settings(id: &str) -> Option<gio::Settings> {
    if settings_schema_available(id) {
        Some(gio::Settings::new(id))
    } else {
        None
    }
}

fn clamped_uint(settings: &gio::Settings, key: &str) -> i64 {
    // GSettings already enforces each key's range (`min="10"`); the floor only
    // guards against a zero interval/duration reaching the schedulers.
    i64::from(settings.uint(key)).max(1)
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings.settings_schema().is_some_and(|s| s.has_key(key))
}

/// Read screen-time settings from an open `org.gnome.desktop.screen-time-limits`,
/// checking `has_key` for every key and leaving bedtime fields at defaults.
pub fn read_screen_time_settings_from(settings: &gio::Settings) -> ScreenTimeSettings {
    let mut out = ScreenTimeSettings::default();
    if has_key(settings, "history-enabled") {
        out.history_enabled = settings.boolean("history-enabled");
    }
    if has_key(settings, "daily-limit-enabled") {
        out.daily_limit_enabled = settings.boolean("daily-limit-enabled");
    }
    if has_key(settings, "daily-limit-seconds") {
        out.daily_limit_secs = i64::from(settings.uint("daily-limit-seconds")).max(1);
    }
    if has_key(settings, "grayscale") {
        out.grayscale = settings.boolean("grayscale");
    }
    out
}

/// Overlay `org.gnome.desktop.bedtime` keys onto `out`, reading each key only
/// when the schema defines it (`has_key`) so older images keep defaults.
pub fn read_bedtime_settings_into(settings: &gio::Settings, out: &mut ScreenTimeSettings) {
    if has_key(settings, "bedtime-enabled") {
        out.bedtime_enabled = settings.boolean("bedtime-enabled");
    }
    if has_key(settings, "bedtime-hour") {
        out.bedtime_hour =
            u8::try_from(settings.uint("bedtime-hour").min(23)).unwrap_or(DEFAULT_BEDTIME_HOUR);
    }
    if has_key(settings, "bedtime-minute") {
        out.bedtime_minute =
            u8::try_from(settings.uint("bedtime-minute").min(59)).unwrap_or(DEFAULT_BEDTIME_MINUTE);
    }
}

#[cfg(not(test))]
fn read_combined_settings(
    screen: Option<&gio::Settings>,
    bedtime: Option<&gio::Settings>,
) -> ScreenTimeSettings {
    let mut out = screen
        .map(read_screen_time_settings_from)
        .unwrap_or_default();
    if let Some(bedtime) = bedtime {
        read_bedtime_settings_into(bedtime, &mut out);
    }
    out
}

/// Read one break type's settings from its open child schema.
pub fn read_break_settings_from(settings: &gio::Settings) -> BreakTypeSettings {
    BreakTypeSettings {
        interval_secs: clamped_uint(settings, "interval-seconds"),
        duration_secs: clamped_uint(settings, "duration-seconds"),
        delay_secs: clamped_uint(settings, "delay-seconds"),
        fade_screen: settings.boolean("fade-screen"),
        lock_screen: settings.boolean("lock-screen"),
        play_sound: settings.boolean("play-sound"),
        notify: settings.boolean("notify"),
        notify_upcoming: settings.boolean("notify-upcoming"),
        notify_overdue: settings.boolean("notify-overdue"),
        countdown: settings.boolean("countdown"),
    }
}

/// Read `org.gnome.desktop.screen-time-limits` and (when installed)
/// `org.gnome.desktop.bedtime`, or schema defaults when missing.
pub fn read_screen_time_settings() -> ScreenTimeSettings {
    let mut out = open_settings(SCREEN_TIME_SCHEMA)
        .map(|s| read_screen_time_settings_from(&s))
        .unwrap_or_default();
    if let Some(bedtime) = open_settings(BEDTIME_SCHEMA) {
        read_bedtime_settings_into(&bedtime, &mut out);
    }
    out
}

/// Read the `selected-breaks` list with each type's settings. Unknown ids are
/// skipped (they have no child schema to read).
pub fn read_selected_breaks() -> Vec<(BreakType, BreakTypeSettings)> {
    let Some(parent) = open_settings(BREAK_SCHEMA) else {
        return Vec::new();
    };
    read_selected_breaks_from(&parent, &|t| {
        open_settings(t.schema_id()).map(|s| read_break_settings_from(&s))
    })
}

fn read_selected_breaks_from(
    parent: &gio::Settings,
    child: &dyn Fn(BreakType) -> Option<BreakTypeSettings>,
) -> Vec<(BreakType, BreakTypeSettings)> {
    parent
        .strv("selected-breaks")
        .iter()
        .filter_map(|id| BreakType::from_id(id))
        .filter_map(|t| child(t).map(|c| (t, c)))
        .collect()
}

/// The session's idle time from `org.gnome.Mutter.IdleMonitor`, or `None`
/// without one. Read-only: `NO_AUTO_START` and a 200 ms timeout, as in
/// `notify.rs`.
pub fn idle_time() -> Option<Duration> {
    let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let reply = conn
        .call_sync(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            "org.gnome.Mutter.IdleMonitor",
            "GetIdletime",
            None,
            Some(glib::VariantTy::new("(t)").ok()?),
            gio::DBusCallFlags::NO_AUTO_START,
            200,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.get::<(u64,)>().map(|(ms,)| Duration::from_millis(ms))
}

/// The session `idle-delay`: no input for this long means the user is away.
/// Zero disables idle detection (always active), as in GNOME.
pub fn session_idle_delay() -> Duration {
    let secs = open_settings("org.gnome.desktop.session")
        .map(|s| s.uint("idle-delay"))
        .unwrap_or(DEFAULT_SESSION_IDLE_DELAY_SECONDS);
    Duration::from_secs(u64::from(secs))
}

/// Whether the user counts as active: idle below the session delay, or no
/// idle monitor at all (GNOME's banner logic treats that as active too).
pub fn is_user_active(idle: Option<Duration>, delay: Duration) -> bool {
    delay.is_zero() || idle.is_none_or(|i| i < delay)
}

/// Wall clock in Unix seconds.
pub fn wall_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(not(test))]
const WELLBEING_CLOCK_ENV: &str = "TUNA_WELLBEING_CLOCK";
#[cfg(not(test))]
const COMPOSITOR_STATE_ENV: &str = "TUNA_COMPOSITOR_STATE";
const WELLBEING_CLOCK_MAX_BYTES: u64 = 64;

/// Controlled wall clock for instrumented nested proofs (`TUNA_WELLBEING_CLOCK`).
///
/// Honoured only when both `TUNA_COMPOSITOR_STATE` and `TUNA_WELLBEING_CLOCK`
/// hold absolute paths (the same instrumentation gate as `anim_clock.rs`).
/// While the file is present and holds a Unix timestamp in whole seconds,
/// wall and monotonic time advance in lockstep so controlled steps are
/// accounted as elapsed time rather than suspend gaps or NTP steps.
#[derive(Debug)]
struct WellbeingClock {
    mono_base: std::time::Instant,
    path: Option<PathBuf>,
    controlled_secs: Option<i64>,
    last_raw: String,
}

impl WellbeingClock {
    fn with_path(path: Option<PathBuf>) -> Self {
        Self {
            mono_base: std::time::Instant::now(),
            path,
            controlled_secs: None,
            last_raw: String::new(),
        }
    }

    #[cfg(not(test))]
    fn from_env() -> Self {
        let instrumented =
            std::env::var_os(COMPOSITOR_STATE_ENV).is_some_and(|s| Path::new(&s).is_absolute());
        let path = std::env::var_os(WELLBEING_CLOCK_ENV)
            .map(PathBuf::from)
            .filter(|p| instrumented && p.is_absolute());
        Self::with_path(path)
    }

    #[cfg(not(test))]
    fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn is_controlled(&self) -> bool {
        self.controlled_secs.is_some()
    }

    fn refresh(&mut self) -> bool {
        use std::io::Read;
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if self.controlled_secs.take().is_some() {
                    self.last_raw.clear();
                    return true;
                }
                return false;
            }
            Err(_) => return false,
        };
        let mut raw = String::new();
        if file
            .take(WELLBEING_CLOCK_MAX_BYTES)
            .read_to_string(&mut raw)
            .is_err()
        {
            return false;
        }
        let Ok(secs) = raw.trim().parse::<i64>() else {
            return false;
        };
        if raw != self.last_raw || self.controlled_secs != Some(secs) {
            self.last_raw = raw;
            self.controlled_secs = Some(secs);
            return true;
        }
        false
    }

    fn sample(&self) -> ClockSample {
        if let Some(secs) = self.controlled_secs {
            let ms = secs.saturating_mul(1000);
            return ClockSample {
                wall_ms: ms,
                mono_ms: ms,
            };
        }
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let mono = self.mono_base.elapsed();
        ClockSample {
            wall_ms: i64::try_from(wall.as_millis()).unwrap_or(i64::MAX),
            mono_ms: i64::try_from(mono.as_millis()).unwrap_or(i64::MAX),
        }
    }

    fn wall_duration(&self) -> Duration {
        if let Some(secs) = self.controlled_secs {
            return Duration::from_secs(u64::try_from(secs.max(0)).unwrap_or(0));
        }
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Live runtime: timers, settings watches and shell dispatch
// ---------------------------------------------------------------------------

/// Post the screen-time notice (title, body, urgent) to the shell's message
/// list, updating the resident one in place while it lives (`Some(id)`,
/// GNOME's `_ensureNotification` + `addNotification`). Returns its id.
/// `urgent` is GNOME's `Urgency.HIGH`, otherwise `Urgency.LOW`.
pub type NoticeHook = Rc<dyn Fn(String, String, bool, Option<u64>) -> Option<u64>>;
/// Remove a resident notice from the list and its banner
/// (GNOME's `notification.destroy()`).
pub type RemoveHook = Rc<dyn Fn(u64)>;
/// Show the break countdown OSD (label, 0..1 progress as due approaches).
pub type CountdownHook = Rc<dyn Fn(String, f64)>;
/// Hide only the OSD display still owned by this countdown.
pub type CountdownHideHook = Rc<dyn Fn()>;
/// Lock the session now.
pub type LockHook = Rc<dyn Fn()>;
/// Post a resident notice WITH invokable actions, updating `Some(id)` in
/// place (text, urgency and actions) while it lives; returns the center id.
/// Actions are (key, label) pairs; only allow-listed keys are posted.
pub type ActionNoticeHook =
    Rc<dyn Fn(String, String, Vec<(String, String)>, bool, Option<u64>) -> Option<u64>>;
/// Register a local callback for one (notice id, action key).
pub type ActionRegisterHook = Rc<dyn Fn(u64, String, Rc<dyn Fn()>)>;
/// Forget one notice's local callbacks (replacement/removal).
pub type ActionDropHook = Rc<dyn Fn(u64)>;
/// One user-chosen break action, queued for the next break tick (the hook
/// must not call back into the runtime; see [`ShellHooks`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakActionKind {
    Take,
    Delay,
    Skip,
}
/// Enqueue one user-chosen break action for the next tick.
pub type BreakActionHook = Rc<dyn Fn(BreakActionKind)>;
/// Send both effect bools atomically to the compositor (grayscale, fade)
/// via `CommandKind::SetWellbeingEffects`. True only after a correlated
/// Applied response in the current connection; false keeps the desired
/// pair pending. The hook bounds retries and outstanding wire commands.
pub type EffectHook = Rc<dyn Fn(bool, bool) -> bool>;
/// Tell the compositor whether the parental limit is reached, via
/// `CommandKind::SetParentalLock`. True once it has applied the value.
pub type ParentalLockHook = Rc<dyn Fn(bool) -> bool>;

/// Show or hide the lock screen's parental shield, on every tick.
pub type ParentalShieldHook = Rc<dyn Fn(bool)>;

/// Action keys and button labels for break notices. Keys are center action
/// ids; labels are plain Header Case (GNOME 51 ships no verbatim strings
/// for these buttons to match).
pub const ACTION_TAKE: (&str, &str) = ("take", "Take");
pub const ACTION_DELAY: (&str, &str) = ("delay", "Delay");
pub const ACTION_SKIP: (&str, &str) = ("skip", "Skip");

/// Buttons for one break notice, from its allow flags (take, delay, skip
/// order). Only allow-listed keys are ever posted or registered, so a
/// denied key has no callback to reach.
pub fn notice_action_buttons(
    notice: &Notice,
) -> Vec<(&'static str, &'static str, BreakActionKind)> {
    let mut out = Vec::new();
    if notice.allow_take {
        out.push((ACTION_TAKE.0, ACTION_TAKE.1, BreakActionKind::Take));
    }
    if notice.allow_delay {
        out.push((ACTION_DELAY.0, ACTION_DELAY.1, BreakActionKind::Delay));
    }
    if notice.allow_skip {
        out.push((ACTION_SKIP.0, ACTION_SKIP.1, BreakActionKind::Skip));
    }
    out
}

/// Shell surfaces the wellbeing runtime drives. All hooks run on the GTK
/// thread. A hook must not call back into the runtime: the runtime lends
/// surfaces, it never borrows them back.
#[derive(Clone)]
pub struct ShellHooks {
    pub post_notice: NoticeHook,
    pub remove_notice: RemoveHook,
    pub show_countdown: CountdownHook,
    pub hide_countdown: CountdownHideHook,
    pub lock: LockHook,
    pub post_action_notice: ActionNoticeHook,
    pub on_notice_action: ActionRegisterHook,
    pub drop_notice_actions: ActionDropHook,
    pub break_action: BreakActionHook,
    pub effect_hook: EffectHook,
    pub parental_lock: ParentalLockHook,
    pub parental_shield: ParentalShieldHook,
}

/// Reconcile effects on each tick, including an unchanged desired pair after
/// reconnect. The hook owns bounded wire sends and correlated Applied state;
/// a cached pair here never bypasses checking that connection state.
pub fn maybe_send_effect(hooks: &ShellHooks, sent: &mut Option<EffectState>, effect: &EffectState) {
    *sent = (hooks.effect_hook)(effect.grayscale, effect.fade).then_some(*effect);
}

/// Desired effect state. The runtime sends the pair atomically through
/// the effect hook on every change (protocol 0.35
/// `SetWellbeingEffects`), and keeps logging transitions as diagnostics
/// that proof gates read back until pixel proofs land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectState {
    pub grayscale: bool,
    pub fade: bool,
}

/// OSD countdown progress: 0 when the countdown starts, 1 at due.
pub fn countdown_progress(due_in_secs: i64) -> f64 {
    if due_in_secs >= BREAK_COUNTDOWN_SECONDS {
        0.0
    } else if due_in_secs <= 0 {
        1.0
    } else {
        1.0 - due_in_secs as f64 / BREAK_COUNTDOWN_SECONDS as f64
    }
}

fn log_effect(effect: EffectState) {
    eprintln!(
        "tuna-shell-gtk: wellbeing: effect grayscale={} fade={} (gray fades {}s to {}; break fades {}s to {}; compositor Applied correlation active)",
        effect.grayscale,
        effect.fade,
        GRAYSCALE_FADE_SECONDS,
        GRAYSCALE_SATURATION,
        BREAK_FADE_SECONDS,
        BREAK_BRIGHTNESS_FACTOR
    );
}

/// Deliver screen-time events to the shell: limit notices go to the message
/// list, grayscale updates the desired effect state. Like GNOME's
/// `TimeLimitsNotificationSource`, the upcoming and reached notices are one
/// resident notification (`resident`, its center id) updated in place, so
/// "Screen Time Limit Reached" takes over the warning's banner, even one
/// still waiting on screen for an away user, instead of queuing behind it;
/// it is removed outright once the source would destroy it.
pub fn dispatch_screen_time(
    hooks: &ShellHooks,
    effect: &mut EffectState,
    resident: &mut Option<u64>,
    events: &[ScreenTimeEvent],
) {
    for event in events {
        let notice = match event {
            ScreenTimeEvent::StateChanged(state) => {
                eprintln!("tuna-shell-gtk: wellbeing: screen-time state {state:?}");
                continue;
            }
            ScreenTimeEvent::LimitUpcoming { .. } => limit_upcoming_notice(),
            ScreenTimeEvent::BedtimeUpcoming { .. } => bedtime_upcoming_notice(),
            ScreenTimeEvent::LimitReached => limit_reached_notice(),
            ScreenTimeEvent::BedtimeReached => bedtime_reached_notice(),
            ScreenTimeEvent::LimitNoticeCleared => {
                if let Some(id) = resident.take() {
                    eprintln!("tuna-shell-gtk: wellbeing: limit notice {id} removed");
                    (hooks.remove_notice)(id);
                }
                continue;
            }
            ScreenTimeEvent::GrayscaleChanged(on) => {
                effect.grayscale = *on;
                log_effect(*effect);
                continue;
            }
        };
        let replaces = *resident;
        *resident = (hooks.post_notice)(
            notice.title.clone(),
            notice.body.clone(),
            notice.urgent,
            replaces,
        );
        log_notice("limit", &notice, replaces, *resident);
    }
}

/// Show the parental verdict on the lock screen and send it to the
/// compositor, on every tick: each hook acts only on a change, or on what the
/// compositor has not applied. No verdict changes neither. Returns whether
/// nothing is outstanding.
fn enforce_parental_limit(hooks: &ShellHooks, verdict: Option<bool>) -> bool {
    let Some(reached) = verdict else {
        return true;
    };
    (hooks.parental_shield)(reached);
    (hooks.parental_lock)(reached)
}

/// Deliver parental-limit events: the resident notice, and the screen lock
/// when the limit is reached. [`enforce_parental_limit`] runs first, so the
/// compositor refuses to unlock from the moment it locks. Nothing here
/// unlocks: after an extension the session stays locked until the user
/// authenticates, which the compositor then allows again. The compositor
/// denies the lock when `disable-lock-screen` is set.
fn dispatch_parental_limit(
    hooks: &ShellHooks,
    resident: &mut Option<u64>,
    events: &[ParentalLimitEvent],
) {
    for event in events {
        let notice = match event {
            ParentalLimitEvent::Warning { .. } => Notice {
                title: "Time is almost up".into(),
                body: "Your parent-set screen time limit is approaching".into(),
                urgent: true,
                allow_delay: false,
                allow_skip: false,
                allow_take: false,
            },
            ParentalLimitEvent::ParentalLimitReached => Notice {
                title: "Session time limit reached".into(),
                body: "Ask a parent to extend your screen time".into(),
                urgent: true,
                allow_delay: false,
                allow_skip: false,
                allow_take: false,
            },
            ParentalLimitEvent::NoticeCleared => {
                if let Some(id) = resident.take() {
                    eprintln!("tuna-shell-gtk: wellbeing: parental notice {id} removed");
                    (hooks.remove_notice)(id);
                }
                continue;
            }
        };
        let replaces = *resident;
        *resident = (hooks.post_notice)(
            notice.title.clone(),
            notice.body.clone(),
            notice.urgent,
            replaces,
        );
        log_notice("parental-limit", &notice, replaces, *resident);
        if *event == ParentalLimitEvent::ParentalLimitReached {
            eprintln!("tuna-shell-gtk: wellbeing: parental limit locks the screen");
            (hooks.lock)();
        }
    }
}

/// Proof-gate diagnostics: which resident a notice landed on, and whether
/// it updated the live one in place.
fn log_notice(kind: &str, notice: &Notice, replaces: Option<u64>, posted: Option<u64>) {
    let urgency = if notice.urgent { "high" } else { "low" };
    let how = if replaces.is_some() && replaces == posted {
        "updated"
    } else {
        "posted"
    };
    if let Some(id) = posted {
        eprintln!(
            "tuna-shell-gtk: wellbeing: {kind} notice {id} {how} urgency={urgency}: {}",
            notice.title
        );
    }
}

/// Deliver break events to the shell: notices to the message list, the
/// countdown to the OSD, lock to the session. `countdown` marks the live
/// OSD countdown so the tick can refresh its label from the manager's due
/// time; the OSD hides itself 1.5 s after the last show, so stopping needs
/// no call. `resident` tracks the single resident break notice's center
/// id: like GNOME's `BreakNotificationSource`, a new notice updates it in
/// place (text, urgency and actions; old action callbacks are dropped),
/// and dismissal removes it from the list, as GNOME destroys it.
pub fn dispatch_break_ui(
    hooks: &ShellHooks,
    effect: &mut EffectState,
    countdown: &mut Option<BreakType>,
    resident: &mut Option<u64>,
    events: &[BreakUiEvent],
) {
    for event in events {
        match event {
            BreakUiEvent::StateChanged(state) => {
                eprintln!("tuna-shell-gtk: wellbeing: break state {state:?}");
            }
            BreakUiEvent::Notify(notice) => {
                let replaces = resident.take();
                if let Some(old) = replaces {
                    (hooks.drop_notice_actions)(old);
                }
                let buttons = notice_action_buttons(notice);
                let posted = (hooks.post_action_notice)(
                    notice.title.clone(),
                    notice.body.clone(),
                    buttons
                        .iter()
                        .map(|(key, label, _)| (key.to_string(), label.to_string()))
                        .collect(),
                    notice.urgent,
                    replaces,
                );
                log_notice("break", notice, replaces, posted);
                if let Some(id) = posted {
                    for (key, _, kind) in buttons {
                        let push = hooks.break_action.clone();
                        (hooks.on_notice_action)(id, key.to_string(), Rc::new(move || push(kind)));
                    }
                    *resident = Some(id);
                }
            }
            BreakUiEvent::DismissNotice => {
                if let Some(id) = resident.take() {
                    (hooks.drop_notice_actions)(id);
                    eprintln!("tuna-shell-gtk: wellbeing: break notice {id} removed");
                    (hooks.remove_notice)(id);
                }
            }
            BreakUiEvent::StartCountdown {
                break_type,
                due_in_secs,
            } => {
                *countdown = Some(*break_type);
                (hooks.show_countdown)(
                    countdown_text(*due_in_secs),
                    countdown_progress(*due_in_secs),
                );
            }
            BreakUiEvent::StopCountdown => {
                *countdown = None;
                (hooks.hide_countdown)();
            }
            BreakUiEvent::FadeScreen(on) => {
                effect.fade = *on;
                log_effect(*effect);
            }
            BreakUiEvent::LockScreen => (hooks.lock)(),
            BreakUiEvent::PlayCompleteSound => {
                eprintln!("tuna-shell-gtk: wellbeing: break complete sound");
                play_complete_sound();
            }
        }
    }
}

/// Best-effort break-complete sound (`complete` in the GNOME sound theme),
/// gated on `org.gnome.desktop.sound event-sounds` and spawned with the same
/// guards as volume feedback. Silence on failure: a break ending is not an
/// error worth surfacing.
pub fn play_complete_sound() {
    let Some(sound) = open_settings("org.gnome.desktop.sound") else {
        return;
    };
    if !sound.boolean("event-sounds") {
        return;
    }
    let theme = format!("canberra.xdg-theme.name={}", sound.string("theme-name"));
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    let parent = std::process::id() as libc::pid_t;
    launcher.set_child_setup(move || unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            || libc::getppid() != parent
        {
            libc::_exit(127);
        }
        // The deadline survives exec and is independent of GTK's loop.
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        libc::alarm(5);
    });
    let _ = launcher.spawn(&[
        "canberra-gtk-play".as_ref(),
        "--id".as_ref(),
        "complete".as_ref(),
        "--description".as_ref(),
        "Break complete".as_ref(),
        "--property".as_ref(),
        theme.as_ref(),
    ]);
}

/// Live shell runtime. The GLib timeouts and settings watches own the `Rc`,
/// so this lives for the shell process lifetime.
#[cfg(not(test))]
struct Runtime {
    hooks: ShellHooks,
    tracker: ScreenTimeTracker,
    parental: ParentalLimitSource,
    /// The parental state last logged: a D-Bus reply can change it between
    /// ticks.
    parental_logged: ParentalLimitState,
    parental_feed: Option<Rc<crate::malcontent::MalcontentFeed>>,
    breaks: BreakService,
    clock: WellbeingClock,
    last_controlled: bool,
    screen_settings: Option<gio::Settings>,
    bedtime_settings: Option<gio::Settings>,
    clock_monitor: Option<gio::FileMonitor>,
    break_parent: Option<gio::Settings>,
    break_children: Vec<(BreakType, gio::Settings)>,
    effect: EffectState,
    countdown: Option<BreakType>,
    resident: Option<u64>,
    /// The screen-time notice's center id (see [`dispatch_screen_time`]).
    limit_notice: Option<u64>,
    parental_notice: Option<u64>,
    /// The compositor has applied the last parental verdict.
    parental_applied: bool,
    actions: Rc<RefCell<Vec<BreakActionKind>>>,
    sent_effect: Option<EffectState>,
    screen_timer: Option<glib::SourceId>,
    /// The [`BREAK_POLL`] timer, armed only while break reminders are on:
    /// with none selected nothing is due, so the shell does not wake.
    break_timer: Option<glib::SourceId>,
    stopped: bool,
}

/// One screen-time poll: idle verdict from the compositor, history edges and
/// limit state, then dispatch. Hooks run outside the runtime borrow.
#[cfg(not(test))]
fn screen_tick(rt: &Rc<RefCell<Runtime>>) {
    if rt.borrow().stopped {
        return;
    }
    let (
        hooks,
        mut effect,
        mut limit_notice,
        mut parental_notice,
        events,
        parental_events,
        parental_verdict,
    ) = {
        let mut r = rt.borrow_mut();
        let _ = r.clock.refresh();
        let controlled = r.clock.is_controlled();
        let now = r.clock.sample();
        if controlled != r.last_controlled {
            r.last_controlled = controlled;
            r.tracker.resync_clock_baseline(now);
            if let Some(feed) = &r.parental_feed {
                feed.clock_switched(now);
            }
        }
        let active = is_user_active(idle_time(), session_idle_delay());
        let poll = r.tracker.poll(now, active);
        if let Err(e) = &poll.stored {
            eprintln!("tuna-shell-gtk: wellbeing: history store failed: {e}");
        }
        if let Some(Err(e)) = &poll.loaded {
            eprintln!("tuna-shell-gtk: wellbeing: {e}");
        }
        if let Some(feed) = &r.parental_feed {
            feed.usage_polled(now, active);
            feed.clock_reached(now.wall_secs());
        }
        let parental_events = r.parental.poll(now.wall_secs());
        let parental_verdict = r.parental.verdict();
        if let Some(feed) = r
            .parental_feed
            .as_ref()
            .filter(|_| parental_verdict == Some(false))
        {
            feed.limit_released();
        }
        let parental_state = r.parental.state();
        if parental_state != r.parental_logged {
            r.parental_logged = parental_state;
            eprintln!(
                "tuna-shell-gtk: wellbeing: parental state {parental_state:?} unlock_allowed={}",
                r.parental.unlock_allowed()
            );
        }
        (
            r.hooks.clone(),
            r.effect,
            r.limit_notice,
            r.parental_notice,
            poll.events,
            parental_events,
            parental_verdict,
        )
    };
    dispatch_screen_time(&hooks, &mut effect, &mut limit_notice, &events);
    let parental_applied = enforce_parental_limit(&hooks, parental_verdict);
    dispatch_parental_limit(&hooks, &mut parental_notice, &parental_events);
    let mut r = rt.borrow_mut();
    r.parental_applied = parental_applied;
    maybe_send_effect(&hooks, &mut r.sent_effect, &effect);
    r.effect = effect;
    r.limit_notice = limit_notice;
    r.parental_notice = parental_notice;
    drop(r);
    schedule_screen_tick(rt);
}

/// Apply a Malcontent snapshot and tick at once, so the notices and the next
/// wakeup follow it.
#[cfg(not(test))]
fn parental_estimate_changed(rt: &Rc<RefCell<Runtime>>, snapshot: MalcontentTimerSnapshot) {
    {
        let mut r = rt.borrow_mut();
        let _ = r.clock.refresh();
        let now_secs = r.clock.sample().wall_secs();
        r.parental.estimated_times_changed(snapshot, now_secs);
    }
    screen_tick(rt);
}

/// A single replaceable source preserves background sampling while waking at
/// exact wellbeing and parental-limit boundaries. Settings changes invoke
/// screen_tick and replace this source; stale deadlines cannot fire after a
/// policy update.
#[cfg(not(test))]
fn schedule_screen_tick(rt: &Rc<RefCell<Runtime>>) {
    let (delay, old) = {
        let mut r = rt.borrow_mut();
        if r.stopped {
            return;
        }
        let now = r.clock.wall_duration();
        let whole = if r.clock.is_controlled() {
            Duration::from_secs(1)
        } else {
            let now_secs = now.as_secs() as i64;
            let next_session = r
                .parental_feed
                .as_ref()
                .and_then(|feed| feed.next_wakeup_secs())
                .map(|start| Duration::from_secs(start.saturating_sub(now_secs).max(0) as u64));
            let check = r.tracker.next_check_delay(now_secs);
            next_session.map_or(check, |delay| delay.min(check))
        };
        (
            parental_screen_tick_delay(now, whole, &r.parental, r.parental_applied),
            r.screen_timer.take(),
        )
    };
    if let Some(source) = old {
        source.remove();
    }
    let weak = Rc::downgrade(rt);
    let source = glib::timeout_add_local(delay, move || {
        if let Some(rt) = weak.upgrade() {
            // The current source expires on Break; clear its identity before
            // screen_tick installs the next source, without removing it twice.
            let _ = rt.borrow_mut().screen_timer.take();
            screen_tick(&rt);
        }
        glib::ControlFlow::Break
    });
    rt.borrow_mut().screen_timer = Some(source);
}

/// One break poll, plus a countdown label refresh from the manager's due
/// time (the dispatcher only announces the countdown's start and stop).
#[cfg(not(test))]
fn break_tick(rt: &Rc<RefCell<Runtime>>) {
    let now = wall_now();
    let (hooks, mut effect, mut countdown, mut resident, events) = {
        let mut r = rt.borrow_mut();
        // A disabled manager ignores the idle time: no compositor round
        // trip for it.
        let idle_secs = if r.breaks.manager.state() == BreakState::Disabled {
            0
        } else {
            idle_time().map(|d| d.as_secs() as i64).unwrap_or(0)
        };
        let mut events = r.breaks.poll(now, idle_secs);
        // Queued notice actions apply here, on the tick — never inside a
        // hook — so the model mutates under exactly one borrow and a
        // banner press lands within one 2 s tick. Drained into a local
        // first: holding the queue borrow across model calls would
        // alias it with the service borrow.
        let queued: Vec<BreakActionKind> = r.actions.borrow_mut().drain(..).collect();
        for kind in queued {
            events.extend(match kind {
                BreakActionKind::Take => r.breaks.take_break(),
                BreakActionKind::Delay => r.breaks.delay_break(now),
                BreakActionKind::Skip => r.breaks.skip_break(now),
            });
        }
        (r.hooks.clone(), r.effect, r.countdown, r.resident, events)
    };
    dispatch_break_ui(&hooks, &mut effect, &mut countdown, &mut resident, &events);
    if countdown.is_some() {
        let due_in = rt.borrow().breaks.manager.next_break_due_time(now) - now;
        if due_in > 0 {
            (hooks.show_countdown)(countdown_text(due_in), countdown_progress(due_in));
        }
    }
    {
        let mut r = rt.borrow_mut();
        maybe_send_effect(&hooks, &mut r.sent_effect, &effect);
        r.effect = effect;
        r.countdown = countdown;
        r.resident = resident;
    }
    arm_break_timer(rt);
}

/// Keep the [`BREAK_POLL`] timer running exactly while break reminders
/// are on (GNOME's breakManager has no timers while disabled either).
/// A selection change re-polls through [`break_tick`], which arms it.
#[cfg(not(test))]
fn arm_break_timer(rt: &Rc<RefCell<Runtime>>) {
    let mut r = rt.borrow_mut();
    let enabled = !r.stopped && r.breaks.manager.state() != BreakState::Disabled;
    if enabled == r.break_timer.is_some() {
        return;
    }
    if !enabled {
        if let Some(source) = r.break_timer.take() {
            source.remove();
        }
        return;
    }
    let weak = Rc::downgrade(rt);
    r.break_timer = Some(glib::timeout_add_local(BREAK_POLL, move || {
        let Some(rt) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        // This source ends here; the tick arms the next one while
        // reminders stay on, so it never removes a dispatching source.
        rt.borrow_mut().break_timer = None;
        break_tick(&rt);
        glib::ControlFlow::Break
    }));
}

/// What the rest of the shell asks of the parental controls.
#[cfg(not(test))]
pub struct ParentalControls {
    /// Ask a parent for more session time.
    pub request_extension: Rc<dyn Fn()>,
    /// Whether a parent has set session limits, reached or not.
    pub session_limits_enabled: Rc<dyn Fn() -> bool>,
}

/// Start the live runtime: an immediate first poll, then screen-time boundary
/// timers with a 30 s background cap and, while reminders are on, the 2 s
/// break timer, live settings watches that re-poll at once (as
/// GNOME's changed handlers re-evaluate instead of waiting for the next
/// tick), and a shutdown flush of the closing history edge.
#[cfg(not(test))]
pub fn start(
    app: &gio::Application,
    hooks: ShellHooks,
    actions: Rc<RefCell<Vec<BreakActionKind>>>,
) -> ParentalControls {
    let tracker = ScreenTimeTracker::new(
        read_screen_time_settings(),
        HistoryStore::new(history_path()),
    );
    let breaks = BreakService::new();
    let parental = ParentalLimitSource::new(NO_MALCONTENT_FEED);
    let mut clock = WellbeingClock::from_env();
    let _ = clock.refresh();
    let last_controlled = clock.is_controlled();
    let rt = Rc::new(RefCell::new(Runtime {
        hooks,
        tracker,
        parental_logged: parental.state(),
        parental,
        parental_feed: None,
        breaks,
        clock,
        last_controlled,
        screen_settings: open_settings(SCREEN_TIME_SCHEMA),
        bedtime_settings: open_settings(BEDTIME_SCHEMA),
        clock_monitor: None,
        break_parent: open_settings(BREAK_SCHEMA),
        break_children: SUPPORTED_BREAK_TYPES
            .iter()
            .copied()
            .filter_map(BreakType::from_id)
            .filter_map(|t| open_settings(t.schema_id()).map(|s| (t, s)))
            .collect(),
        effect: EffectState::default(),
        countdown: None,
        resident: None,
        limit_notice: None,
        parental_notice: None,
        parental_applied: true,
        actions,
        sent_effect: None,
        screen_timer: None,
        break_timer: None,
        stopped: false,
    }));
    // Baseline first: the compositor starts from neutral even if a limit
    // is already reached (the first polls then send the actual pair).
    let effect_hook = rt.borrow().hooks.effect_hook.clone();
    effect_hook(false, false);
    let clock_path = rt.borrow().clock.path().map(Path::to_path_buf);
    if let Some(clock_path) = clock_path {
        if let Ok(monitor) = gio::File::for_path(clock_path)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let rt_mon = rt.clone();
            monitor.connect_changed(move |_, _, _, _| {
                let refreshed = rt_mon.borrow_mut().clock.refresh();
                if refreshed {
                    screen_tick(&rt_mon);
                }
            });
            rt.borrow_mut().clock_monitor = Some(monitor);
        }
    }
    let screen_settings = rt.borrow().screen_settings.clone();
    let bedtime_settings = rt.borrow().bedtime_settings.clone();
    for settings in [screen_settings, bedtime_settings].into_iter().flatten() {
        let rt = rt.clone();
        settings.connect_changed(None, move |_, _| {
            {
                let mut r = rt.borrow_mut();
                let next =
                    read_combined_settings(r.screen_settings.as_ref(), r.bedtime_settings.as_ref());
                r.tracker.set_settings(next);
            }
            screen_tick(&rt);
        });
    }
    let break_parent = rt.borrow().break_parent.clone();
    if let Some(parent) = break_parent {
        let rt = rt.clone();
        parent.connect_changed(Some("selected-breaks"), move |_, _| {
            let now = wall_now();
            rt.borrow_mut()
                .breaks
                .manager
                .set_selected(&read_selected_breaks(), now);
            break_tick(&rt);
        });
    }
    let break_children = rt.borrow().break_children.clone();
    for (break_type, child) in break_children {
        let rt = rt.clone();
        child.connect_changed(None, move |settings, _| {
            rt.borrow_mut()
                .breaks
                .manager
                .set_break_settings(break_type, read_break_settings_from(settings));
            break_tick(&rt);
        });
    }
    // Read the live values only after every retained subscription is
    // connected: a write landing before the connect emits nothing we could
    // observe, so an earlier read would keep a stale selection for good.
    {
        let mut r = rt.borrow_mut();
        let next = read_combined_settings(r.screen_settings.as_ref(), r.bedtime_settings.as_ref());
        r.tracker.set_settings(next);
        r.breaks
            .manager
            .set_selected(&read_selected_breaks(), wall_now());
    }
    // The feed answers from the main loop, never before the first poll.
    let parental_feed = {
        let weak = Rc::downgrade(&rt);
        crate::malcontent::MalcontentFeed::start(move |snapshot| {
            if let Some(rt) = weak.upgrade() {
                parental_estimate_changed(&rt, snapshot);
            }
        })
    };
    let extension_feed = Rc::downgrade(&parental_feed);
    let policy_feed = parental_feed.clone();
    rt.borrow_mut().parental_feed = Some(parental_feed);
    // The first polls run now so the startup edge, the limit state and any
    // due break apply immediately instead of a tick late.
    screen_tick(&rt);
    break_tick(&rt);
    {
        let rt = rt.clone();
        app.connect_shutdown(move |_| {
            let mut r = rt.borrow_mut();
            r.stopped = true;
            if let Some(source) = r.screen_timer.take() {
                source.remove();
            }
            if let Some(source) = r.break_timer.take() {
                source.remove();
            }
            if let Some(monitor) = r.clock_monitor.take() {
                monitor.cancel();
            }
            let now = r.clock.sample();
            if let Some(feed) = &r.parental_feed {
                feed.shutdown(now);
            }
            if let Err(e) = r.tracker.shutdown(now.wall_secs()) {
                eprintln!("tuna-shell-gtk: wellbeing: shutdown flush failed: {e}");
            }
        });
    }
    ParentalControls {
        request_extension: Rc::new(move || {
            if let Some(feed) = extension_feed.upgrade() {
                feed.request_extension();
            }
        }),
        session_limits_enabled: Rc::new(move || policy_feed.session_limits_enabled()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const T0: i64 = 1_760_000_000; // fixed wall clock for scripted days

    fn tr(old: UserState, new: UserState, wall: i64) -> Transition {
        Transition {
            old_state: old,
            new_state: new,
            wall_time_secs: wall,
        }
    }

    /// A clock sample at whole wall and monotonic seconds.
    fn at(wall: i64, mono: i64) -> ClockSample {
        ClockSample {
            wall_ms: wall * 1000,
            mono_ms: mono * 1000,
        }
    }

    fn parental_snapshot(
        timerd_available: bool,
        session_limits_enabled: bool,
        limit_at_secs: Option<i64>,
    ) -> MalcontentTimerSnapshot {
        MalcontentTimerSnapshot {
            timerd_available,
            session_limits_enabled,
            limit_at_secs,
        }
    }

    #[test]
    fn parental_limit_warns_at_exactly_sixty_seconds() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));

        assert!(source.poll(T0 + 39).is_empty());
        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
        );
        assert!(source.poll(T0 + 41).is_empty());
    }

    #[test]
    fn parental_limit_warns_when_poll_crosses_sixty_second_threshold() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));

        assert!(source.poll(T0 + 39).is_empty());
        assert_eq!(
            source.poll(T0 + 41),
            vec![ParentalLimitEvent::Warning { remaining_secs: 59 }]
        );
    }

    #[test]
    fn parental_limit_clears_warning_when_estimate_is_removed() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
        );

        source.estimated_times_changed(parental_snapshot(true, true, None), T0 + 40);

        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::NoticeCleared],
            "removing an active estimate must clear its resident warning"
        );
    }

    #[test]
    fn parental_limit_clears_warning_when_deadline_moves_outside_warning_window() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
        );

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 200)), T0 + 40);

        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::NoticeCleared]
        );
        assert!(source.poll(T0 + 41).is_empty());
    }

    #[test]
    fn parental_limit_clears_warning_when_session_limits_are_disabled() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
        );

        source.estimated_times_changed(parental_snapshot(true, false, Some(T0 + 100)), T0 + 40);

        assert_eq!(
            source.poll(T0 + 40),
            vec![ParentalLimitEvent::NoticeCleared]
        );
    }

    #[test]
    fn parental_limit_dispatch_removes_cleared_warning_notice() {
        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut resident = None;
        let warning = source.poll(T0 + 40);
        dispatch_parental_limit(&hooks, &mut resident, &warning);
        assert_eq!(resident, Some(41));

        source.estimated_times_changed(parental_snapshot(true, true, None), T0 + 40);
        let cleared = source.poll(T0 + 40);
        dispatch_parental_limit(&hooks, &mut resident, &cleared);

        assert_eq!(resident, None);
        assert_eq!(seen.removals.borrow().as_slice(), &[41]);
    }

    #[test]
    fn parental_limit_wakeups_land_on_warning_and_deadline_without_forced_ticks() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut now = Duration::from_secs(T0 as u64) + Duration::from_millis(1_500);
        let mut events = Vec::new();
        let mut event_times = Vec::new();

        for _ in 0..8 {
            let delay = parental_screen_tick_delay(now, SCREEN_TIME_POLL, &source, true);
            assert!(!delay.is_zero());
            now += delay;
            let tick_events = source.poll(now.as_secs() as i64);
            if !tick_events.is_empty() {
                event_times.push(now.as_secs() as i64);
                events.extend(tick_events);
            }
            if source.state() == ParentalLimitState::ParentalLimitReached {
                break;
            }
        }

        assert_eq!(
            events,
            vec![
                ParentalLimitEvent::Warning { remaining_secs: 60 },
                ParentalLimitEvent::ParentalLimitReached,
            ]
        );
        assert_eq!(event_times, vec![T0 + 40, T0 + 100]);
    }

    #[test]
    fn parental_limit_reaches_deadline_and_refuses_unlock() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));

        assert_eq!(
            source.poll(T0 + 100),
            vec![ParentalLimitEvent::ParentalLimitReached]
        );
        assert_eq!(source.state(), ParentalLimitState::ParentalLimitReached);
        assert!(!source.unlock_allowed());
    }

    #[test]
    fn parental_limit_extension_clears_hard_lock() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);

        source.estimated_times_changed(parental_snapshot(false, true, Some(T0 + 100)), T0 + 100);
        assert!(!source.unlock_allowed());

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 200)), T0 + 100);
        assert_eq!(source.state(), ParentalLimitState::Active);
        assert!(source.unlock_allowed());
    }

    #[test]
    fn parental_limit_disabling_limits_releases_hard_lock() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);
        assert!(!source.unlock_allowed());

        source.estimated_times_changed(parental_snapshot(true, false, None), T0 + 101);

        assert_eq!(source.state(), ParentalLimitState::Disabled);
        assert!(source.unlock_allowed());
        assert_eq!(
            source.poll(T0 + 101),
            vec![ParentalLimitEvent::NoticeCleared]
        );
        assert!(source.poll(T0 + 102).is_empty());
    }

    #[test]
    fn parental_limit_removed_estimate_releases_hard_lock() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);
        assert!(!source.unlock_allowed());

        source.estimated_times_changed(parental_snapshot(true, true, None), T0 + 101);

        assert_eq!(source.state(), ParentalLimitState::Active);
        assert!(source.unlock_allowed());
        assert_eq!(
            source.poll(T0 + 101),
            vec![ParentalLimitEvent::NoticeCleared]
        );
        assert!(source.poll(T0 + 102).is_empty());
    }

    #[test]
    fn parental_limit_stays_locked_when_timerd_disappears() {
        for limit_while_absent in [None, Some(T0 + 500)] {
            let mut source =
                ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
            source.poll(T0 + 100);

            source.estimated_times_changed(
                parental_snapshot(false, true, limit_while_absent),
                T0 + 101,
            );
            assert_eq!(source.state(), ParentalLimitState::ParentalLimitReached);
            assert!(!source.unlock_allowed());

            source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0 + 102);
            assert_eq!(source.state(), ParentalLimitState::ParentalLimitReached);
            assert!(!source.unlock_allowed());
            assert!(source.poll(T0 + 102).is_empty());
        }

        // An estimate seen while timerd was unavailable is not the baseline
        // for the extension: the returning service may confirm the same one.
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);
        source.estimated_times_changed(parental_snapshot(false, true, Some(T0 + 500)), T0 + 101);
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 500)), T0 + 102);
        assert_eq!(source.state(), ParentalLimitState::Active);
        assert!(source.unlock_allowed());
    }

    #[test]
    fn parental_limit_release_removes_reached_notice() {
        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut resident = None;
        let reached = source.poll(T0 + 100);
        dispatch_parental_limit(&hooks, &mut resident, &reached);
        let id = resident.expect("the reached notice is resident");

        source.estimated_times_changed(parental_snapshot(true, false, None), T0 + 101);
        let cleared = source.poll(T0 + 101);
        dispatch_parental_limit(&hooks, &mut resident, &cleared);

        assert_eq!(resident, None);
        assert_eq!(seen.removals.borrow().as_slice(), &[id]);
    }

    /// One screen tick for the parental source: poll, then dispatch.
    fn parental_tick(
        source: &mut ParentalLimitSource,
        hooks: &ShellHooks,
        resident: &mut Option<u64>,
        now_secs: i64,
    ) {
        let events = source.poll(now_secs);
        enforce_parental_limit(hooks, source.verdict());
        dispatch_parental_limit(hooks, resident, &events);
    }

    #[test]
    fn parental_limit_verdict_is_unknown_until_the_feed_answers() {
        let mut source = ParentalLimitSource::new(NO_MALCONTENT_FEED);
        source.poll(T0);
        assert_eq!(source.verdict(), None, "a restarted shell knows nothing");
        // Limits on without timerd: still nothing to go by.
        source.estimated_times_changed(parental_snapshot(false, true, None), T0);
        assert_eq!(source.verdict(), None);

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0);
        assert_eq!(source.verdict(), Some(false));
        // Lost before the limit: neither reached nor known to be clear.
        source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 1);
        assert_eq!(source.verdict(), None);
        source.estimated_times_changed(parental_snapshot(true, false, None), T0 + 2);
        assert_eq!(source.verdict(), Some(false), "limits are off");
    }

    #[test]
    fn parental_limit_verdict_holds_from_the_limit_until_its_release() {
        for release in [
            parental_snapshot(true, true, Some(T0 + 300)),
            parental_snapshot(true, true, None),
            parental_snapshot(true, false, None),
        ] {
            let mut source =
                ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
            source.poll(T0 + 100);
            assert_eq!(source.verdict(), Some(true));
            source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 101);
            source.poll(T0 + 101);
            assert_eq!(source.verdict(), Some(true), "timerd lost after the limit");
            source.estimated_times_changed(release, T0 + 102);
            source.poll(T0 + 102);
            assert_eq!(source.verdict(), Some(false));
        }
    }

    #[test]
    fn parental_limit_reaches_the_compositor_before_the_lock() {
        let (mut hooks, _) = recorded();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (verdicts, locks) = (calls.clone(), calls.clone());
        hooks.parental_lock = Rc::new(move |locked| {
            verdicts.borrow_mut().push(format!("parental {locked}"));
            true
        });
        hooks.lock = Rc::new(move || locks.borrow_mut().push("lock".into()));
        let mut source = ParentalLimitSource::new(NO_MALCONTENT_FEED);
        let mut resident = None;

        parental_tick(&mut source, &hooks, &mut resident, T0);
        assert!(
            calls.borrow().is_empty(),
            "an unknown verdict sends nothing"
        );

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 100);
        source.estimated_times_changed(parental_snapshot(true, false, None), T0 + 101);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 101);
        assert_eq!(
            calls.borrow().as_slice(),
            ["parental true", "lock", "parental false"]
        );
    }

    #[test]
    fn parental_limit_shield_follows_the_verdict_even_if_it_cannot_be_sent() {
        let (mut hooks, _) = recorded();
        let shown = Rc::new(RefCell::new(Vec::new()));
        let seen = shown.clone();
        hooks.parental_shield = Rc::new(move |reached| seen.borrow_mut().push(reached));
        hooks.parental_lock = Rc::new(|_| false);
        let mut source = ParentalLimitSource::new(NO_MALCONTENT_FEED);
        let mut resident = None;

        parental_tick(&mut source, &hooks, &mut resident, T0);
        assert!(shown.borrow().is_empty(), "no verdict changes nothing");

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 99);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 100);
        // Losing timerd keeps the limit, and the shield.
        source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 101);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 101);
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 300)), T0 + 102);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 102);
        assert_eq!(*shown.borrow(), [false, true, true, false]);
    }

    #[test]
    fn parental_limit_unconfirmed_verdict_is_retried_soon() {
        let (mut hooks, _) = recorded();
        let source = ParentalLimitSource::new(NO_MALCONTENT_FEED);
        hooks.parental_lock = Rc::new(|_| false);
        assert!(
            enforce_parental_limit(&hooks, source.verdict()),
            "nothing to send"
        );
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0)));
        source.poll(T0);
        assert!(!enforce_parental_limit(&hooks, source.verdict()));
        let now = Duration::from_secs(T0 as u64);
        let soon = Duration::from_millis(1050);
        assert_eq!(
            parental_screen_tick_delay(now, SCREEN_TIME_POLL, &source, false),
            soon
        );
        assert!(parental_screen_tick_delay(now, SCREEN_TIME_POLL, &source, true) > soon);
    }

    #[test]
    fn parental_limit_locks_the_screen_once_at_the_limit_not_at_the_warning() {
        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut resident = None;

        parental_tick(&mut source, &hooks, &mut resident, T0 + 40);
        assert!(resident.is_some(), "the warning is on screen");
        assert_eq!(seen.locks.get(), 0);

        parental_tick(&mut source, &hooks, &mut resident, T0 + 100);
        assert_eq!(seen.locks.get(), 1);

        for now_secs in [T0 + 101, T0 + 130, T0 + 1000] {
            parental_tick(&mut source, &hooks, &mut resident, now_secs);
        }
        assert_eq!(seen.locks.get(), 1);
    }

    #[test]
    fn parental_limit_release_does_not_lock_and_the_extended_deadline_locks_again() {
        // Limits switched off, or no limit any more: nothing locks later.
        for release in [
            parental_snapshot(true, false, None),
            parental_snapshot(true, true, None),
        ] {
            let (hooks, seen) = recorded();
            let mut source =
                ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
            let mut resident = None;
            parental_tick(&mut source, &hooks, &mut resident, T0 + 100);
            source.estimated_times_changed(release, T0 + 101);
            parental_tick(&mut source, &hooks, &mut resident, T0 + 101);
            parental_tick(&mut source, &hooks, &mut resident, T0 + 500);
            assert_eq!(seen.locks.get(), 1, "{release:?}");
        }

        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut resident = None;
        parental_tick(&mut source, &hooks, &mut resident, T0 + 100);
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 300)), T0 + 101);
        for now_secs in [T0 + 101, T0 + 240, T0 + 299] {
            parental_tick(&mut source, &hooks, &mut resident, now_secs);
            assert_eq!(seen.locks.get(), 1);
        }
        parental_tick(&mut source, &hooks, &mut resident, T0 + 300);
        assert_eq!(seen.locks.get(), 2);
    }

    #[test]
    fn parental_limit_already_passed_at_session_start_locks_on_the_first_poll() {
        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 - 100)));
        let mut resident = None;

        parental_tick(&mut source, &hooks, &mut resident, T0);

        assert_eq!(seen.locks.get(), 1);
    }

    #[test]
    fn parental_limit_losing_timerd_after_the_limit_does_not_lock_again() {
        let (hooks, seen) = recorded();
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        let mut resident = None;
        parental_tick(&mut source, &hooks, &mut resident, T0 + 100);

        source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 101);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 101);
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0 + 102);
        parental_tick(&mut source, &hooks, &mut resident, T0 + 102);

        assert_eq!(seen.locks.get(), 1);
    }

    #[test]
    fn parental_limit_falls_back_when_timerd_is_absent_or_disabled() {
        let mut source = ParentalLimitSource::new(parental_snapshot(false, true, Some(T0 + 100)));
        assert_eq!(source.state(), ParentalLimitState::Disabled);
        assert!(source.poll(T0 + 40).is_empty());

        source.estimated_times_changed(parental_snapshot(true, false, Some(T0 + 100)), T0 + 40);
        assert_eq!(source.state(), ParentalLimitState::Disabled);
        assert!(source.poll(T0 + 100).is_empty());
    }

    #[test]
    fn parental_limit_warns_again_when_limits_or_timerd_return() {
        for gone in [
            parental_snapshot(true, false, Some(T0 + 100)),
            parental_snapshot(true, false, None),
            parental_snapshot(false, true, Some(T0 + 100)),
            parental_snapshot(false, true, None),
            parental_snapshot(true, true, None),
        ] {
            let limit = parental_snapshot(true, true, Some(T0 + 100));
            let mut source = ParentalLimitSource::new(limit);
            assert_eq!(
                source.poll(T0 + 40),
                vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
            );

            source.estimated_times_changed(gone, T0 + 45);
            assert_eq!(
                source.poll(T0 + 45),
                vec![ParentalLimitEvent::NoticeCleared],
                "{gone:?}"
            );

            source.estimated_times_changed(limit, T0 + 50);
            assert_eq!(
                source.poll(T0 + 50),
                vec![ParentalLimitEvent::Warning { remaining_secs: 50 }],
                "{gone:?}"
            );
            assert!(source.poll(T0 + 51).is_empty());
        }
    }

    #[test]
    fn parental_limit_keeps_warning_across_a_blip_between_polls() {
        let limit = parental_snapshot(true, true, Some(T0 + 100));
        let mut source = ParentalLimitSource::new(limit);
        source.poll(T0 + 40);

        source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 45);
        source.estimated_times_changed(limit, T0 + 45);

        assert!(
            source.poll(T0 + 45).is_empty(),
            "the warning never left the screen, so it is neither cleared nor reposted"
        );
    }

    #[test]
    fn parental_limit_estimate_changes_inside_the_window_do_not_warn_again() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 40);

        for limit in [T0 + 101, T0 + 99, T0 + 105] {
            source.estimated_times_changed(parental_snapshot(true, true, Some(limit)), T0 + 45);
            assert!(source.poll(T0 + 45).is_empty(), "{limit}");
        }
        assert_eq!(
            source.next_wakeup_delay(T0 + 45),
            Some(Duration::from_secs(60)),
            "the next wake-up is the new deadline"
        );

        // Leaving the window clears the notice; crossing back in warns anew.
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 200)), T0 + 46);
        assert_eq!(
            source.poll(T0 + 46),
            vec![ParentalLimitEvent::NoticeCleared]
        );
        assert_eq!(
            source.poll(T0 + 140),
            vec![ParentalLimitEvent::Warning { remaining_secs: 60 }]
        );
    }

    #[test]
    fn parental_limit_locks_when_timerd_disappears_after_an_unpolled_deadline() {
        for (last_poll, now) in [(T0 + 40, T0 + 100), (T0, T0 + 5000)] {
            for limit_while_absent in [None, Some(T0 + 9000)] {
                let mut source =
                    ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
                source.poll(last_poll);

                source.estimated_times_changed(
                    parental_snapshot(false, true, limit_while_absent),
                    now,
                );

                assert_eq!(source.state(), ParentalLimitState::ParentalLimitReached);
                assert!(!source.unlock_allowed());
                assert_eq!(
                    source.poll(now),
                    vec![ParentalLimitEvent::ParentalLimitReached]
                );
                assert!(source.poll(now + 1).is_empty());
            }
        }

        // Before the deadline there is no lock to keep: GNOME falls back to
        // the wellbeing limits when timerd is absent.
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 99);
        assert_eq!(source.state(), ParentalLimitState::Disabled);
        assert!(source.poll(T0 + 100).is_empty());
    }

    #[test]
    fn parental_limit_extension_after_an_unpolled_deadline_does_not_lock() {
        for extension in [
            parental_snapshot(true, true, Some(T0 + 500)),
            parental_snapshot(true, true, None),
            parental_snapshot(true, false, None),
        ] {
            let mut source =
                ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
            source.estimated_times_changed(extension, T0 + 110);
            assert!(source.unlock_allowed(), "{extension:?}");
            assert!(source.poll(T0 + 110).is_empty(), "{extension:?}");
        }
    }

    #[test]
    fn parental_limit_short_extension_warns_and_can_lock_again() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);

        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 130)), T0 + 101);
        assert_eq!(
            source.poll(T0 + 101),
            vec![ParentalLimitEvent::Warning { remaining_secs: 29 }],
            "the warning takes over the reached notice in place"
        );

        // A lock entered after a release is announced even if nothing polled
        // while the session was released.
        source.poll(T0 + 130);
        source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 140)), T0 + 131);
        assert_eq!(
            source.poll(T0 + 140),
            vec![ParentalLimitEvent::ParentalLimitReached]
        );
        assert!(!source.unlock_allowed());
    }

    #[test]
    fn parental_limit_refused_estimate_does_not_lower_the_extension_baseline() {
        let mut source = ParentalLimitSource::new(parental_snapshot(true, true, Some(T0 + 100)));
        source.poll(T0 + 100);

        // The wall clock is stepped back while locked.
        for limit in [T0 + 90, T0 + 100] {
            source.estimated_times_changed(parental_snapshot(true, true, Some(limit)), T0 + 50);
            assert!(!source.unlock_allowed(), "{limit}");
        }
    }

    #[test]
    fn parental_limit_logs_each_loss_of_timerd_once() {
        // No feed has been consulted yet: nothing is known to be wrong.
        let mut source = ParentalLimitSource::new(NO_MALCONTENT_FEED);
        assert!(!source.fallback_logged());

        source.estimated_times_changed(parental_snapshot(true, false, None), T0);
        assert!(!source.fallback_logged(), "limits off is not a fault");
        source.estimated_times_changed(parental_snapshot(false, false, None), T0);
        assert!(!source.fallback_logged(), "nobody needs timerd");

        for _ in 0..2 {
            source.estimated_times_changed(parental_snapshot(true, true, Some(T0 + 100)), T0);
            assert!(!source.fallback_logged(), "a returning timerd re-arms it");
            source.estimated_times_changed(parental_snapshot(false, true, None), T0 + 1);
            assert!(source.fallback_logged(), "a real loss is logged");
        }

        assert!(
            ParentalLimitSource::new(parental_snapshot(false, true, None)).fallback_logged(),
            "timerd absent from the start with limits enabled is logged"
        );
    }

    #[test]
    fn history_round_trip_matches_gnome_field_names() {
        let ts = vec![
            tr(UserState::Inactive, UserState::Active, T0),
            tr(UserState::Active, UserState::Inactive, T0 + 60),
        ];
        let text = render_history(&ts);
        assert!(text.contains("\"oldState\""), "{text}");
        assert!(text.contains("\"newState\""), "{text}");
        assert!(text.contains("\"wallTimeSecs\""), "{text}");
        assert_eq!(parse_history(&text).unwrap(), ts);
    }

    #[test]
    fn history_rejects_malformed_entries() {
        for (name, body) in [
            ("not json", "nope"),
            ("not array", "{}"),
            ("not object", "[1]"),
            (
                "bad state",
                r#"[{"oldState":2,"newState":1,"wallTimeSecs":5}]"#,
            ),
            (
                "equal states",
                r#"[{"oldState":1,"newState":1,"wallTimeSecs":5}]"#,
            ),
            ("missing key", r#"[{"oldState":0,"newState":1}]"#),
            (
                "float time",
                r#"[{"oldState":0,"newState":1,"wallTimeSecs":1.5}]"#,
            ),
            (
                "decreasing time",
                r#"[{"oldState":0,"newState":1,"wallTimeSecs":9},{"oldState":1,"newState":0,"wallTimeSecs":8}]"#,
            ),
        ] {
            assert!(
                matches!(parse_history(body), Err(HistoryError::Corrupt(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn retention_drops_future_and_ancient_entries_but_keeps_newest() {
        let now = T0;
        let ancient = tr(
            UserState::Inactive,
            UserState::Active,
            now - HISTORY_THRESHOLD_SECONDS - 1,
        );
        let recent = tr(UserState::Active, UserState::Inactive, now - 10);
        let future = tr(UserState::Inactive, UserState::Active, now + 60);
        assert!(!keep_transition(&ancient, 0, 3, now));
        assert!(keep_transition(&recent, 1, 3, now));
        assert!(!keep_transition(&future, 2, 3, now));
        // The newest entry survives even when ancient: it seeds the open interval.
        assert!(keep_transition(&ancient, 0, 1, now));
    }

    #[test]
    fn equal_time_cancelling_pairs_collapse_like_gnome() {
        // A mid-history on/off toggle within one second drops the first edge.
        let mut ts = vec![
            tr(UserState::Inactive, UserState::Active, T0 - 100),
            tr(UserState::Active, UserState::Inactive, T0),
            tr(UserState::Inactive, UserState::Active, T0),
            tr(UserState::Active, UserState::Inactive, T0 + 5),
        ];
        collapse_equal_time_pairs(&mut ts);
        assert_eq!(
            ts,
            vec![
                tr(UserState::Inactive, UserState::Active, T0 - 100),
                tr(UserState::Inactive, UserState::Active, T0),
                tr(UserState::Active, UserState::Inactive, T0 + 5),
            ]
        );
        // A leading close left behind by the collapse is dropped: it would
        // otherwise count the whole day as active.
        let mut ts = vec![
            tr(UserState::Inactive, UserState::Active, T0),
            tr(UserState::Active, UserState::Inactive, T0),
            tr(UserState::Inactive, UserState::Active, T0 + 600),
        ];
        collapse_equal_time_pairs(&mut ts);
        assert_eq!(
            ts,
            vec![tr(UserState::Inactive, UserState::Active, T0 + 600)]
        );
    }

    #[test]
    fn day_boundary_is_3am_local() {
        let tz = jiff::tz::TimeZone::UTC;
        // 2026-10-10 02:00 UTC belongs to the day starting 2026-10-09 03:00.
        let early = jiff::civil::date(2026, 10, 10)
            .at(2, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        let (today, tomorrow) = start_of_today_in(&tz, early);
        let expect_today = jiff::civil::date(2026, 10, 9)
            .at(3, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        let expect_tomorrow = jiff::civil::date(2026, 10, 10)
            .at(3, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        assert_eq!((today, tomorrow), (expect_today, expect_tomorrow));
        // Noon belongs to the same civil day's 03:00 start.
        let noon = jiff::civil::date(2026, 10, 10)
            .at(12, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        assert_eq!(start_of_today_in(&tz, noon).0, expect_tomorrow);
    }

    #[test]
    fn proof_session_zone_keeps_the_day_across_the_utc_3am_boundary() {
        // PR #1214's gtk-shell job began at 02:34 UTC; in UTC its
        // both-fade-2000 bracket straddled 03:00 and the day turned inside
        // it. scripts/lib/proof-session-tz.py runs such a proof in `<-11>11`.
        let at = |hour, minute, second| {
            jiff::civil::date(2026, 11, 21)
                .at(hour, minute, second, 0)
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .unwrap()
                .timestamp()
                .as_second()
        };
        let utc = jiff::tz::TimeZone::UTC;
        assert_ne!(
            start_of_today_in(&utc, at(2, 59, 59)).0,
            start_of_today_in(&utc, at(3, 0, 1)).0
        );
        let proof = jiff::tz::TimeZone::posix("<-11>11").unwrap();
        let day = start_of_today_in(&proof, at(2, 34, 0)).0;
        for t in (at(2, 34, 0)..=at(8, 34, 0)).step_by(60) {
            assert_eq!(start_of_today_in(&proof, t).0, day);
        }
    }

    #[test]
    fn active_time_counts_open_and_partial_intervals() {
        // Active [T0-100, T0-40], then open from T0-10; day starts at T0-50.
        let ts = vec![
            tr(UserState::Inactive, UserState::Active, T0 - 100),
            tr(UserState::Active, UserState::Inactive, T0 - 40),
            tr(UserState::Inactive, UserState::Active, T0 - 10),
        ];
        // Closed slice today: T0-50..T0-40 = 10; open slice: T0-10..T0 = 10.
        assert_eq!(active_time_today(&ts, T0, T0 - 50), 20);
        // A first transition ending a pre-dawn interval counts from the boundary.
        let ts = vec![tr(UserState::Active, UserState::Inactive, T0 - 30)];
        assert_eq!(active_time_today(&ts, T0, T0 - 50), 20);
        assert_eq!(active_time_today(&[], T0, T0 - 50), 0);
    }

    #[test]
    fn limit_reached_at_pins_the_crossing_second() {
        let ts = vec![
            tr(UserState::Inactive, UserState::Active, T0 - 100),
            tr(UserState::Active, UserState::Inactive, T0 - 40),
            tr(UserState::Inactive, UserState::Active, T0 - 10),
        ];
        // 10 s closed today + open from T0-10: a 15 s limit hits at T0-5.
        assert_eq!(limit_reached_at(&ts, T0, 15, T0 - 50), T0 - 5);
        assert_eq!(limit_reached_at(&ts, T0, 10_000, T0 - 50), 0);
    }

    fn tracker_in(dir: &std::path::Path) -> ScreenTimeTracker {
        ScreenTimeTracker::new(
            ScreenTimeSettings::default(),
            HistoryStore::new(dir.join("session-active-history.json")),
        )
    }

    #[test]
    fn tracker_records_startup_idle_and_shutdown_edges() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        let poll = tracker.poll(at(T0, 1000), true);
        assert!(poll.stored.is_ok());
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        // Idle edge then back to active.
        tracker.poll(at(T0 + 30, 1030), false);
        tracker.poll(at(T0 + 60, 1060), true);
        let ts = tracker.store().transitions().to_vec();
        assert_eq!(
            ts,
            vec![
                tr(UserState::Inactive, UserState::Active, T0),
                tr(UserState::Active, UserState::Inactive, T0 + 30),
                tr(UserState::Inactive, UserState::Active, T0 + 60),
            ]
        );
        tracker.shutdown(T0 + 90).unwrap();
        let ts = tracker.store().transitions().to_vec();
        assert_eq!(ts.last().unwrap().new_state, UserState::Inactive);
        // The flushed file parses back identically (restart persistence).
        let text = std::fs::read_to_string(dir.path().join("session-active-history.json")).unwrap();
        assert_eq!(parse_history(&text).unwrap(), ts);
    }

    #[test]
    fn disabling_history_deletes_the_file_and_stops_recording() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.poll(at(T0, 1000), true);
        assert!(dir.path().join("session-active-history.json").exists());
        tracker.set_settings(ScreenTimeSettings {
            history_enabled: false,
            ..Default::default()
        });
        let poll = tracker.poll(at(T0 + 30, 1030), true);
        assert!(poll.stored.is_ok());
        assert_eq!(tracker.state(), TimeLimitsState::Disabled);
        assert!(!dir.path().join("session-active-history.json").exists());
        assert!(tracker.store().transitions().is_empty());
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::StateChanged(TimeLimitsState::Disabled)));
    }

    #[test]
    fn suspend_gap_is_backdated_to_inactive() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.poll(at(T0, 1000), true);
        // Wall jumps 10 min with no monotonic advance: suspend.
        tracker.poll(at(T0 + 600, 1030), true);
        assert_eq!(tracker.user_state(), UserState::Active);
        // The suspend lands in the startup second, so the startup edge and
        // the backdated close cancel out; only the resume edge survives.
        assert_eq!(
            tracker.store().transitions(),
            &[tr(UserState::Inactive, UserState::Active, T0 + 600)]
        );
    }

    #[test]
    fn small_clock_step_adjusts_stored_times() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.poll(at(T0, 1000), true);
        tracker.poll(at(T0 + 30, 1030), false);
        // Wall jumps 60 s with no monotonic advance: below the suspend
        // threshold, so every stored time shifts forward 60 s.
        tracker.poll(at(T0 + 90, 1030), false);
        let ts = tracker.store().transitions().to_vec();
        assert_eq!(ts[0].wall_time_secs, T0 + 60);
        assert_eq!(ts[1].wall_time_secs, T0 + 90);
    }

    #[test]
    fn sub_second_poll_jitter_never_shifts_history() {
        // The beta.3 upgrade regression: the monotonic base starts with the
        // process, 850 ms into a wall second. The startup tick lands late in
        // a wall second while scheduled ticks land 50 ms in, so floored
        // whole-second readings disagreed on `wall - mono` by one and every
        // stored entry moved by a second with no clock step at all.
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        let sample = |mono_ms: i64| ClockSample {
            wall_ms: T0 * 1000 + 850 + mono_ms,
            mono_ms,
        };
        // Startup at wall .950, then a scheduled tick at wall .050.
        tracker.poll(sample(100), true);
        tracker.poll(sample(29_200), false);
        let before = tracker.store().transitions().to_vec();
        assert_eq!(
            before,
            vec![
                tr(UserState::Inactive, UserState::Active, T0),
                tr(UserState::Active, UserState::Inactive, T0 + 30),
            ]
        );
        // Scheduled ticks at .050 and settings-triggered ticks at any phase.
        for mono_ms in [59_200, 61_149, 62_150, 75_549, 89_200, 90_148, 119_200] {
            tracker.poll(sample(mono_ms), false);
            assert_eq!(
                tracker.store().transitions(),
                before.as_slice(),
                "tick at mono {mono_ms} ms"
            );
        }
    }

    #[test]
    fn real_clock_step_of_n_seconds_still_shifts_history() {
        for step in [1_i64, -1, 2, 7, -45, 119] {
            let dir = tempfile::tempdir().unwrap();
            let mut tracker = tracker_in(dir.path());
            // Startup mid-second, as the beta.3 startup tick did.
            tracker.poll(
                ClockSample {
                    wall_ms: T0 * 1000 + 950,
                    mono_ms: 1_000_000,
                },
                true,
            );
            tracker.poll(
                ClockSample {
                    wall_ms: (T0 + 30) * 1000 + 50,
                    mono_ms: 1_029_100,
                },
                false,
            );
            // Wall steps by `step` seconds between two scheduled ticks.
            tracker.poll(
                ClockSample {
                    wall_ms: (T0 + 60 + step) * 1000 + 50,
                    mono_ms: 1_059_100,
                },
                false,
            );
            assert_eq!(
                tracker.store().transitions(),
                &[
                    tr(UserState::Inactive, UserState::Active, T0 + step),
                    tr(UserState::Active, UserState::Inactive, T0 + 30 + step),
                ],
                "step {step}"
            );
            let on_disk = std::fs::read_to_string(dir.path().join("session-active-history.json"));
            assert_eq!(
                parse_history(&on_disk.unwrap()).unwrap(),
                tracker.store().transitions(),
                "step {step} is persisted"
            );
            // The baseline moved with the step: later ticks do not re-apply it.
            tracker.poll(
                ClockSample {
                    wall_ms: (T0 + 90 + step) * 1000 + 50,
                    mono_ms: 1_089_100,
                },
                false,
            );
            assert_eq!(tracker.store().transitions()[0].wall_time_secs, T0 + step);
        }
    }

    #[test]
    fn sub_threshold_steps_accumulate_into_one_whole_second_shift() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.poll(at(T0, 1000), true);
        // Two 600 ms steps: the first is below the threshold, the second
        // brings the pending offset change to 1.2 s, applied as one second.
        tracker.poll(
            ClockSample {
                wall_ms: (T0 + 30) * 1000 + 600,
                mono_ms: 1_030_000,
            },
            true,
        );
        assert_eq!(tracker.store().transitions()[0].wall_time_secs, T0);
        tracker.poll(
            ClockSample {
                wall_ms: (T0 + 61) * 1000 + 200,
                mono_ms: 1_060_000,
            },
            true,
        );
        assert_eq!(tracker.store().transitions()[0].wall_time_secs, T0 + 1);
    }

    fn limit_tracker(dir: &std::path::Path, today: i64, limit: i64) -> ScreenTimeTracker {
        // Seed history on disk: active since 03:00 today.
        std::fs::write(
            dir.join("session-active-history.json"),
            render_history(&[tr(UserState::Inactive, UserState::Active, today)]),
        )
        .unwrap();
        ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                daily_limit_enabled: true,
                daily_limit_secs: limit,
                grayscale: true,
                ..ScreenTimeSettings::default()
            },
            HistoryStore::new(dir.join("session-active-history.json")),
        )
    }

    fn upcoming(events: &[ScreenTimeEvent]) -> bool {
        events
            .iter()
            .any(|e| matches!(e, ScreenTimeEvent::LimitUpcoming { .. }))
    }

    #[test]
    fn limit_warns_at_exactly_ten_minutes_then_reaches_then_clears_next_day() {
        let dir = tempfile::tempdir().unwrap();
        let (today, tomorrow) = start_of_today_in(&jiff::tz::TimeZone::system(), T0);
        let mut tracker = limit_tracker(dir.path(), today, T0 - today + 900);
        // 15 min left: GNOME schedules the warning, it posts nothing yet.
        assert!(!upcoming(&tracker.poll(at(T0, 1000), true).events));
        assert!(!upcoming(&tracker.poll(at(T0 + 299, 1299), true).events));
        // Exactly 600 s left (`Math.ceil(remainingSecs) === timeoutLimit`).
        let poll = tracker.poll(at(T0 + 300, 1300), true);
        assert!(
            poll.events.contains(&ScreenTimeEvent::LimitUpcoming {
                remaining_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS
            }),
            "{:?}",
            poll.events
        );
        // Any other remaining time posts nothing, re-polls included.
        assert!(!upcoming(&tracker.poll(at(T0 + 300, 1300), true).events));
        assert!(!upcoming(&tracker.poll(at(T0 + 301, 1301), true).events));
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        let poll = tracker.poll(at(T0 + 900, 1900), true);
        assert!(poll.events.contains(&ScreenTimeEvent::LimitReached));
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(true)));
        assert!(!poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        // Reaching the limit twice must not re-fire the one-shot notices.
        let poll = tracker.poll(at(T0 + 950, 1950), true);
        assert!(!poll.events.contains(&ScreenTimeEvent::LimitReached));
        // After 03:00 the next day the limit resets to Active and, with
        // over 10 min left again, GNOME destroys the notification.
        let poll = tracker.poll(at(tomorrow + 10, 1950 + (tomorrow + 10 - (T0 + 950))), true);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(false)));
        assert!(poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
    }

    #[test]
    fn limit_at_or_under_ten_minutes_gets_no_warning() {
        // GNOME only warns at exactly 600 s left, so a fresh 2 min (or
        // 10 s) limit goes straight to "Reached".
        let dir = tempfile::tempdir().unwrap();
        let (today, _) = start_of_today_in(&jiff::tz::TimeZone::system(), T0);
        let mut tracker = limit_tracker(dir.path(), today, T0 - today + 120);
        for (wall, mono) in [(T0, 1000), (T0 + 60, 1060), (T0 + 119, 1119)] {
            assert!(!upcoming(&tracker.poll(at(wall, mono), true).events));
        }
        let poll = tracker.poll(at(T0 + 120, 1120), true);
        assert!(poll.events.contains(&ScreenTimeEvent::LimitReached));
        assert!(!upcoming(&poll.events));
    }

    #[test]
    fn turning_the_limit_off_removes_the_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (today, _) = start_of_today_in(&jiff::tz::TimeZone::system(), T0);
        let mut tracker = limit_tracker(dir.path(), today, T0 - today + 10);
        tracker.poll(at(T0, 1000), true);
        let poll = tracker.poll(at(T0 + 10, 1010), true);
        assert!(poll.events.contains(&ScreenTimeEvent::LimitReached));
        let mut settings = tracker.settings();
        settings.daily_limit_enabled = false;
        tracker.set_settings(settings);
        let poll = tracker.poll(at(T0 + 11, 1011), true);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        // Removed once; nothing more to remove.
        let poll = tracker.poll(at(T0 + 12, 1012), true);
        assert!(!poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        // Disabling history destroys the source too.
        settings.daily_limit_enabled = true;
        tracker.set_settings(settings);
        assert!(tracker
            .poll(at(T0 + 13, 1013), true)
            .events
            .contains(&ScreenTimeEvent::LimitReached));
        settings.history_enabled = false;
        tracker.set_settings(settings);
        assert!(tracker
            .poll(at(T0 + 14, 1014), true)
            .events
            .contains(&ScreenTimeEvent::LimitNoticeCleared));
    }

    #[test]
    fn corrupt_history_is_reported_and_not_fabricated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-active-history.json");
        std::fs::write(&path, r#"[{"oldState":0}]"#).unwrap();
        let mut tracker = tracker_in(dir.path());
        let poll = tracker.poll(at(T0, 1000), true);
        assert!(matches!(poll.loaded, Some(Err(HistoryError::Corrupt(_)))));
        // The tracker starts clean (startup edge only); the store then
        // replaces the corrupt bytes atomically with valid history.
        assert_eq!(tracker.store().transitions().len(), 1);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(parse_history(&text).unwrap(), tracker.store().transitions());
    }

    fn eyesight() -> (BreakType, BreakTypeSettings) {
        (BreakType::Eyesight, BreakType::Eyesight.defaults())
    }

    fn break_service(now: i64) -> BreakService {
        let mut service = BreakService::new();
        service.manager.set_selected(&[eyesight()], now);
        service
    }

    fn has_title(events: &[BreakUiEvent], title: &str) -> bool {
        events
            .iter()
            .any(|e| matches!(e, BreakUiEvent::Notify(n) if n.title == title))
    }

    #[test]
    fn break_flows_from_due_through_overdue() {
        let mut service = break_service(T0);
        // Eyesight defaults: interval 1200 s. Still active beforehand.
        let events = service.poll(T0 + 100, 0);
        assert_eq!(service.manager.state(), BreakState::Active);
        assert!(!events.iter().any(|e| matches!(e, BreakUiEvent::Notify(_))));
        // Due at T0+1200 with the exact GNOME strings and actions.
        let events = service.poll(T0 + 1200, 0);
        assert_eq!(service.manager.state(), BreakState::BreakDue);
        let notice = events
            .iter()
            .find_map(|e| match e {
                BreakUiEvent::Notify(n) => Some(n),
                _ => None,
            })
            .expect("due notice");
        assert_eq!(notice.title, "Time for an Eyesight Break");
        assert_eq!(
            notice.body,
            "Take a break from the screen. Look at least 6 meters away for at least 20 seconds"
        );
        assert!(notice.urgent && notice.allow_delay && !notice.allow_skip && notice.allow_take);
        // 60 s later the overdue notice replaces it (overdue toggle is on).
        let events = service.poll(T0 + 1261, 0);
        assert!(has_title(&events, "Break Overdue"), "{events:?}");
    }

    #[test]
    fn break_upcoming_countdown_and_take_cycle() {
        let (t, mut cfg) = eyesight();
        cfg.notify_upcoming = true;
        cfg.countdown = true;
        let mut service = BreakService::new();
        service.manager.set_selected(&[(t, cfg)], T0);
        // 2 min before due: upcoming notice with Delay + Skip.
        let events = service.poll(T0 + 1080, 0);
        let notice = events
            .iter()
            .find_map(|e| match e {
                BreakUiEvent::Notify(n) => Some(n),
                _ => None,
            })
            .expect("upcoming notice");
        assert_eq!(notice.title, "Eyesight Break Soon");
        assert!(notice.allow_delay && notice.allow_skip && !notice.allow_take);
        // 60 s before due: the prominent countdown starts.
        let events = service.poll(T0 + 1141, 0);
        assert!(
            events.iter().any(|e| matches!(
                e,
                BreakUiEvent::StartCountdown { due_in_secs, .. } if *due_in_secs == 59
            )),
            "{events:?}"
        );
        assert_eq!(countdown_text(59), "Break in 59 seconds");
        assert_eq!(countdown_text(1), "Break in 1 second");
    }

    #[test]
    fn idle_break_fades_completes_and_sounds() {
        let mut service = break_service(T0);
        // Idle past the due time: the break starts, fading the screen.
        let events = service.poll(T0 + 1210, 60);
        assert_eq!(service.manager.state(), BreakState::InBreak);
        assert!(
            events.contains(&BreakUiEvent::FadeScreen(true)),
            "{events:?}"
        );
        assert!(
            has_title(&events, "Eyesight Break in Progress"),
            "{events:?}"
        );
        // 20 s idle counts as taking the eyesight break: back active, the
        // fade lifts, the notice dismisses and the complete sound plays.
        let events = service.poll(T0 + 1240, 0);
        assert_eq!(service.manager.state(), BreakState::Active);
        assert!(
            events.contains(&BreakUiEvent::FadeScreen(false)),
            "{events:?}"
        );
        assert!(events.contains(&BreakUiEvent::DismissNotice), "{events:?}");
        assert!(
            events.contains(&BreakUiEvent::PlayCompleteSound),
            "{events:?}"
        );
    }

    fn movement_service(now: i64) -> BreakService {
        let mut service = BreakService::new();
        service.manager.set_selected(
            &[(BreakType::Movement, BreakType::Movement.defaults())],
            now,
        );
        service
    }

    fn first_notice(events: &[BreakUiEvent]) -> &Notice {
        events
            .iter()
            .find_map(|e| match e {
                BreakUiEvent::Notify(n) => Some(n),
                _ => None,
            })
            .expect("a notice")
    }

    #[test]
    fn movement_break_upcoming_then_due_with_gnome_strings() {
        // Movement defaults: interval 1800 s, upcoming notice on.
        let mut service = movement_service(T0);
        let events = service.poll(T0 + 1680, 0);
        let notice = first_notice(&events);
        assert_eq!(notice.title, "Movement Break Soon");
        assert!(notice.allow_delay && notice.allow_skip && !notice.allow_take);
        let events = service.poll(T0 + 1800, 0);
        assert_eq!(service.manager.state(), BreakState::BreakDue);
        let notice = first_notice(&events);
        assert_eq!(notice.title, "Time for a Movement Break");
        assert_eq!(
            notice.body,
            "Take a break from the device and move around for 5 minutes"
        );
        assert!(notice.urgent && notice.allow_delay && !notice.allow_skip && notice.allow_take);
    }

    #[test]
    fn movement_break_completes_after_five_minutes_idle() {
        let mut service = movement_service(T0);
        // Idle through the due time: the break starts and fades the screen.
        let events = service.poll(T0 + 1810, 60);
        assert_eq!(service.manager.state(), BreakState::InBreak);
        assert!(
            events.contains(&BreakUiEvent::FadeScreen(true)),
            "{events:?}"
        );
        assert!(
            has_title(&events, "Movement Break in Progress"),
            "{events:?}"
        );
        // Still idle 40 s in: the break is still in progress.
        service.poll(T0 + 1840, 90);
        assert_eq!(service.manager.state(), BreakState::InBreak);
        // The user returns after the full 300 s: complete, unfade, sound.
        let events = service.poll(T0 + 2120, 0);
        assert_eq!(service.manager.state(), BreakState::Active);
        assert!(
            events.contains(&BreakUiEvent::FadeScreen(false)),
            "{events:?}"
        );
        assert!(events.contains(&BreakUiEvent::DismissNotice), "{events:?}");
        assert!(
            events.contains(&BreakUiEvent::PlayCompleteSound),
            "{events:?}"
        );
    }

    #[test]
    fn movement_break_cut_short_does_not_count_as_taken() {
        let mut service = movement_service(T0);
        service.poll(T0 + 1810, 60);
        assert_eq!(service.manager.state(), BreakState::InBreak);
        // The user comes back after about 50 s, far short of 5 minutes (an
        // eyesight break's 20 s would have counted).
        let events = service.poll(T0 + 1840, 0);
        assert_ne!(service.manager.state(), BreakState::Active);
        assert!(
            !events.contains(&BreakUiEvent::PlayCompleteSound),
            "{events:?}"
        );
    }

    #[test]
    fn delay_and_skip_push_the_due_time() {
        let mut service = break_service(T0);
        service.poll(T0 + 1200, 0);
        assert_eq!(service.manager.state(), BreakState::BreakDue);
        // Delay pushes this break out by delay-seconds (180 s).
        service.delay_break(T0 + 1200);
        assert_eq!(service.manager.state(), BreakState::Active);
        assert_eq!(service.manager.next_break_due_time(T0 + 1200), T0 + 1380);
        // Skip restarts the interval at now.
        service.poll(T0 + 1380, 0);
        assert_eq!(service.manager.state(), BreakState::BreakDue);
        service.skip_break(T0 + 1380);
        assert_eq!(service.manager.state(), BreakState::Active);
        assert_eq!(service.manager.next_break_due_time(T0 + 1380), T0 + 2580);
    }

    #[test]
    fn longest_due_break_wins_and_unknown_ids_are_ignored() {
        assert_eq!(BreakType::from_id("movement"), Some(BreakType::Movement));
        assert_eq!(BreakType::from_id("nap"), None);
        let mut manager = BreakManager::new();
        manager.set_selected(
            &[
                (BreakType::Eyesight, BreakType::Eyesight.defaults()),
                (BreakType::Movement, BreakType::Movement.defaults()),
            ],
            T0,
        );
        // Eyesight (1200 s) is due first and alone at T0+1200.
        assert_eq!(
            manager.get_next_break_due(T0 + 1200).0,
            Some(BreakType::Eyesight)
        );
        // Both due at T0+1800: movement wins on longer duration.
        assert_eq!(
            manager.get_next_break_due(T0 + 1800).0,
            Some(BreakType::Movement)
        );
        // Deselecting everything disables the machine.
        manager.set_selected(&[], T0 + 1800);
        assert_eq!(manager.state(), BreakState::Disabled);
    }

    #[test]
    fn lock_screen_toggle_beats_fade_and_quiet_breaks_stay_in_tray() {
        let (t, mut cfg) = eyesight();
        cfg.lock_screen = true;
        cfg.notify = false;
        let mut service = BreakService::new();
        service.manager.set_selected(&[(t, cfg)], T0);
        let events = service.poll(T0 + 1210, 60);
        assert!(events.contains(&BreakUiEvent::LockScreen), "{events:?}");
        assert!(!events.contains(&BreakUiEvent::FadeScreen(true)));
        let notice = events
            .iter()
            .find_map(|e| match e {
                BreakUiEvent::Notify(n) => Some(n),
                _ => None,
            })
            .expect("in-progress notice");
        assert!(!notice.urgent, "notify=false keeps LOW urgency");
    }

    #[test]
    fn time_spans_use_gnome_units() {
        assert_eq!(format_time_span(1), ("1 second".into(), 1));
        assert_eq!(format_time_span(90), ("1 minute".into(), 1));
        assert_eq!(format_time_span(120), ("2 minutes".into(), 2));
        assert_eq!(format_time_span(3600), ("1 hour".into(), 1));
        assert_eq!(format_time_span(90000), ("1 day".into(), 1));
        let upcoming = limit_upcoming_notice();
        assert_eq!(upcoming.title, "Screen Time Limit in 10 Minutes");
        let reached = limit_reached_notice();
        assert_eq!(reached.title, "Screen Time Limit Reached");
    }

    #[test]
    fn user_active_follows_idle_delay() {
        let delay = Duration::from_secs(300);
        assert!(is_user_active(Some(Duration::from_secs(10)), delay));
        assert!(!is_user_active(Some(Duration::from_secs(300)), delay));
        assert!(is_user_active(None, delay));
        assert!(is_user_active(
            Some(Duration::from_secs(10_000)),
            Duration::ZERO
        ));
    }

    #[test]
    fn take_break_fades_and_limit_time_tracks_state() {
        let dir = tempfile::tempdir().unwrap();
        let (today, _) = start_of_today_in(&jiff::tz::TimeZone::system(), T0);
        std::fs::write(
            dir.path().join("session-active-history.json"),
            render_history(&[tr(UserState::Inactive, UserState::Active, today)]),
        )
        .unwrap();
        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                daily_limit_enabled: true,
                daily_limit_secs: T0 - today + 60,
                grayscale: false,
                ..ScreenTimeSettings::default()
            },
            HistoryStore::new(dir.path().join("session-active-history.json")),
        );
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.daily_limit_time(T0), T0 + 60);
        assert_eq!(tracker.settings().daily_limit_secs, T0 - today + 60);

        let mut service = break_service(T0);
        assert_eq!(
            service
                .manager
                .config(BreakType::Eyesight)
                .unwrap()
                .interval_secs,
            1200
        );
        // Take with nothing due does nothing.
        assert!(service.take_break().is_empty());
        service.poll(T0 + 1200, 0);
        assert_eq!(service.manager.state(), BreakState::BreakDue);
        // Take asks the user to go idle: fade (lock toggle is off).
        assert_eq!(service.take_break(), vec![BreakUiEvent::FadeScreen(true)]);
        assert_eq!(service.manager.last_break_end_time(), T0);
    }

    #[test]
    fn helpers_tolerate_a_schema_less_session_bus_less_host() {
        assert!(history_path().ends_with("gnome-shell/session-active-history.json"));
        assert!(wall_now() > 1_700_000_000);
        let first_wall = wall_now();
        let first_mono = std::time::Instant::now();
        assert!(first_wall > 1_700_000_000);
        assert!(std::time::Instant::now() >= first_mono);
        // Bogus schemas never crash; wellbeing falls back to compiled defaults.
        assert!(!settings_schema_available("org.tuna.does.not.exist"));
        assert!(open_settings("org.tuna.does.not.exist").is_none());
        if settings_schema_available(SCREEN_TIME_SCHEMA) {
            assert!(read_screen_time_settings().daily_limit_secs >= 1);
        } else {
            assert_eq!(read_screen_time_settings(), ScreenTimeSettings::default());
        }
        for (t, _) in read_selected_breaks() {
            assert!(SUPPORTED_BREAK_TYPES.contains(&t.id()));
        }
        // Without a session bus there is no idle monitor; that must be a
        // quiet None, never a block or a crash.
        let _ = idle_time();
        let _ = session_idle_delay();
    }

    /// A break notice post: title, body, actions, urgent, replaced id, id.
    type ActionPost = (
        String,
        String,
        Vec<(String, String)>,
        bool,
        Option<u64>,
        u64,
    );
    type ActionCallbacks = HashMap<(u64, String), Rc<dyn Fn()>>;
    /// A screen-time notice post: title, body, urgent and the id it replaced.
    type NoticePost = (String, String, bool, Option<u64>);

    struct Recorded {
        posts: Rc<RefCell<Vec<NoticePost>>>,
        countdowns: Rc<RefCell<Vec<(String, f64)>>>,
        countdown_hides: Rc<Cell<u32>>,
        locks: Rc<Cell<u32>>,
        action_posts: Rc<RefCell<Vec<ActionPost>>>,
        next_id: Rc<Cell<u64>>,
        registered: Rc<RefCell<Vec<(u64, String)>>>,
        callbacks: Rc<RefCell<ActionCallbacks>>,
        dropped: Rc<RefCell<Vec<u64>>>,
        queued: Rc<RefCell<Vec<BreakActionKind>>>,
        effect_sends: Rc<RefCell<Vec<(bool, bool)>>>,
        removals: Rc<RefCell<Vec<u64>>>,
    }

    fn recording_hooks(recorded: &Recorded) -> ShellHooks {
        let posts = recorded.posts.clone();
        let countdowns = recorded.countdowns.clone();
        let countdown_hides = recorded.countdown_hides.clone();
        let locks = recorded.locks.clone();
        let action_posts = recorded.action_posts.clone();
        let next_id = recorded.next_id.clone();
        let registered = recorded.registered.clone();
        let callbacks = recorded.callbacks.clone();
        let dropped = recorded.dropped.clone();
        let queued = recorded.queued.clone();
        let effect_sends = recorded.effect_sends.clone();
        let removals = recorded.removals.clone();
        ShellHooks {
            post_notice: Rc::new({
                let next_id = next_id.clone();
                move |title, body, urgent, replaces| {
                    posts.borrow_mut().push((title, body, urgent, replaces));
                    Some(replaces.unwrap_or_else(|| {
                        next_id.set(next_id.get() + 1);
                        next_id.get()
                    }))
                }
            }),
            remove_notice: Rc::new(move |id| removals.borrow_mut().push(id)),
            show_countdown: Rc::new(move |label, progress| {
                countdowns.borrow_mut().push((label, progress));
            }),
            hide_countdown: Rc::new(move || {
                countdown_hides.set(countdown_hides.get() + 1);
            }),
            lock: Rc::new(move || {
                locks.set(locks.get() + 1);
            }),
            post_action_notice: Rc::new(move |title, body, actions, urgent, replaces| {
                let id = replaces.unwrap_or_else(|| {
                    next_id.set(next_id.get() + 1);
                    next_id.get()
                });
                action_posts
                    .borrow_mut()
                    .push((title, body, actions, urgent, replaces, id));
                Some(id)
            }),
            on_notice_action: Rc::new({
                let callbacks = callbacks.clone();
                move |id, key, handler| {
                    registered.borrow_mut().push((id, key.clone()));
                    callbacks.borrow_mut().insert((id, key), handler);
                }
            }),
            drop_notice_actions: {
                let callbacks = callbacks.clone();
                Rc::new(move |id| {
                    dropped.borrow_mut().push(id);
                    callbacks.borrow_mut().retain(|(known, _), _| *known != id);
                })
            },
            break_action: Rc::new(move |kind| {
                queued.borrow_mut().push(kind);
            }),
            effect_hook: {
                let effect_sends = effect_sends.clone();
                Rc::new(move |grayscale, fade| {
                    effect_sends.borrow_mut().push((grayscale, fade));
                    true
                })
            },
            parental_lock: Rc::new(|_| true),
            parental_shield: Rc::new(|_| {}),
        }
    }

    fn recorded() -> (ShellHooks, Recorded) {
        let hooks = Recorded {
            posts: Rc::new(RefCell::new(Vec::new())),
            countdowns: Rc::new(RefCell::new(Vec::new())),
            countdown_hides: Rc::new(Cell::new(0)),
            locks: Rc::new(Cell::new(0)),
            action_posts: Rc::new(RefCell::new(Vec::new())),
            next_id: Rc::new(Cell::new(40)),
            registered: Rc::new(RefCell::new(Vec::new())),
            callbacks: Rc::new(RefCell::new(HashMap::new())),
            dropped: Rc::new(RefCell::new(Vec::new())),
            queued: Rc::new(RefCell::new(Vec::new())),
            effect_sends: Rc::new(RefCell::new(Vec::new())),
            removals: Rc::new(RefCell::new(Vec::new())),
        };
        let shell = recording_hooks(&hooks);
        (shell, hooks)
    }

    #[test]
    fn dispatch_posts_limit_notices_with_gnome_strings_and_tracks_grayscale() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut resident = None;
        dispatch_screen_time(
            &hooks,
            &mut effect,
            &mut resident,
            &[
                ScreenTimeEvent::StateChanged(TimeLimitsState::Active),
                ScreenTimeEvent::LimitUpcoming {
                    remaining_secs: 600,
                },
            ],
        );
        assert_eq!(
            seen.posts.borrow().as_slice(),
            &[(
                "Screen Time Limit in 10 Minutes".to_string(),
                "Your screen time limit is approaching".to_string(),
                true,
                None,
            )]
        );
        let warning = resident.expect("the warning is the resident notice");
        assert!(!effect.grayscale);
        dispatch_screen_time(
            &hooks,
            &mut effect,
            &mut resident,
            &[
                ScreenTimeEvent::LimitReached,
                ScreenTimeEvent::GrayscaleChanged(true),
            ],
        );
        // GNOME's TimeLimitsNotificationSource keeps one notification and
        // updates it in place: "Reached" replaces the warning, banner and
        // list entry both, rather than queuing a second one behind it.
        assert_eq!(
            seen.posts.borrow().as_slice()[1],
            (
                "Screen Time Limit Reached".to_string(),
                "It's time to stop using the device".to_string(),
                true,
                Some(warning),
            )
        );
        assert_eq!(resident, Some(warning));
        assert!(effect.grayscale);
        dispatch_screen_time(
            &hooks,
            &mut effect,
            &mut resident,
            &[ScreenTimeEvent::GrayscaleChanged(false)],
        );
        assert!(!effect.grayscale);
        // State changes and grayscale post no notices of their own.
        assert_eq!(seen.posts.borrow().len(), 2);
        // Limit off / next day: the resident is removed outright, once.
        dispatch_screen_time(
            &hooks,
            &mut effect,
            &mut resident,
            &[
                ScreenTimeEvent::LimitNoticeCleared,
                ScreenTimeEvent::LimitNoticeCleared,
            ],
        );
        assert_eq!(seen.removals.borrow().as_slice(), &[warning]);
        assert_eq!(resident, None);
    }

    #[test]
    fn dispatch_drives_break_surfaces_and_countdown_state() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[
                BreakUiEvent::StateChanged(BreakState::BreakDue),
                BreakUiEvent::Notify(due_notice(BreakType::Eyesight, 20, true)),
                BreakUiEvent::StartCountdown {
                    break_type: BreakType::Eyesight,
                    due_in_secs: 30,
                },
            ],
        );
        // Break notices post WITH actions (plain posts stay empty). A due
        // notice allows take + delay, never skip.
        assert!(seen.posts.borrow().is_empty());
        let posted = seen.action_posts.borrow();
        assert_eq!(posted.len(), 1);
        let (title, body, actions, urgent, replaces, id) = &posted[0];
        assert!(*urgent, "GNOME posts it as Urgency.HIGH");
        assert_eq!(*replaces, None);
        assert_eq!(title, "Time for an Eyesight Break");
        assert_eq!(
            body,
            "Take a break from the screen. Look at least 6 meters away for at least 20 seconds"
        );
        assert_eq!(
            actions.as_slice(),
            &[
                ("take".to_string(), "Take".to_string()),
                ("delay".to_string(), "Delay".to_string()),
            ]
        );
        assert_eq!(resident, Some(*id));
        assert_eq!(
            seen.registered.borrow().as_slice(),
            &[(41, "take".to_string()), (41, "delay".to_string())]
        );
        drop(posted);
        assert_eq!(countdown, Some(BreakType::Eyesight));
        assert_eq!(
            seen.countdowns.borrow().as_slice(),
            &[("Break in 30 seconds".to_string(), 0.5)]
        );
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[
                BreakUiEvent::FadeScreen(true),
                BreakUiEvent::LockScreen,
                BreakUiEvent::PlayCompleteSound,
                BreakUiEvent::StopCountdown,
                BreakUiEvent::DismissNotice,
                BreakUiEvent::FadeScreen(false),
            ],
        );
        assert!(!effect.grayscale && !effect.fade);
        assert_eq!(countdown, None);
        assert_eq!(seen.locks.get(), 1);
        assert_eq!(seen.countdown_hides.get(), 1);
        // Dismissal removes the resident (GNOME destroys it), drops its
        // callbacks and clears the resident; posts stay empty.
        assert_eq!(seen.removals.borrow().as_slice(), &[41]);
        assert_eq!(seen.dropped.borrow().as_slice(), &[41]);
        assert_eq!(resident, None);
        assert!(seen.callbacks.borrow().is_empty());
        assert!(seen.posts.borrow().is_empty());
        assert_eq!(seen.action_posts.borrow().len(), 1);
    }

    #[test]
    fn stop_countdown_dispatches_hide_even_when_state_already_empty() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::StopCountdown, BreakUiEvent::StopCountdown],
        );
        assert_eq!(countdown, None);
        assert_eq!(seen.countdown_hides.get(), 2);
        assert!(seen.countdowns.borrow().is_empty());
    }

    #[test]
    fn break_action_callbacks_enqueue_take_delay_skip() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::Notify(due_notice(
                BreakType::Movement,
                20,
                true,
            ))],
        );
        assert_eq!(resident, Some(41));
        // Fire every registered callback the way the banner path does
        // after a successful bus invoke; each enqueues exactly its kind.
        for key in ["take", "delay"] {
            seen.callbacks.borrow()[&(41, key.to_string())]();
        }
        assert_eq!(
            seen.queued.borrow().as_slice(),
            &[BreakActionKind::Take, BreakActionKind::Delay]
        );
        // Denied: a due notice never allows skip, so no callback exists.
        assert!(!seen
            .callbacks
            .borrow()
            .contains_key(&(41, "skip".to_string())));
        // Denied: upcoming notices never allow take.
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::Notify(upcoming_notice(
                BreakType::Movement,
                120,
                true,
            ))],
        );
        // Updated in place: same id, and only allowed keys re-registered.
        assert_eq!(resident, Some(41));
        assert_eq!(seen.dropped.borrow().as_slice(), &[41]);
        assert!(!seen
            .callbacks
            .borrow()
            .contains_key(&(41, "take".to_string())));
        assert!(seen
            .callbacks
            .borrow()
            .contains_key(&(41, "skip".to_string())));
    }

    #[test]
    fn break_notices_update_the_resident_in_place() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::Notify(due_notice(
                BreakType::Movement,
                20,
                true,
            ))],
        );
        assert_eq!(resident, Some(41));
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::Notify(overdue_notice(90, false))],
        );
        // GNOME's BreakNotificationSource keeps one notification and
        // `set()`s it: no removal, same id, new text and urgency; the
        // old callbacks are forgotten and the new ones registered.
        assert!(seen.removals.borrow().is_empty());
        assert_eq!(seen.dropped.borrow().as_slice(), &[41]);
        assert_eq!(resident, Some(41));
        let posts = seen.action_posts.borrow();
        let (title, _, _, urgent, replaces, id) = &posts[1];
        assert_eq!(title, "Break Overdue");
        assert!(!*urgent, "notify off is Urgency.LOW");
        assert_eq!((*replaces, *id), (Some(41), 41));
        drop(posts);
        seen.callbacks.borrow()[&(41, "delay".to_string())]();
        assert_eq!(seen.queued.borrow().as_slice(), &[BreakActionKind::Delay]);
    }

    #[test]
    fn dismiss_without_a_resident_is_a_noop() {
        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        dispatch_break_ui(
            &hooks,
            &mut effect,
            &mut countdown,
            &mut resident,
            &[BreakUiEvent::DismissNotice],
        );
        assert!(seen.removals.borrow().is_empty());
        assert!(seen.dropped.borrow().is_empty());
        assert_eq!(resident, None);
    }

    #[test]
    fn disabled_manager_ignores_take_delay_and_skip() {
        let mut service = BreakService::new();
        assert_eq!(service.manager.state(), BreakState::Disabled);
        let due_before = service.manager.next_break_due_time(T0);
        assert!(service.take_break().is_empty());
        assert!(service.delay_break(T0).is_empty());
        assert!(service.skip_break(T0).is_empty());
        assert_eq!(service.manager.state(), BreakState::Disabled);
        assert_eq!(service.manager.next_break_due_time(T0), due_before);
    }

    #[test]
    fn effect_pair_consults_connection_state_even_when_unchanged() {
        let (hooks, seen) = recorded();
        let mut sent = None;
        // Initial neutral pair is also reconciled on each tick.
        let initial = EffectState {
            grayscale: false,
            fade: false,
        };
        maybe_send_effect(&hooks, &mut sent, &initial);
        maybe_send_effect(&hooks, &mut sent, &initial);
        assert_eq!(
            seen.effect_sends.borrow().as_slice(),
            &[(false, false), (false, false)]
        );
        // Each hook consult carries BOTH bools together.
        maybe_send_effect(
            &hooks,
            &mut sent,
            &EffectState {
                grayscale: true,
                fade: false,
            },
        );
        maybe_send_effect(
            &hooks,
            &mut sent,
            &EffectState {
                grayscale: true,
                fade: true,
            },
        );
        maybe_send_effect(
            &hooks,
            &mut sent,
            &EffectState {
                grayscale: true,
                fade: true,
            },
        );
        assert_eq!(
            seen.effect_sends.borrow().as_slice(),
            &[
                (false, false),
                (false, false),
                (true, false),
                (true, true),
                (true, true)
            ]
        );
        assert_eq!(
            sent,
            Some(EffectState {
                grayscale: true,
                fade: true
            })
        );
    }

    #[test]
    fn refused_pair_retries_and_accepted_pair_rechecks_connection() {
        let (mut hooks, seen) = recorded();
        let attempts = Rc::new(Cell::new(0u32));
        let gate = attempts.clone();
        let effect_sends = seen.effect_sends.clone();
        hooks.effect_hook = Rc::new(move |grayscale, fade| {
            gate.set(gate.get() + 1);
            effect_sends.borrow_mut().push((grayscale, fade));
            // Control absent for the first two ticks, present after.
            gate.get() > 2
        });
        let mut sent = None;
        let want = EffectState {
            grayscale: true,
            fade: false,
        };
        // Refused: nothing commits, every tick retries the same pair.
        maybe_send_effect(&hooks, &mut sent, &want);
        maybe_send_effect(&hooks, &mut sent, &want);
        assert_eq!(sent, None);
        assert_eq!(attempts.get(), 2);
        // Applied: retain the pair, but recheck the connection every tick.
        maybe_send_effect(&hooks, &mut sent, &want);
        maybe_send_effect(&hooks, &mut sent, &want);
        assert_eq!(sent, Some(want));
        assert_eq!(attempts.get(), 4);
        assert_eq!(
            seen.effect_sends.borrow().as_slice(),
            &[(true, false), (true, false), (true, false), (true, false)]
        );
    }

    #[test]
    fn unchanged_pair_loses_cached_application_when_connection_is_lost() {
        let (mut hooks, _) = recorded();
        let connected = Rc::new(Cell::new(true));
        let check = connected.clone();
        hooks.effect_hook = Rc::new(move |_, _| check.get());
        let want = EffectState {
            grayscale: true,
            fade: true,
        };
        let mut sent = None;
        maybe_send_effect(&hooks, &mut sent, &want);
        assert_eq!(sent, Some(want));
        connected.set(false);
        maybe_send_effect(&hooks, &mut sent, &want);
        assert_eq!(sent, None);
        connected.set(true);
        maybe_send_effect(&hooks, &mut sent, &want);
        assert_eq!(sent, Some(want));
    }

    #[test]
    fn fresh_short_limit_gets_a_deadline_before_the_background_sample() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.poll(at(T0, 1000), true);
        tracker.set_settings(ScreenTimeSettings {
            daily_limit_enabled: true,
            daily_limit_secs: 10,
            grayscale: true,
            ..ScreenTimeSettings::default()
        });
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.next_check_delay(T0), Duration::from_secs(10));
        let before = tracker.poll(at(T0 + 9, 1009), true);
        assert!(!before.events.contains(&ScreenTimeEvent::LimitReached));
        assert_eq!(tracker.next_check_delay(T0 + 9), Duration::from_secs(1));
        let reached = tracker.poll(at(T0 + 10, 1010), true);
        assert!(reached.events.contains(&ScreenTimeEvent::LimitReached));
        assert!(reached
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(true)));
        assert!(!tracker
            .poll(at(T0 + 11, 1011), true)
            .events
            .contains(&ScreenTimeEvent::LimitReached));
    }

    #[test]
    fn limit_changes_disable_and_inactive_state_replace_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        let mut settings = ScreenTimeSettings {
            daily_limit_enabled: true,
            daily_limit_secs: 10,
            ..ScreenTimeSettings::default()
        };
        tracker.set_settings(settings);
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.next_check_delay(T0), Duration::from_secs(10));
        settings.daily_limit_secs = 300;
        tracker.set_settings(settings);
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.next_check_delay(T0), SCREEN_TIME_POLL);
        settings.daily_limit_secs = 3;
        tracker.set_settings(settings);
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.next_check_delay(T0), Duration::from_secs(3));
        tracker.poll(at(T0 + 1, 1001), false);
        assert_eq!(tracker.next_check_delay(T0 + 1), SCREEN_TIME_POLL);
        tracker.poll(at(T0 + 20, 1020), true);
        assert_eq!(tracker.next_check_delay(T0 + 20), Duration::from_secs(2));
        settings.daily_limit_enabled = false;
        tracker.set_settings(settings);
        tracker.poll(at(T0 + 20, 1020), true);
        assert_eq!(tracker.next_check_delay(T0 + 20), SCREEN_TIME_POLL);
        settings.history_enabled = false;
        tracker.set_settings(settings);
        tracker.poll(at(T0 + 20, 1020), true);
        assert_eq!(tracker.next_check_delay(T0 + 20), SCREEN_TIME_POLL);
    }

    #[test]
    fn warning_and_local_day_reset_get_exact_earlier_wakes() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = tracker_in(dir.path());
        tracker.set_settings(ScreenTimeSettings {
            daily_limit_enabled: true,
            daily_limit_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS + 5,
            ..ScreenTimeSettings::default()
        });
        tracker.poll(at(T0, 1000), true);
        assert_eq!(tracker.next_check_delay(T0), Duration::from_secs(5));
        let warning = tracker.poll(at(T0 + 5, 1005), true);
        assert!(warning.events.iter().any(|event| matches!(event,
            ScreenTimeEvent::LimitUpcoming { remaining_secs } if *remaining_secs == LIMIT_UPCOMING_NOTIFICATION_SECONDS)));
        assert_eq!(tracker.next_check_delay(T0 + 5), SCREEN_TIME_POLL);
        let (_, tomorrow) = start_of_today_in(&jiff::tz::TimeZone::system(), T0);
        tracker.poll(at(tomorrow - 2, 1000 + (tomorrow - 2 - T0)), true);
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        assert_eq!(
            tracker.next_check_delay(tomorrow - 2),
            Duration::from_secs(2)
        );
        tracker.poll(at(tomorrow, 1000 + (tomorrow - T0)), true);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert_eq!(tracker.next_check_delay(tomorrow), Duration::from_secs(5));
    }

    #[test]
    fn background_sampling_and_break_poll_caps_are_preserved() {
        assert_eq!(SCREEN_TIME_POLL, Duration::from_secs(30));
        assert_eq!(BREAK_POLL, Duration::from_secs(2));
    }

    #[test]
    fn break_settings_update_applies_live() {
        let mut manager = BreakManager::new();
        manager.set_selected(&[(BreakType::Eyesight, BreakType::Eyesight.defaults())], T0);
        assert_eq!(manager.next_break_due_time(T0), T0 + 1200);
        let mut cfg = BreakType::Eyesight.defaults();
        cfg.interval_secs = 60;
        manager.set_break_settings(BreakType::Eyesight, cfg);
        assert_eq!(
            manager.config(BreakType::Eyesight).unwrap().interval_secs,
            60
        );
        assert_eq!(manager.next_break_due_time(T0), T0 + 60);
        // Unselected types stay ignored.
        manager.set_break_settings(BreakType::Movement, BreakType::Movement.defaults());
        assert!(manager.config(BreakType::Movement).is_none());
    }

    #[test]
    fn countdown_progress_clamps_to_the_countdown_window() {
        assert_eq!(countdown_progress(60), 0.0);
        assert_eq!(countdown_progress(600), 0.0);
        assert_eq!(countdown_progress(30), 0.5);
        assert_eq!(countdown_progress(0), 1.0);
        assert_eq!(countdown_progress(-5), 1.0);
    }

    #[test]
    fn empty_break_selection_stays_disabled_silently() {
        let (hooks, seen) = recorded();
        let mut service = BreakService::new();
        let mut effect = EffectState::default();
        let mut countdown = None;
        let mut resident = None;
        // No selection, no config: polls stay Disabled and silent.
        for now in [T0, T0 + 3600] {
            let events = service.poll(now, 0);
            assert!(events.is_empty());
            dispatch_break_ui(&hooks, &mut effect, &mut countdown, &mut resident, &events);
        }
        assert_eq!(service.manager.state(), BreakState::Disabled);
        assert!(seen.posts.borrow().is_empty());
        assert!(seen.countdowns.borrow().is_empty());
        assert_eq!(seen.locks.get(), 0);
        assert_eq!(countdown, None);
    }

    #[test]
    fn disabled_history_dispatches_no_limit_notices() {
        let (hooks, seen) = recorded();
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: false,
                daily_limit_enabled: true,
                daily_limit_secs: 10,
                grayscale: true,
                ..ScreenTimeSettings::default()
            },
            HistoryStore::new(dir.path().join("session-active-history.json")),
        );
        let mut effect = EffectState::default();
        let poll = tracker.poll(at(T0, 1000), true);
        assert!(poll.stored.is_ok());
        assert_eq!(tracker.state(), TimeLimitsState::Disabled);
        dispatch_screen_time(&hooks, &mut effect, &mut None, &poll.events);
        assert!(seen.posts.borrow().is_empty());
        assert!(!effect.grayscale);
        assert!(!dir.path().join("session-active-history.json").exists());
    }

    fn utc_ts(year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(hour, minute, second, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second()
    }

    #[test]
    fn bedtime_warns_reaches_and_lifts_across_day_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                bedtime_enabled: true,
                bedtime_hour: 22,
                bedtime_minute: 0,
                grayscale: true,
                ..ScreenTimeSettings::default()
            },
            HistoryStore::new(dir.path().join("session-active-history.json")),
        )
        .with_timezone(jiff::tz::TimeZone::UTC);

        let t_enter = utc_ts(2024, 6, 1, 20, 0, 0);
        let t_warn = utc_ts(2024, 6, 1, 21, 50, 0);
        let t_reach = utc_ts(2024, 6, 1, 22, 0, 0);
        let t_before_reset = utc_ts(2024, 6, 2, 2, 59, 59);
        let t_reset = utc_ts(2024, 6, 2, 3, 0, 0);

        let (hooks, seen) = recorded();
        let mut effect = EffectState::default();
        let mut resident = None;

        // Entering bedtime schedule: Active, bedtime is the active limit.
        let poll = tracker.poll(at(t_enter, 1000), true);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(tracker.daily_limit_enabled());
        assert!(tracker.bedtime_limit_active(t_enter));
        assert_eq!(tracker.daily_limit_time(t_enter), t_reach);
        assert!(!poll
            .events
            .iter()
            .any(|e| matches!(e, ScreenTimeEvent::BedtimeUpcoming { .. })));
        dispatch_screen_time(&hooks, &mut effect, &mut resident, &poll.events);
        assert!(seen.posts.borrow().is_empty());

        // Exact 10-minute warning boundary triggers the wake and notice.
        let t_pre_warn = utc_ts(2024, 6, 1, 21, 49, 45);
        tracker.poll(at(t_pre_warn, 1000 + (t_pre_warn - t_enter)), true);
        assert_eq!(
            tracker.next_check_delay(t_pre_warn),
            Duration::from_secs(15)
        );
        let poll = tracker.poll(at(t_warn, 1000 + (t_warn - t_enter)), true);
        assert!(poll.events.contains(&ScreenTimeEvent::BedtimeUpcoming {
            remaining_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS
        }));
        dispatch_screen_time(&hooks, &mut effect, &mut resident, &poll.events);
        assert_eq!(
            seen.posts.borrow().as_slice(),
            &[(
                "Bedtime in 10 Minutes".to_string(),
                "Your bedtime is approaching".to_string(),
                true,
                None,
            )]
        );
        let notice_id = resident.expect("bedtime warning notice id");

        // Reaching bedtime transitions to LimitReached, updates notice in place,
        // and enables grayscale.
        let t_pre_reach = utc_ts(2024, 6, 1, 21, 59, 50);
        tracker.poll(at(t_pre_reach, 1000 + (t_pre_reach - t_enter)), true);
        assert_eq!(
            tracker.next_check_delay(t_pre_reach),
            Duration::from_secs(10)
        );
        let poll = tracker.poll(at(t_reach, 1000 + (t_reach - t_enter)), true);
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        assert!(tracker.bedtime_limit_active(t_reach));
        assert_eq!(tracker.daily_limit_time(t_reach), t_reach);
        assert!(poll.events.contains(&ScreenTimeEvent::BedtimeReached));
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(true)));
        dispatch_screen_time(&hooks, &mut effect, &mut resident, &poll.events);
        assert_eq!(
            seen.posts.borrow().as_slice()[1],
            (
                "Time for bed".to_string(),
                "It's time to stop using the device".to_string(),
                true,
                Some(notice_id),
            )
        );
        assert!(effect.grayscale);

        // Remains in LimitReached past midnight until 03:00.
        let poll = tracker.poll(at(t_before_reset, 1000 + (t_before_reset - t_enter)), true);
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        assert!(!poll.events.contains(&ScreenTimeEvent::BedtimeReached));
        assert_eq!(
            tracker.next_check_delay(t_before_reset),
            Duration::from_secs(1)
        );

        // At 03:00 local day rollover, bedtime lifts cleanly.
        let poll = tracker.poll(at(t_reset, 1000 + (t_reset - t_enter)), true);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(false)));
        assert!(poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        dispatch_screen_time(&hooks, &mut effect, &mut resident, &poll.events);
        assert!(!effect.grayscale);
        assert_eq!(resident, None);
        assert_eq!(seen.removals.borrow().as_slice(), &[notice_id]);
    }

    #[test]
    fn bedtime_and_daily_limit_use_earliest_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let t_start = utc_ts(2024, 6, 1, 10, 0, 0);

        // Case 1: 4h daily limit (14:00) beats 15:00 bedtime.
        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                daily_limit_enabled: true,
                daily_limit_secs: 4 * 3600,
                bedtime_enabled: true,
                bedtime_hour: 15,
                bedtime_minute: 0,
                grayscale: true,
            },
            HistoryStore::new(dir.path().join("case1.json")),
        )
        .with_timezone(jiff::tz::TimeZone::UTC);
        tracker.poll(at(t_start, 1000), true);
        let t_14 = utc_ts(2024, 6, 1, 14, 0, 0);
        assert_eq!(tracker.daily_limit_time(t_start), t_14);
        assert!(!tracker.bedtime_limit_active(t_start));

        let t_1350 = utc_ts(2024, 6, 1, 13, 50, 0);
        let warn = tracker.poll(at(t_1350, 1000 + (t_1350 - t_start)), true);
        assert!(warn.events.contains(&ScreenTimeEvent::LimitUpcoming {
            remaining_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS
        }));
        let reach = tracker.poll(at(t_14, 1000 + (t_14 - t_start)), true);
        assert!(reach.events.contains(&ScreenTimeEvent::LimitReached));
        assert!(!tracker.bedtime_limit_active(t_14));

        // Case 2: 13:00 bedtime beats 4h daily limit (14:00).
        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                daily_limit_enabled: true,
                daily_limit_secs: 4 * 3600,
                bedtime_enabled: true,
                bedtime_hour: 13,
                bedtime_minute: 0,
                grayscale: true,
            },
            HistoryStore::new(dir.path().join("case2.json")),
        )
        .with_timezone(jiff::tz::TimeZone::UTC);
        tracker.poll(at(t_start, 1000), true);
        let t_13 = utc_ts(2024, 6, 1, 13, 0, 0);
        assert_eq!(tracker.daily_limit_time(t_start), t_13);
        assert!(tracker.bedtime_limit_active(t_start));

        let t_1250 = utc_ts(2024, 6, 1, 12, 50, 0);
        let warn = tracker.poll(at(t_1250, 1000 + (t_1250 - t_start)), true);
        assert!(warn.events.contains(&ScreenTimeEvent::BedtimeUpcoming {
            remaining_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS
        }));
        let reach = tracker.poll(at(t_13, 1000 + (t_13 - t_start)), true);
        assert!(reach.events.contains(&ScreenTimeEvent::BedtimeReached));
        assert!(tracker.bedtime_limit_active(t_13));
        assert_eq!(tracker.daily_limit_time(t_13), t_13);
    }

    #[test]
    fn bedtime_after_midnight_belongs_to_current_wellbeing_day() {
        let dir = tempfile::tempdir().unwrap();
        let t_start = utc_ts(2024, 6, 1, 22, 0, 0);
        let t_warn = utc_ts(2024, 6, 2, 1, 20, 0);
        let t_reach = utc_ts(2024, 6, 2, 1, 30, 0);
        let t_reset = utc_ts(2024, 6, 2, 3, 0, 0);

        let mut tracker = ScreenTimeTracker::new(
            ScreenTimeSettings {
                history_enabled: true,
                bedtime_enabled: true,
                bedtime_hour: 1,
                bedtime_minute: 30,
                grayscale: true,
                ..ScreenTimeSettings::default()
            },
            HistoryStore::new(dir.path().join("after-midnight.json")),
        )
        .with_timezone(jiff::tz::TimeZone::UTC);

        tracker.poll(at(t_start, 1000), true);
        assert!(tracker.bedtime_limit_active(t_start));
        assert_eq!(tracker.daily_limit_time(t_start), t_reach);

        // Even while inactive, bedtime is a wall-clock deadline and warns/reaches.
        let warn = tracker.poll(at(t_warn, 1000 + (t_warn - t_start)), false);
        assert!(warn.events.contains(&ScreenTimeEvent::BedtimeUpcoming {
            remaining_secs: LIMIT_UPCOMING_NOTIFICATION_SECONDS
        }));
        let reach = tracker.poll(at(t_reach, 1000 + (t_reach - t_start)), false);
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        assert!(reach.events.contains(&ScreenTimeEvent::BedtimeReached));
        assert!(reach
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(true)));

        let reset = tracker.poll(at(t_reset, 1000 + (t_reset - t_start)), false);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(reset.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        assert!(reset
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(false)));
    }

    #[test]
    fn bedtime_toggle_and_time_change_lift_reached_state() {
        let dir = tempfile::tempdir().unwrap();
        let t_now = utc_ts(2024, 6, 1, 22, 5, 0);
        let mut settings = ScreenTimeSettings {
            history_enabled: true,
            bedtime_enabled: true,
            bedtime_hour: 22,
            bedtime_minute: 0,
            grayscale: true,
            ..ScreenTimeSettings::default()
        };
        let mut tracker =
            ScreenTimeTracker::new(settings, HistoryStore::new(dir.path().join("toggle.json")))
                .with_timezone(jiff::tz::TimeZone::UTC);

        let poll = tracker.poll(at(t_now, 1000), false);
        assert_eq!(tracker.state(), TimeLimitsState::LimitReached);
        assert!(poll.events.contains(&ScreenTimeEvent::BedtimeReached));
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(true)));

        // Moving bedtime to 23:00 lifts LimitReached even while user is Inactive.
        settings.bedtime_hour = 23;
        tracker.set_settings(settings);
        let poll = tracker.poll(at(t_now + 1, 1001), false);
        assert_eq!(tracker.state(), TimeLimitsState::Active);
        assert!(poll.events.contains(&ScreenTimeEvent::LimitNoticeCleared));
        assert!(poll
            .events
            .contains(&ScreenTimeEvent::GrayscaleChanged(false)));

        // Disabling bedtime clears dailyLimitEnabled and bedtimeLimitActive.
        settings.bedtime_enabled = false;
        tracker.set_settings(settings);
        tracker.poll(at(t_now + 2, 1002), true);
        assert!(!tracker.daily_limit_enabled());
        assert!(!tracker.bedtime_limit_active(t_now + 2));
        assert_eq!(tracker.daily_limit_time(t_now + 2), 0);
    }

    #[test]
    fn controlled_wellbeing_clock_tracks_file_and_restores_real_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wellbeing-clock");
        let mut clock = WellbeingClock::with_path(Some(path.clone()));
        assert!(!clock.is_controlled());
        assert!(!clock.refresh());

        // Garbage is ignored.
        std::fs::write(&path, "not-a-timestamp\n").unwrap();
        assert!(!clock.refresh());
        assert!(!clock.is_controlled());

        // Valid timestamp switches into controlled mode with lockstep mono/wall.
        std::fs::write(&path, "1717279200\n").unwrap();
        assert!(clock.refresh());
        assert!(clock.is_controlled());
        assert_eq!(clock.sample().wall_secs(), 1_717_279_200);
        assert_eq!(clock.sample().mono_ms, 1_717_279_200 * 1000);
        assert_eq!(clock.wall_duration(), Duration::from_secs(1_717_279_200));
        assert!(!clock.refresh());

        // Removing the file restores real time.
        std::fs::remove_file(&path).unwrap();
        assert!(clock.refresh());
        assert!(!clock.is_controlled());
        assert!(clock.sample().wall_secs() > 1_700_000_000);
        assert!(!clock.refresh());
    }
}
