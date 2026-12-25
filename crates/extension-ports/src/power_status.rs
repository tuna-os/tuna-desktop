//! Power Status (replacing `power-status-color@projectbluefin.io`) as a
//! Tuna extension (docs/extension-ports.md).
//!
//! Written from a description of the upstream behaviour, which declares
//! no licence; no upstream code is used. While a restart is due it shows
//! a top-bar restart icon, toned yellow or red, with a menu that says
//! why; with the `power-button` setting it colours the Quick Settings
//! power button instead, as upstream does.
//!
//! - **overdue**: the update has waited 7 days or more, or the system
//!   has been up 30 days or more (wins);
//! - **pending**: an update waits for a restart.
//!
//! The shell detects both (`read-system-status`, docs/extensions.md
//! "System status"): the port subscribes to `restart-pending` and
//! `uptime` and reads no files itself. An update with no `since`, or one
//! in the future, has waited zero days.
//!
//! The menu's one row, "Restart…", asks `org.gnome.SessionManager` to
//! reboot, which shows the shell's own confirmation dialog.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tuna_extension::protocol::{Event, IconTone, MenuItem, Request};
use tuna_extension::system_status::{RestartPending, Topic, Uptime};

pub const ID: &str = "org.tuna.extensions.PowerStatus";
pub const SCHEMA: &str = "org.tuna.extensions.power-status";
/// The setting: mark the power button instead of adding a top-bar icon.
pub const POWER_BUTTON: &str = "power-button";
pub const KEY: &str = "status";
pub const RESTART: &str = "restart";
/// The power button decoration's contribution key.
pub const POWER_KEY: &str = "power";
/// Uptime from which a restart is recommended.
pub const OVERDUE_DAYS: u64 = 30;
/// Days an update may wait before the restart is overdue.
pub const WAITING_DAYS: u64 = 7;
const DAY_SECONDS: u64 = 86_400;
/// Whether a restart is due. `waiting` is how many whole days an update
/// has waited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Fine,
    Pending {
        waiting: u64,
    },
    /// The update has waited [`WAITING_DAYS`].
    OverdueUpdate {
        waiting: u64,
    },
    /// The system has been up [`OVERDUE_DAYS`].
    OverdueUptime {
        days: u64,
        waiting: Option<u64>,
    },
}

/// Whole days since `since` (Unix seconds); zero when it is not known or
/// is in the future.
pub fn days_since(since: Option<u64>, now: SystemTime) -> u64 {
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    since.map_or(0, |at| now.saturating_sub(at) / DAY_SECONDS)
}

/// What the shell last said.
#[derive(Debug, Default)]
pub struct Readings {
    restart: RestartPending,
    /// The uptime, and when it arrived: it is only sent hourly.
    uptime: Option<(u64, Instant)>,
}

impl Readings {
    /// Take in a `status` event; other events change nothing.
    pub fn observe(&mut self, event: &Event, now: Instant) {
        let Event::Status { topic, value } = event else {
            return;
        };
        match Topic::parse(topic) {
            Some(Topic::RestartPending) => {
                if let Ok(restart) = serde_json::from_value(value.clone()) {
                    self.restart = restart;
                }
            }
            Some(Topic::Uptime) => {
                if let Ok(Uptime { seconds }) = serde_json::from_value(value.clone()) {
                    self.uptime = Some((seconds, now));
                }
            }
            None => {}
        }
    }

    /// The status at this moment.
    pub fn status(&self, now: Instant, wall: SystemTime) -> Status {
        let uptime = self.uptime.map_or(0, |(seconds, at)| {
            seconds.saturating_add(now.saturating_duration_since(at).as_secs())
        });
        let waiting = self
            .restart
            .pending
            .then(|| days_since(self.restart.since, wall));
        decide(uptime, waiting)
    }
}

/// The status from the uptime and how many days an update has waited
/// (`None`: none waits).
pub fn decide(uptime_seconds: u64, waiting: Option<u64>) -> Status {
    let days = uptime_seconds / DAY_SECONDS;
    match waiting {
        _ if days >= OVERDUE_DAYS => Status::OverdueUptime { days, waiting },
        Some(waiting) if waiting >= WAITING_DAYS => Status::OverdueUpdate { waiting },
        Some(waiting) => Status::Pending { waiting },
        None => Status::Fine,
    }
}

/// The power button's decoration for `status` (`decorate-shell`): yellow
/// while an update waits, red once a restart is overdue; `None` means
/// leave it alone.
pub fn decoration(status: Status) -> Option<Request> {
    let tone = match status {
        Status::Fine => return None,
        Status::Pending { .. } => "warning",
        Status::OverdueUpdate { .. } | Status::OverdueUptime { .. } => "error",
    };
    Some(Request::SetDecoration {
        key: POWER_KEY.to_owned(),
        anchor: "quick-settings-power".to_owned(),
        tone: tone.to_owned(),
        badge: None,
    })
}

fn count_days(days: u64) -> String {
    match days {
        1 => "1 day".to_owned(),
        _ => format!("{days} days"),
    }
}

/// The Restart row's second line: how long the update has waited.
fn subtitle(waiting: Option<u64>) -> String {
    match waiting {
        None => String::new(),
        Some(0) => "Update waiting".to_owned(),
        Some(days) => format!("Update waiting {}", count_days(days)),
    }
}

/// The top-bar menu for `status`: `None` means remove it. On a shell that
/// tones icons (`tones`) the icon stays and urgency is its colour; on one
/// that does not, urgency changes the icon.
pub fn request(status: Status, tones: bool) -> Option<Request> {
    let (icon, tooltip, waiting) = match status {
        Status::Fine => return None,
        Status::Pending { waiting } => (
            "system-reboot-symbolic",
            "Restart to finish updating".to_owned(),
            Some(waiting),
        ),
        Status::OverdueUpdate { waiting } => (
            "dialog-warning-symbolic",
            format!(
                "Restart recommended: update waiting {}",
                count_days(waiting)
            ),
            Some(waiting),
        ),
        Status::OverdueUptime { days, waiting } => (
            "dialog-warning-symbolic",
            format!("Restart recommended: up {}", count_days(days)),
            waiting,
        ),
    };
    let (icon, tone) = match status {
        _ if !tones => (icon, IconTone::Normal),
        Status::Pending { .. } => ("system-reboot-symbolic", IconTone::Warning),
        _ => ("system-reboot-symbolic", IconTone::Error),
    };
    let menu = Request::SetPanelMenu {
        key: KEY.to_owned(),
        icon: icon.to_owned(),
        label: String::new(),
        tooltip: tooltip.clone(),
        items: vec![
            MenuItem::header(&tooltip),
            MenuItem::action(RESTART, "Restart…")
                .with_icon("system-reboot-symbolic")
                .with_subtitle(&subtitle(waiting)),
        ],
        placement: None,
        tone: Default::default(),
    };
    Some(menu.with_tone(tone))
}

/// What to send to show `status`: the top-bar menu, or with `power_button`
/// the power button's decoration, removing the other first.
pub fn requests(status: Status, power_button: bool, tones: bool) -> [Request; 2] {
    let remove = |key: &str| Request::Remove {
        key: key.to_owned(),
    };
    if power_button {
        [
            remove(KEY),
            decoration(status).unwrap_or_else(|| remove(POWER_KEY)),
        ]
    } else {
        [
            remove(POWER_KEY),
            request(status, tones).unwrap_or_else(|| remove(KEY)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const DAY: u64 = DAY_SECONDS;

    #[test]
    fn power_status_thresholds() {
        assert_eq!(decide(DAY, None), Status::Fine);
        assert_eq!(decide(DAY, Some(0)), Status::Pending { waiting: 0 });
        // An update waiting 6 days, then 7.
        assert_eq!(decide(DAY, Some(6)), Status::Pending { waiting: 6 });
        assert_eq!(decide(DAY, Some(7)), Status::OverdueUpdate { waiting: 7 });
        // Up 29 days, then 30.
        assert_eq!(decide(30 * DAY - 1, None), Status::Fine);
        assert_eq!(
            decide(30 * DAY - 1, Some(2)),
            Status::Pending { waiting: 2 }
        );
        assert_eq!(
            decide(30 * DAY, None),
            Status::OverdueUptime {
                days: 30,
                waiting: None
            }
        );
        assert_eq!(
            decide(45 * DAY, Some(9)),
            Status::OverdueUptime {
                days: 45,
                waiting: Some(9)
            },
            "uptime wins"
        );
    }

    #[test]
    fn waiting_days_come_from_since() {
        let now = UNIX_EPOCH + Duration::from_secs(100 * DAY);
        assert_eq!(days_since(None, now), 0);
        assert_eq!(days_since(Some(93 * DAY), now), 7);
        assert_eq!(days_since(Some(93 * DAY + 1), now), 6);
        assert_eq!(days_since(Some(101 * DAY), now), 0, "in the future");
    }

    #[test]
    fn status_events_age_without_being_sent_again() {
        let start = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(100 * DAY);
        let event = |topic: &str, value: serde_json::Value| Event::Status {
            topic: topic.to_owned(),
            value,
        };
        let mut readings = Readings::default();
        assert_eq!(readings.status(start, wall), Status::Fine);
        readings.observe(
            &event(
                "restart-pending",
                serde_json::json!({"pending": true, "since": 94 * DAY}),
            ),
            start,
        );
        assert_eq!(readings.status(start, wall), Status::Pending { waiting: 6 });
        assert_eq!(
            readings.status(start, wall + Duration::from_secs(DAY)),
            Status::OverdueUpdate { waiting: 7 }
        );
        readings.observe(
            &event("restart-pending", serde_json::json!({"pending": false})),
            start,
        );
        assert_eq!(readings.status(start, wall), Status::Fine);
        readings.observe(
            &event("uptime", serde_json::json!({"seconds": 30 * DAY - 60})),
            start,
        );
        assert_eq!(readings.status(start, wall), Status::Fine);
        assert_eq!(
            readings.status(start + Duration::from_secs(60), wall),
            Status::OverdueUptime {
                days: 30,
                waiting: None
            }
        );
    }

    #[test]
    fn a_shell_without_tone_gets_the_old_icons() {
        let shown = |status, tones| match request(status, tones) {
            Some(Request::SetPanelMenu { icon, tone, .. }) => (icon, tone),
            other => panic!("{other:?}"),
        };
        let pending = Status::Pending { waiting: 0 };
        let overdue = Status::OverdueUpdate { waiting: 7 };
        let reboot = "system-reboot-symbolic".to_owned();
        assert_eq!(shown(pending, true), (reboot.clone(), IconTone::Warning));
        assert_eq!(shown(overdue, true), (reboot.clone(), IconTone::Error));
        assert_eq!(shown(pending, false), (reboot, IconTone::Normal));
        assert_eq!(
            shown(overdue, false),
            ("dialog-warning-symbolic".to_owned(), IconTone::Normal)
        );
    }

    #[test]
    fn the_option_picks_the_icon_or_the_power_button() {
        let pending = Status::Pending { waiting: 0 };
        let remove = |key: &str| Request::Remove {
            key: key.to_owned(),
        };
        assert_eq!(
            requests(pending, false, true),
            [remove(POWER_KEY), request(pending, true).unwrap()]
        );
        assert_eq!(
            requests(pending, true, true),
            [remove(KEY), decoration(pending).unwrap()]
        );
        for power_button in [false, true] {
            for sent in requests(Status::Fine, power_button, true) {
                assert!(matches!(sent, Request::Remove { .. }), "{sent:?}");
            }
        }
    }

    #[test]
    fn the_restart_row_says_how_long_the_update_waited() {
        let row = |status| match request(status, true) {
            Some(Request::SetPanelMenu { items, .. }) => items[1].subtitle.clone(),
            _ => panic!(),
        };
        assert_eq!(row(Status::Pending { waiting: 0 }), "Update waiting");
        assert_eq!(row(Status::Pending { waiting: 1 }), "Update waiting 1 day");
        assert_eq!(
            row(Status::OverdueUpdate { waiting: 9 }),
            "Update waiting 9 days"
        );
        let up = |waiting| Status::OverdueUptime { days: 30, waiting };
        assert_eq!(row(up(None)), "");
        assert_eq!(row(up(Some(9))), "Update waiting 9 days");
    }

    #[test]
    fn the_broker_accepts_every_request() {
        assert!(request(Status::Fine, true).is_none());
        let Some(Request::SetPanelMenu { tooltip, items, .. }) = request(
            Status::OverdueUptime {
                days: 42,
                waiting: None,
            },
            true,
        ) else {
            panic!()
        };
        assert_eq!(tooltip, "Restart recommended: up 42 days");
        assert_eq!(items[1].id, RESTART);
        // The broker accepts it.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/tuna/extensions/org.tuna.extensions.PowerStatus.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let m = tuna_extension::Manifest::parse(&text, &path, true).unwrap();
        let now = std::time::Instant::now();
        let mut session = tuna_extension::broker::Session::new(&m, &Default::default(), now);
        let frame = |r: &Request| {
            let mut wire = Vec::new();
            tuna_extension::protocol::write_frame(&mut wire, r).unwrap();
            wire[4..].to_vec()
        };
        let hello = Request::Hello {
            api: tuna_extension::API_VERSION,
            id: ID.into(),
        };
        session.handle_frame(&frame(&hello), now).unwrap();
        assert!(decoration(Status::Fine).is_none());
        for topic in Topic::ALL {
            let subscribe = Request::Subscribe {
                topic: topic.as_str().to_owned(),
            };
            assert_eq!(
                session.handle_frame(&frame(&subscribe), now),
                Ok(tuna_extension::broker::Outcome::Subscribed)
            );
        }
        for status in [
            Status::Pending { waiting: 6 },
            Status::OverdueUpdate { waiting: 7 },
            Status::OverdueUptime {
                days: 99,
                waiting: Some(9),
            },
        ] {
            assert_eq!(
                session.handle_frame(&frame(&decoration(status).unwrap()), now),
                Ok(tuna_extension::broker::Outcome::Upsert(POWER_KEY.into()))
            );
            assert_eq!(
                session.handle_frame(&frame(&request(status, true).unwrap()), now),
                Ok(tuna_extension::broker::Outcome::Upsert(KEY.into()))
            );
        }
    }

    #[test]
    fn manifest_parses() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/tuna/extensions/org.tuna.extensions.PowerStatus.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let m = tuna_extension::Manifest::parse(&text, &path, true).unwrap();
        assert_eq!(m.id, ID);
    }
}
