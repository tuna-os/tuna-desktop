//! Superseding StatusNotifier tray items.
//!
//! An extension that replaces an app's tray icon with a better control
//! declares the items it replaces in its manifest
//! (`[[supersedes-tray-item]]`) and holds
//! [`Capability::SupersedeTrayItems`](crate::Capability::SupersedeTrayItems).
//! While it runs (connected, welcomed and holding the grant) the shell
//! hides matching tray items. It never touches the item's process: when
//! the extension is disabled, revoked, crashes or is turned off for the
//! session, the item shows again on the next tray update.
//!
//! A rule matches when every field it names matches; a rule must name
//! at least one. `process` is compared against the basename of the
//! item owner's executable and of its `argv[0]`, so
//! `/usr/sbin/tailscale systray` (a symlink to `/usr/bin/tailscale`)
//! matches `process = "tailscale"`.

use serde::{Deserialize, Serialize};

/// One `[[supersedes-tray-item]]` table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupersedeRule {
    /// The item's `org.kde.StatusNotifierItem.Id`.
    #[serde(default)]
    pub id: Option<String>,
    /// The item's `Title`.
    #[serde(default)]
    pub title: Option<String>,
    /// Basename of the process that owns the item's bus name.
    #[serde(default)]
    pub process: Option<String>,
}

/// What the tray knows about one item.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayIdentity {
    pub id: String,
    pub title: String,
    /// Basenames of the owner's executable and of its `argv[0]`
    /// (empty when unknown, e.g. the owner already left).
    pub processes: Vec<String>,
}

impl SupersedeRule {
    pub fn validate(&self) -> Result<(), String> {
        let fields = [&self.id, &self.title, &self.process];
        if fields.iter().all(|f| f.is_none()) {
            return Err("a supersedes-tray-item rule must name id, title or process".into());
        }
        for field in fields.into_iter().flatten() {
            if field.is_empty() || field.len() > 128 {
                return Err("supersedes-tray-item fields must be 1-128 bytes".into());
            }
        }
        if let Some(process) = &self.process {
            if process.contains('/') {
                return Err("process is a basename, not a path".into());
            }
        }
        Ok(())
    }

    pub fn matches(&self, item: &TrayIdentity) -> bool {
        if self.validate().is_err() {
            return false;
        }
        self.id.as_ref().is_none_or(|id| *id == item.id)
            && self.title.as_ref().is_none_or(|t| *t == item.title)
            && self
                .process
                .as_ref()
                .is_none_or(|p| item.processes.iter().any(|q| q == p))
    }
}

/// Basename of a path or `argv[0]`.
pub fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// Whether any active rule hides `item`.
pub fn superseded<'a>(
    item: &TrayIdentity,
    mut rules: impl Iterator<Item = &'a SupersedeRule>,
) -> bool {
    rules.any(|r| r.matches(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tailscale() -> TrayIdentity {
        // As himachal shows it: Id "tailscale", the Title is the
        // connection state, owner /usr/bin/tailscale run as
        // `/usr/sbin/tailscale systray`.
        TrayIdentity {
            id: "tailscale".into(),
            title: "Connected to someone@example.com".into(),
            processes: vec![
                basename("/usr/bin/tailscale"),
                basename("/usr/sbin/tailscale"),
            ],
        }
    }

    #[test]
    fn id_and_process_rule_hides_the_tailscale_systray() {
        let rule = SupersedeRule {
            id: Some("tailscale".into()),
            process: Some("tailscale".into()),
            ..Default::default()
        };
        assert!(rule.matches(&tailscale()));
    }

    #[test]
    fn every_named_field_must_match() {
        let rule = SupersedeRule {
            id: Some("tailscale".into()),
            process: Some("evil-imposter".into()),
            ..Default::default()
        };
        assert!(!rule.matches(&tailscale()));
        let other = TrayIdentity {
            id: "nm-applet".into(),
            ..tailscale()
        };
        let by_id = SupersedeRule {
            id: Some("tailscale".into()),
            ..Default::default()
        };
        assert!(!by_id.matches(&other));
    }

    #[test]
    fn empty_rules_match_nothing() {
        let empty = SupersedeRule::default();
        assert!(empty.validate().is_err());
        assert!(!empty.matches(&tailscale()));
        assert!(!empty.matches(&TrayIdentity::default()));
    }

    #[test]
    fn process_must_be_a_basename() {
        let rule = SupersedeRule {
            process: Some("/usr/bin/tailscale".into()),
            ..Default::default()
        };
        assert!(rule.validate().is_err());
    }
}
