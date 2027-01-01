//! Capabilities: the only things an extension can ask the shell to do.
//!
//! Default deny. An extension declares what it needs in its manifest;
//! enabling it grants that list; the user can revoke any one of them
//! later (`org.tuna.shell.extensions revoked-capabilities`). A request
//! for a capability the manifest never declared is a protocol
//! violation; one for a declared but revoked capability is refused
//! with [`crate::protocol::Event::Denied`].
//!
//! No capability reaches raw input, reads the clipboard, or reaches
//! pixels, window contents, the compositor, the shell control socket or
//! capture. Those are not in this list, so no manifest can name them.
//! [`Capability::AddSearchProvider`] receives search terms, only after the
//! prefix its manifest declares, and is [sensitive](Capability::sensitive).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// One grantable capability (spek 005 names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// A status icon (and optional label) in the top bar that reports
    /// presses.
    AddIndicator,
    /// A top-bar button that opens a menu of declarative items.
    AddPanelMenu,
    /// A toggle (and optional item menu) in Quick Settings.
    AddQuickSettingsToggle,
    /// Shell notifications, rate-limited.
    SendNotification,
    /// Hide StatusNotifier tray items the manifest names while the
    /// extension runs (it replaces them with a better control).
    SupersedeTrayItems,
    /// Put a menu row's text on the clipboard when the user chooses it.
    /// Write only: nothing reads the clipboard.
    SetClipboard,
    /// Add a tone and a badge to an allowlisted shell-owned control
    /// ([`crate::decoration`]). Never changes what the control says or
    /// does.
    DecorateShell,
    /// Subscribe to the read-only topics of [`crate::system_status`].
    ReadSystemStatus,
    /// Answer overview searches that start with the manifest's
    /// `search-prefix`. Without a prefix no manifest may declare it.
    AddSearchProvider,
    /// Add pages and rows to Tuna Settings, and change what is there
    /// ([`crate::overlay`]).
    ExtendSettings,
    /// Add pages and rows to Tuna Setup, and change what is there. Only
    /// for the system's own extensions.
    ExtendSetup,
}

impl Capability {
    pub const ALL: [Capability; 11] = [
        Capability::AddIndicator,
        Capability::AddPanelMenu,
        Capability::AddQuickSettingsToggle,
        Capability::SendNotification,
        Capability::SupersedeTrayItems,
        Capability::SetClipboard,
        Capability::DecorateShell,
        Capability::ReadSystemStatus,
        Capability::AddSearchProvider,
        Capability::ExtendSettings,
        Capability::ExtendSetup,
    ];

    /// The manifest and settings spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::AddIndicator => "add-indicator",
            Capability::AddPanelMenu => "add-panel-menu",
            Capability::AddQuickSettingsToggle => "add-quick-settings-toggle",
            Capability::SendNotification => "send-notification",
            Capability::SupersedeTrayItems => "supersede-tray-items",
            Capability::SetClipboard => "set-clipboard",
            Capability::DecorateShell => "decorate-shell",
            Capability::ReadSystemStatus => "read-system-status",
            Capability::AddSearchProvider => "add-search-provider",
            Capability::ExtendSettings => "extend-settings",
            Capability::ExtendSetup => "extend-setup",
        }
    }

    /// What granting it allows, for the permission list in the
    /// Extensions window.
    pub fn describe(self) -> &'static str {
        match self {
            Capability::AddIndicator => "Show an icon in the top bar",
            Capability::AddPanelMenu => "Show a menu in the top bar",
            Capability::AddQuickSettingsToggle => "Add a toggle to Quick Settings",
            Capability::SendNotification => "Send notifications",
            Capability::SupersedeTrayItems => "Hide the tray icons it replaces",
            Capability::SetClipboard => "Copy to the clipboard when you choose one of its rows",
            Capability::DecorateShell => {
                "Mark the Quick Settings power button with a colour and a badge"
            }
            Capability::ReadSystemStatus => {
                "See how long the system has been on and whether an update is waiting for a restart"
            }
            Capability::AddSearchProvider => "See what you type in search after its prefix",
            Capability::ExtendSettings => "Add to and change Settings",
            Capability::ExtendSetup => "Add to and change Initial Setup",
        }
    }

    /// Whether it is about the manifest alone, so that an extension with no
    /// other needs no program.
    pub fn declarative(self) -> bool {
        matches!(self, Capability::ExtendSettings | Capability::ExtendSetup)
    }

    /// Whether it hands the extension something the user types. The
    /// Extensions window marks it and asks before turning the extension
    /// on.
    pub fn sensitive(self) -> bool {
        self == Capability::AddSearchProvider
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Capability {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Capability::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| format!("unknown capability `{s}`"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_through_str_and_serde() {
        for cap in Capability::ALL {
            assert_eq!(cap.as_str().parse::<Capability>(), Ok(cap));
            let json = serde_json::to_string(&cap).unwrap();
            assert_eq!(json, format!("\"{}\"", cap.as_str()));
            assert_eq!(serde_json::from_str::<Capability>(&json).unwrap(), cap);
        }
    }

    #[test]
    fn the_decorate_prompt_names_every_anchor() {
        for anchor in crate::decoration::Anchor::ALL {
            assert!(
                Capability::DecorateShell
                    .describe()
                    .to_lowercase()
                    .contains(&anchor.label().to_lowercase()),
                "{anchor}"
            );
        }
    }

    #[test]
    fn privileged_names_do_not_exist() {
        for name in [
            "read-clipboard",
            "capture",
            "screencast",
            "inject-input",
            "shell-control",
            "read-window-contents",
            "",
        ] {
            assert!(name.parse::<Capability>().is_err(), "{name}");
        }
    }
}
