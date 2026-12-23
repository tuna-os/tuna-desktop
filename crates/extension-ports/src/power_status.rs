//! Power Status (replacing `power-status-color@projectbluefin.io`) as a
//! Tuna extension (docs/extension-ports.md).
//!
//! Written from a description of the upstream behaviour, which declares
//! no licence; no upstream code is used. As upstream, it colours the
//! Quick Settings power button, yellow or red, while a restart is due;
//! it also shows a top-bar menu that says why:
//!
//! - **overdue**: the system has been up 30 days or more (wins);
//! - **pending**: an update waits for a restart: `/run/reboot-required`
//!   or `/var/run/reboot-required`, a staged ostree or composefs
//!   deployment, or `bootc status` reporting a staged image.
//!
//! Its one row, "Restart…", asks `org.gnome.SessionManager` to reboot,
//! which shows the shell's own confirmation dialog.

use std::path::Path;

use tuna_extension::protocol::{MenuItem, Request};

pub const ID: &str = "org.tuna.extensions.PowerStatus";
pub const KEY: &str = "status";
pub const RESTART: &str = "restart";
/// The power button decoration's contribution key.
pub const POWER_KEY: &str = "power";
/// Uptime from which a restart is recommended.
pub const OVERDUE_DAYS: u64 = 30;
/// Files whose presence means an update waits for a restart.
pub const PENDING_FILES: [&str; 4] = [
    "run/reboot-required",
    "var/run/reboot-required",
    "run/composefs/staged-deployment",
    "run/ostree/staged-deployment",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Fine,
    Pending,
    Overdue { days: u64 },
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

/// Whether any pending-restart file exists under `root`.
pub fn pending_file(root: &Path) -> bool {
    PENDING_FILES.iter().any(|f| root.join(f).exists())
}

/// The status from what was observed.
pub fn decide(uptime_seconds: f64, pending_file: bool, bootc_staged: bool) -> Status {
    let days = (uptime_seconds.max(0.0) / 86_400.0) as u64;
    if days >= OVERDUE_DAYS {
        Status::Overdue { days }
    } else if pending_file || bootc_staged {
        Status::Pending
    } else {
        Status::Fine
    }
}

/// The power button's decoration for `status` (`decorate-shell`): yellow
/// while an update waits, red once a restart is overdue; `None` means
/// leave it alone.
pub fn decoration(status: Status) -> Option<Request> {
    let tone = match status {
        Status::Fine => return None,
        Status::Pending => "warning",
        Status::Overdue { .. } => "error",
    };
    Some(Request::SetDecoration {
        key: POWER_KEY.to_owned(),
        anchor: "quick-settings-power".to_owned(),
        tone: tone.to_owned(),
        badge: None,
    })
}

/// The request that shows `status`: `None` means remove the menu.
pub fn request(status: Status) -> Option<Request> {
    let (icon, tooltip) = match status {
        Status::Fine => return None,
        Status::Pending => (
            "system-reboot-symbolic",
            "Restart to finish updating".to_owned(),
        ),
        Status::Overdue { days } => (
            "dialog-warning-symbolic",
            format!("Restart recommended: up {days} days"),
        ),
    };
    Some(Request::SetPanelMenu {
        key: KEY.to_owned(),
        icon: icon.to_owned(),
        label: String::new(),
        tooltip: tooltip.clone(),
        items: vec![
            MenuItem::header(&tooltip),
            MenuItem::action(RESTART, "Restart…").with_icon("system-reboot-symbolic"),
        ],
        placement: None,
        tone: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: f64 = 86_400.0;

    #[test]
    fn decision() {
        assert_eq!(decide(DAY, false, false), Status::Fine);
        assert_eq!(decide(DAY, true, false), Status::Pending);
        assert_eq!(decide(DAY, false, true), Status::Pending);
        assert_eq!(
            decide(30.0 * DAY, false, false),
            Status::Overdue { days: 30 }
        );
        assert_eq!(
            decide(45.5 * DAY, true, true),
            Status::Overdue { days: 45 },
            "overdue wins"
        );
        assert_eq!(decide(29.9 * DAY, false, false), Status::Fine);
    }

    #[test]
    fn pending_files_under_a_root() {
        let root = tempfile::tempdir().unwrap();
        assert!(!pending_file(root.path()));
        for f in PENDING_FILES {
            let path = root.path().join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            assert!(pending_file(root.path()), "{f}");
            std::fs::remove_file(&path).unwrap();
        }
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
        let Some(Request::SetPanelMenu { tooltip, items, .. }) =
            request(Status::Overdue { days: 42 })
        else {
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
        for status in [Status::Pending, Status::Overdue { days: 99 }] {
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
