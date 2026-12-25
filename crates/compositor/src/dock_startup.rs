//! Dash to Dock's `disable-overview-on-startup` (docking.js): with the
//! dock on, a login starts on the desktop instead of GNOME's startup
//! overview. Tuna's dock keeps the extension's keys at its dconf path
//! (`org.tuna.shell.dock`, docs/dock-and-blur.md) and is on by its own
//! `enabled` or the extension's UUID in GNOME Shell's extension list, the
//! same rule `dock::wants_dock` applies in the shell.

/// Tuna's built-in Dash to Dock.
const DOCK_SCHEMA: &str = "org.tuna.shell.dock";
/// GNOME Shell's extension list.
const SHELL_SCHEMA: &str = "org.gnome.shell";
/// Dash to Dock's UUIDs (the shell's `dock::EXTENSION_UUIDS`).
const UUIDS: [&str; 2] = ["dash-to-dock@micxgx.gmail.com", "ubuntu-dock@ubuntu.com"];

/// What decides it, read from the settings.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DockStartup {
    /// `org.tuna.shell.dock enabled`.
    pub enabled: bool,
    /// `disable-overview-on-startup`.
    pub disable_overview: bool,
    /// `org.gnome.shell enabled-extensions` as the user set it (an
    /// image's default list does not count).
    pub user_enabled: Vec<String>,
    pub disabled: Vec<String>,
    pub disable_user_extensions: bool,
}

impl DockStartup {
    /// Whether the dock is on and asks to start on the desktop.
    pub fn skips_overview(&self) -> bool {
        let extension = !self.disable_user_extensions
            && UUIDS.iter().any(|uuid| {
                self.user_enabled.iter().any(|e| e == uuid)
                    && !self.disabled.iter().any(|d| d == uuid)
            });
        self.disable_overview && (self.enabled || extension)
    }

    /// The installed settings now; what is missing reads as GNOME's
    /// default (no dock, the overview at login).
    pub fn read() -> Self {
        use gio::prelude::SettingsExt as _;
        // Read on the main thread, which runs no GLib main loop.
        crate::settings_backend::start();
        let open = |id: &str| {
            let schema = gio::SettingsSchemaSource::default()?.lookup(id, true)?;
            Some((
                gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None),
                schema,
            ))
        };
        let mut startup = Self::default();
        if let Some((dock, schema)) = open(DOCK_SCHEMA) {
            let flag = |key: &str| {
                schema.has_key(key)
                    && schema.key(key).value_type().as_str() == "b"
                    && dock.boolean(key)
            };
            startup.enabled = flag("enabled");
            startup.disable_overview = flag("disable-overview-on-startup");
        }
        if !startup.disable_overview {
            return startup;
        }
        if let Some((shell, schema)) = open(SHELL_SCHEMA) {
            let typed = |key: &str, ty: &str| {
                schema.has_key(key) && schema.key(key).value_type().as_str() == ty
            };
            if typed("enabled-extensions", "as") {
                startup.user_enabled = shell
                    .user_value("enabled-extensions")
                    .and_then(|v| v.get::<Vec<String>>())
                    .unwrap_or_default();
            }
            if typed("disabled-extensions", "as") {
                startup.disabled = shell
                    .value("disabled-extensions")
                    .get::<Vec<String>>()
                    .unwrap_or_default();
            }
            startup.disable_user_extensions =
                typed("disable-user-extensions", "b") && shell.boolean("disable-user-extensions");
        }
        startup
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_dock_that_is_on_skips_the_startup_overview() {
        let mut startup = DockStartup::default();
        assert!(!startup.skips_overview(), "GNOME's default");
        startup.disable_overview = true;
        assert!(!startup.skips_overview(), "no dock, nothing to skip for");
        startup.enabled = true;
        assert!(startup.skips_overview());
        startup.enabled = false;
        startup.user_enabled = vec!["dash-to-dock@micxgx.gmail.com".into()];
        assert!(startup.skips_overview(), "the extension's UUID turns it on");
        startup.disabled = startup.user_enabled.clone();
        assert!(!startup.skips_overview(), "listed as disabled");
        startup.disabled.clear();
        startup.disable_user_extensions = true;
        assert!(!startup.skips_overview(), "user extensions off");
        startup.disable_user_extensions = false;
        startup.user_enabled = vec!["ubuntu-dock@ubuntu.com".into()];
        assert!(startup.skips_overview());
        startup.disable_overview = false;
        assert!(!startup.skips_overview());
    }
}
