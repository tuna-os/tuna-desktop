//! What the settings tools may touch.
//!
//! Only the schemas [docs/settings-map.md](../../../docs/settings-map.md)
//! documents: the keys Tuna Desktop reads (or that GTK reads for it), so a
//! change an agent makes is one the desktop is known to honour. A schema
//! that is not listed here is refused for reading and writing alike; the
//! agent is told to ask the user to change it by hand. A unit test keeps
//! this list and the document in step.

/// Schemas the settings tools accept.
pub const SETTINGS_SCHEMAS: &[&str] = &[
    // Tuna Desktop's own schema (share/glib-2.0/schemas/org.tuna.shell.gschema.xml).
    "org.tuna.shell.audio-devices",
    "org.tuna.shell.blur",
    "org.tuna.shell.blur-my-shell",
    "org.tuna.shell.blur-my-shell.applications",
    "org.tuna.shell.blur-my-shell.dash-to-dock",
    "org.tuna.shell.blur-my-shell.panel",
    "org.tuna.shell.brightness",
    "org.tuna.shell.caffeine",
    "org.tuna.shell.clipboard",
    "org.tuna.shell.color-filter",
    "org.tuna.shell.dock",
    "org.tuna.shell.keyboard",
    "org.tuna.shell.magnifier",
    "org.tuna.shell.mosaic",
    "org.tuna.shell.panel",
    "org.tuna.shell.pointer",
    "org.tuna.shell.quick-settings",
    "org.tuna.shell.strip",
    "org.tuna.shell.strip.keybindings",
    "org.tuna.shell.updates",
    "org.tuna.shell.workspaces",
    "org.tuna.shell.wm",
    // GNOME 51's schemas, as the settings map lists them.
    "org.gnome.desktop.a11y",
    "org.gnome.desktop.a11y.applications",
    "org.gnome.desktop.a11y.interface",
    "org.gnome.desktop.a11y.keyboard",
    "org.gnome.desktop.a11y.magnifier",
    "org.gnome.desktop.a11y.mouse",
    "org.gnome.desktop.app-folders",
    "org.gnome.desktop.background",
    "org.gnome.desktop.input-sources",
    "org.gnome.desktop.interface",
    "org.gnome.desktop.media-handling",
    "org.gnome.desktop.notifications",
    "org.gnome.desktop.peripherals.keyboard",
    "org.gnome.desktop.peripherals.mouse",
    "org.gnome.desktop.peripherals.pointingstick",
    "org.gnome.desktop.peripherals.touchpad",
    "org.gnome.desktop.peripherals.touchscreen",
    "org.gnome.desktop.peripherals.trackball",
    "org.gnome.desktop.screensaver",
    "org.gnome.desktop.search-providers",
    "org.gnome.desktop.session",
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.desktop.wm.preferences",
    "org.gnome.mutter",
    "org.gnome.mutter.keybindings",
    "org.gnome.settings-daemon.peripherals.touchscreen",
    "org.gnome.settings-daemon.plugins.color",
    "org.gnome.settings-daemon.plugins.media-keys",
    "org.gnome.settings-daemon.plugins.power",
    "org.gnome.shell",
    "org.gnome.shell.app-switcher",
    "org.gnome.shell.keybindings",
    "org.gnome.shell.window-switcher",
];

/// Keys inside an allowed schema that are not an agent's to change: the
/// desktop's own bookkeeping (one-time migration flags, lists the shell
/// writes for itself, history), and switches that let other programs
/// control the desktop, which only the user turns on. Readable, never
/// written by an agent.
pub const READ_ONLY_KEYS: &[(&str, &str)] = &[
    ("org.tuna.shell.audio-devices", "migrated"),
    ("org.tuna.shell.audio-devices", "available-output-names"),
    ("org.tuna.shell.audio-devices", "available-input-names"),
    ("org.tuna.shell.caffeine", "migrated"),
    // Opens the strip to scripts over D-Bus (#2014): the user's switch.
    ("org.tuna.shell.strip", "scripting"),
    ("org.tuna.shell.wm", "previous-layout-mode"),
    ("org.tuna.shell.wm", "last-selected-layout-mode"),
    ("org.tuna.shell.wm", "scrolling-tour-offer"),
    ("org.tuna.shell.wm", "mosaic-tour-offer"),
    ("org.gnome.shell", "command-history"),
    ("org.gnome.shell", "welcome-dialog-last-shown-version"),
];

/// Allowed schemas an agent may read but never write: the lock screen
/// and the idle delay that starts it. An agent that could turn off
/// screen locking could leave an unattended session open, so these stay
/// with the user (#1914).
pub const READ_ONLY_SCHEMAS: &[&str] =
    &["org.gnome.desktop.screensaver", "org.gnome.desktop.session"];

/// Whether the settings tools accept `schema`.
pub fn schema_allowed(schema: &str) -> bool {
    SETTINGS_SCHEMAS.contains(&schema)
}

/// Whether `key` of an allowed `schema` may be written.
pub fn key_writable(schema: &str, key: &str) -> bool {
    !READ_ONLY_SCHEMAS.contains(&schema) && !READ_ONLY_KEYS.contains(&(schema, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_screen_settings_are_readable_but_never_writable() {
        for schema in READ_ONLY_SCHEMAS {
            assert!(schema_allowed(schema), "{schema} should stay readable");
        }
        assert!(!key_writable(
            "org.gnome.desktop.screensaver",
            "lock-enabled"
        ));
        assert!(!key_writable("org.gnome.desktop.screensaver", "lock-delay"));
        assert!(!key_writable("org.gnome.desktop.session", "idle-delay"));
        assert!(key_writable("org.gnome.desktop.interface", "color-scheme"));
    }

    const SETTINGS_MAP: &str = include_str!("../../../docs/settings-map.md");

    #[test]
    fn every_allowed_schema_is_documented_in_the_settings_map() {
        for schema in SETTINGS_SCHEMAS {
            let documented = SETTINGS_MAP.contains(&format!("{schema} "))
                || SETTINGS_MAP.contains(&format!("{schema},"))
                || SETTINGS_MAP.contains(&format!("## {schema}\n"))
                || (schema.starts_with("org.gnome.desktop.a11y")
                    && SETTINGS_MAP.contains("org.gnome.desktop.a11y.*"));
            assert!(documented, "{schema} is not in docs/settings-map.md");
        }
    }

    #[test]
    fn every_schema_the_settings_map_tables_name_is_allowed_or_excused() {
        // Rows that name a schema in their first cell.
        let excused = [
            // The a11y wildcard row: its schemas are listed one by one.
            "org.gnome.desktop.a11y.",
            // Relocatable (one per app path): the tools take fixed-path
            // schemas only.
            "org.gnome.desktop.notifications.application",
            // Compass's list-windows consent grants (#1940): the user sets
            // them through the consent prompt, so the settings tools never
            // touch them.
            "org.tuna.shell.launcher",
            // Hide from Screen Sharing (#1725): turning it off shows windows
            // the user hid, so only the user does.
            "org.tuna.shell.privacy",
            // The default coding agent and its shortcut (#1912): which
            // agent runs, and how it opens, are the user's choice, never
            // an agent's.
            "org.tuna.shell",
            "org.tuna.shell.keybindings",
            // Whether apps may open the screenshot UI through the portal
            // (#590): screen capture policy stays with the user.
            "org.tuna.shell.screenshot",
            // Overlay windows (#3515): what may cover every other window, on
            // every workspace, stays with the user.
            "org.tuna.shell.scratch",
            // Read Aloud's read-notifications speaks private messages out
            // loud: whether to do that stays with the user.
            "org.tuna.speech",
        ];
        for line in SETTINGS_MAP.lines() {
            let Some(cell) = line.strip_prefix("| ") else {
                continue;
            };
            let first = cell.split('|').next().unwrap_or_default();
            for word in first.split([' ', ',', ';', '`']) {
                // D-Bus names (org.gnome.SettingsDaemon.Color) carry capitals;
                // schema ids never do.
                if !word.starts_with("org.")
                    || word.contains('/')
                    || word.chars().any(|c| c.is_ascii_uppercase())
                {
                    continue;
                }
                let word = word.trim_end_matches('*');
                if excused.contains(&word) {
                    continue;
                }
                assert!(schema_allowed(word), "{word} is documented but not allowed");
            }
        }
    }

    #[test]
    fn extension_switches_and_unlisted_schemas_are_refused() {
        // Enabling extensions grants capabilities: only the dedicated tool
        // writes it (crate::extensions), never set_setting.
        assert!(!schema_allowed("org.tuna.shell.extensions"));
        assert!(!schema_allowed("org.gnome.desktop.lockdown"));
        // Compass's list-windows consent grants (#1940): the user sets them
        // through the consent prompt, never the agent.
        assert!(!schema_allowed("org.tuna.shell.launcher"));
        // Which apps' requests may open the screenshot UI (#590).
        assert!(!schema_allowed("org.tuna.shell.screenshot"));
        // Which windows may cover every other one (#3515).
        assert!(!schema_allowed("org.tuna.shell.scratch"));
        assert!(!schema_allowed("org.gnome.online-accounts"));
        assert!(!schema_allowed("ca.desrt.dconf-editor.Settings"));
        assert!(!schema_allowed(""));
        assert!(!schema_allowed("org.tuna.shell.blur "));
    }

    #[test]
    fn strip_scripting_is_readable_but_never_writable() {
        assert!(schema_allowed("org.tuna.shell.strip"));
        assert!(!key_writable("org.tuna.shell.strip", "scripting"));
        assert!(key_writable("org.tuna.shell.strip", "gaps"));
    }

    #[test]
    fn bookkeeping_keys_are_read_only() {
        assert!(!key_writable("org.tuna.shell.caffeine", "migrated"));
        assert!(key_writable("org.tuna.shell.caffeine", "user-enabled"));
        for (schema, _) in READ_ONLY_KEYS {
            assert!(schema_allowed(schema), "{schema}");
        }
    }
}
