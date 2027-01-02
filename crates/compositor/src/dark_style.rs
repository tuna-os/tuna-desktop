//! Automatic Dark Style (#4183): with `org.tuna.shell dark-style-schedule`
//! on, `org.gnome.desktop.interface color-scheme` becomes `prefer-dark` at
//! local sunset and `default` at sunrise, from the same GeoClue-fed
//! sunrise and sunset Night Light publishes ([`NightLightShare`]).
//!
//! The schedule acts only on a change of phase (day to night or back), the
//! first reading after it is turned on, and a move of the location that
//! changes the phase now. Between those a manual Dark Style choice stands
//! until the next sunrise or sunset. Turning the key off stops writing and
//! leaves `color-scheme` as it is. Without a location (`-1` hours) nothing
//! is written.
use crate::night_light::{local_offset_seconds, NightLightShare};
use std::sync::Arc;
use std::time::Duration;

const SCHEDULE_SCHEMA: &str = "org.tuna.shell";
const KEY_SCHEDULE: &str = "dark-style-schedule";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const KEY_COLOR_SCHEME: &str = "color-scheme";
const DARK: &str = "prefer-dark";
const LIGHT: &str = "default";
const POLL: Duration = Duration::from_secs(15);
/// Test hook: the poll interval in milliseconds.
const POLL_MS_ENV: &str = "TUNA_DARK_STYLE_POLL_MS";
/// Test hook: a file holding the local time in fractional hours.
const CLOCK_FILE_ENV: &str = "TUNA_DARK_STYLE_CLOCK_FILE";

/// Whether `hour` (local, fractional) is outside daylight. A sunset before
/// the sunrise means the day wraps past midnight.
pub(crate) fn is_night(sunrise: f64, sunset: f64, hour: f64) -> bool {
    if sunrise <= sunset {
        hour < sunrise || hour >= sunset
    } else {
        hour >= sunset && hour < sunrise
    }
}

/// Decides when the schedule writes; it holds the last phase it saw.
#[derive(Default)]
pub(crate) struct DarkStyleSchedule {
    night: Option<bool>,
}

impl DarkStyleSchedule {
    /// `Some(dark)` when `color-scheme` should be written now.
    pub(crate) fn step(&mut self, enabled: bool, sun: (f64, f64), local_hour: f64) -> Option<bool> {
        if !enabled {
            self.night = None;
            return None;
        }
        let (sunrise, sunset) = sun;
        if !(sunrise >= 0.0 && sunset >= 0.0) {
            return None;
        }
        let night = is_night(sunrise, sunset, local_hour);
        if self.night == Some(night) {
            return None;
        }
        self.night = Some(night);
        Some(night)
    }
}

fn local_hour() -> f64 {
    if let Some(hour) = std::env::var_os(CLOCK_FILE_ENV)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse::<f64>().ok())
    {
        return hour;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    (now + local_offset_seconds(now)).rem_euclid(86_400) as f64 / 3600.0
}

fn settings(schema: &str, key: &str) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    schema
        .has_key(key)
        .then(|| gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None))
}

/// One poll, on the settings backend's thread.
fn poll(schedule: &mut DarkStyleSchedule, share: &NightLightShare) {
    use gio::prelude::*;
    let enabled = settings(SCHEDULE_SCHEMA, KEY_SCHEDULE).is_some_and(|s| s.boolean(KEY_SCHEDULE));
    let Some(dark) = schedule.step(enabled, (share.sunrise(), share.sunset()), local_hour()) else {
        return;
    };
    let Some(interface) = settings(INTERFACE_SCHEMA, KEY_COLOR_SCHEME) else {
        return;
    };
    let scheme = if dark { DARK } else { LIGHT };
    if interface.string(KEY_COLOR_SCHEME) != scheme {
        let _ = interface.set_string(KEY_COLOR_SCHEME, scheme);
    }
}

/// Start the schedule on a background thread.
pub(crate) fn start(share: Arc<NightLightShare>) {
    let poll_every = std::env::var(POLL_MS_ENV)
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(POLL, Duration::from_millis);
    let _ = std::thread::Builder::new()
        .name("tuna-dark-style".into())
        .spawn(move || {
            let schedule = Arc::new(std::sync::Mutex::new(DarkStyleSchedule::default()));
            loop {
                let (schedule, share) = (schedule.clone(), share.clone());
                crate::settings_backend::run(move || {
                    if let Ok(mut schedule) = schedule.lock() {
                        poll(&mut schedule, &share);
                    }
                });
                std::thread::sleep(poll_every);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUN: (f64, f64) = (6.0, 20.0);

    #[test]
    fn night_covers_the_dark_hours() {
        assert!(!is_night(6.0, 20.0, 12.0));
        assert!(is_night(6.0, 20.0, 20.0));
        assert!(is_night(6.0, 20.0, 3.0));
        assert!(!is_night(6.0, 20.0, 6.0));
        // A day that wraps past midnight, far east of UTC.
        assert!(!is_night(20.0, 6.0, 23.0));
        assert!(is_night(20.0, 6.0, 12.0));
    }

    #[test]
    fn writes_only_at_sunset_and_sunrise() {
        let mut schedule = DarkStyleSchedule::default();
        assert_eq!(schedule.step(true, SUN, 12.0), Some(false));
        assert_eq!(schedule.step(true, SUN, 19.9), None);
        assert_eq!(schedule.step(true, SUN, 20.0), Some(true));
        assert_eq!(schedule.step(true, SUN, 23.0), None);
        assert_eq!(schedule.step(true, SUN, 6.0), Some(false));
    }

    #[test]
    fn a_manual_choice_stands_until_the_next_transition() {
        // The schedule never rewrites inside a phase, so a manual toggle
        // made after it wrote survives every later poll of that phase.
        let mut schedule = DarkStyleSchedule::default();
        assert_eq!(schedule.step(true, SUN, 21.0), Some(true));
        for hour in [21.5, 22.0, 2.0, 5.9] {
            assert_eq!(schedule.step(true, SUN, hour), None);
        }
        assert_eq!(schedule.step(true, SUN, 6.5), Some(false));
    }

    #[test]
    fn a_new_location_that_changes_the_phase_writes() {
        let mut schedule = DarkStyleSchedule::default();
        assert_eq!(schedule.step(true, (6.0, 20.0), 19.0), Some(false));
        assert_eq!(schedule.step(true, (5.0, 18.0), 19.0), Some(true));
        assert_eq!(schedule.step(true, (5.5, 18.2), 19.0), None);
    }

    #[test]
    fn without_a_location_nothing_is_written() {
        let mut schedule = DarkStyleSchedule::default();
        assert_eq!(schedule.step(true, (-1.0, -1.0), 23.0), None);
        assert_eq!(schedule.step(true, SUN, 23.0), Some(true));
    }

    #[test]
    fn disabled_writes_nothing_and_enabling_applies_the_phase_again() {
        let mut schedule = DarkStyleSchedule::default();
        assert_eq!(schedule.step(true, SUN, 21.0), Some(true));
        assert_eq!(schedule.step(false, SUN, 7.0), None);
        assert_eq!(schedule.step(false, SUN, 21.0), None);
        assert_eq!(schedule.step(true, SUN, 21.0), Some(true));
    }
}
