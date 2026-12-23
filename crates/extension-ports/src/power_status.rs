//! Power Status (replacing `power-status-color@projectbluefin.io`) as a
//! Tuna extension (docs/extension-ports.md).
//!
//! Written from a description of the upstream behaviour, which declares
//! no licence; no upstream code is used. As upstream, it colours the
//! Quick Settings power button, yellow or red, while a restart is due;
//! it also shows a top-bar menu that says why:
//!
//! - **overdue**: the update has waited 7 days or more, or the system
//!   has been up 30 days or more (wins);
//! - **pending**: an update waits for a restart: `/run/reboot-required`
//!   or `/var/run/reboot-required`, a staged ostree or composefs
//!   deployment, or `bootc status` reporting a staged image. It has
//!   waited since the oldest of those files was last written; `bootc`
//!   alone gives no time, so counts as zero days.
//!
//! Its one row, "Restart…", asks `org.gnome.SessionManager` to reboot,
//! which shows the shell's own confirmation dialog.

use std::path::Path;
use std::time::SystemTime;

use tuna_extension::protocol::{MenuItem, Request};

pub const ID: &str = "org.tuna.extensions.PowerStatus";
pub const KEY: &str = "status";
pub const RESTART: &str = "restart";
/// The power button decoration's contribution key.
pub const POWER_KEY: &str = "power";
/// Uptime from which a restart is recommended.
pub const OVERDUE_DAYS: u64 = 30;
/// Days an update may wait before the restart is overdue.
pub const WAITING_DAYS: u64 = 7;
const DAY_SECONDS: u64 = 86_400;
/// Files whose presence means an update waits for a restart.
pub const PENDING_FILES: [&str; 4] = [
    "run/reboot-required",
    "var/run/reboot-required",
    "run/composefs/staged-deployment",
    "run/ostree/staged-deployment",
];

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

/// `/proc/uptime`'s first field, in seconds.
pub fn parse_uptime(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// Whether `bootc status --format=json` reports a staged deployment.
pub fn bootc_staged(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get("status").and_then(|s| s.get("staged")).cloned())
        .is_some_and(|staged| !staged.is_null())
}

/// Whole days since the oldest pending-restart file under `root` was
/// written; `None` when there is none. A time in the future, or one the
/// file system does not give, counts as zero days.
pub fn waiting_days(root: &Path, now: SystemTime) -> Option<u64> {
    PENDING_FILES
        .iter()
        .filter_map(|f| root.join(f).metadata().ok())
        .map(|m| {
            m.modified()
                .ok()
                .and_then(|written| now.duration_since(written).ok())
                .map_or(0, |age| age.as_secs() / DAY_SECONDS)
        })
        .max()
}

/// The status from what was observed: the uptime, how many days a
/// pending-restart file has waited, and whether `bootc` reports a staged
/// image.
pub fn decide(uptime_seconds: f64, waiting: Option<u64>, bootc_staged: bool) -> Status {
    let days = (uptime_seconds.max(0.0) / DAY_SECONDS as f64) as u64;
    let waiting = waiting.or(bootc_staged.then_some(0));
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

/// The request that shows `status`: `None` means remove the menu.
/// The API cannot tone a panel icon, so urgency changes the icon.
pub fn request(status: Status) -> Option<Request> {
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
    Some(Request::SetPanelMenu {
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
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const DAY: f64 = 86_400.0;

    #[test]
    fn power_status_thresholds() {
        assert_eq!(decide(DAY, None, false), Status::Fine);
        assert_eq!(decide(DAY, Some(0), false), Status::Pending { waiting: 0 });
        assert_eq!(
            decide(DAY, None, true),
            Status::Pending { waiting: 0 },
            "bootc alone gives no time"
        );
        // An update waiting 6 days, then 7.
        assert_eq!(decide(DAY, Some(6), true), Status::Pending { waiting: 6 });
        assert_eq!(
            decide(DAY, Some(7), false),
            Status::OverdueUpdate { waiting: 7 }
        );
        // Up 29 days, then 30.
        assert_eq!(decide(29.9 * DAY, None, false), Status::Fine);
        assert_eq!(
            decide(29.9 * DAY, Some(2), false),
            Status::Pending { waiting: 2 }
        );
        assert_eq!(
            decide(30.0 * DAY, None, false),
            Status::OverdueUptime {
                days: 30,
                waiting: None
            }
        );
        assert_eq!(
            decide(45.5 * DAY, Some(9), true),
            Status::OverdueUptime {
                days: 45,
                waiting: Some(9)
            },
            "uptime wins"
        );
    }

    #[test]
    fn waiting_days_come_from_the_oldest_marker() {
        let root = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let write = |f: &str, age: Duration| {
            let path = root.path().join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(now - age).unwrap();
            path
        };
        let day = Duration::from_secs(DAY_SECONDS);
        assert_eq!(waiting_days(root.path(), now), None);
        for f in PENDING_FILES {
            write(f, 7 * day);
            assert_eq!(waiting_days(root.path(), now), Some(7), "{f}");
            let path = write(f, 7 * day - Duration::from_secs(1));
            assert_eq!(waiting_days(root.path(), now), Some(6), "{f}");
            std::fs::remove_file(path).unwrap();
        }
        write(PENDING_FILES[0], day);
        write(PENDING_FILES[3], 9 * day);
        assert_eq!(waiting_days(root.path(), now), Some(9));
        // A clock set back since the marker was written.
        assert_eq!(waiting_days(root.path(), now - 20 * day), Some(0));
    }

    #[test]
    fn the_restart_row_says_how_long_the_update_waited() {
        let row = |status| match request(status) {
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
    fn uptime_and_bootc_parsing() {
        assert_eq!(parse_uptime("2592000.12 1000.0\n"), Some(2_592_000.12));
        assert_eq!(parse_uptime(""), None);
        assert!(bootc_staged(
            r#"{"status":{"staged":{"image":"x"},"booted":{}}}"#
        ));
        assert!(!bootc_staged(r#"{"status":{"staged":null,"booted":{}}}"#));
        assert!(!bootc_staged(r#"{"status":{}}"#));
        assert!(!bootc_staged("not json"));
    }

    #[test]
    fn requests() {
        assert!(request(Status::Fine).is_none());
        let Some(Request::SetPanelMenu { tooltip, items, .. }) = request(Status::OverdueUptime {
            days: 42,
            waiting: None,
        }) else {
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
                session.handle_frame(&frame(&request(status).unwrap()), now),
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
