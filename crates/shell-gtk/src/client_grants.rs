//! Which apps may use the shell's guarded interfaces, without a toolkit:
//! the verdicts saved in `org.tuna.shell.launcher`, and what the prompts
//! ask. [`CLIPBOARD`] is `org.tuna.Shell.ClipboardHistory1`
//! (clipboard_consent.rs), [`WINDOWS`] Compass's window list
//! (windows_consent.rs); neither grants the other.

use std::path::PathBuf;

use gio::prelude::*;

use crate::compass_windows::{update_client_lists, SCHEMA};

/// The keys with an interface's allowed and denied app ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lists {
    pub allowed: &'static str,
    pub denied: &'static str,
}

/// To see and paste the clipboard history.
pub const CLIPBOARD: Lists = Lists {
    allowed: "clipboard-history-allowed-clients",
    denied: "clipboard-history-denied-clients",
};

/// To see and switch the windows.
pub const WINDOWS: Lists = Lists {
    allowed: crate::compass_windows::ALLOWED_KEY,
    denied: crate::compass_windows::DENIED_KEY,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Deny,
    Escape,
    Close,
}

impl Choice {
    /// The verdict to save and send; `None` saves nothing.
    pub fn verdict(self) -> Option<bool> {
        match self {
            Self::Allow => Some(true),
            Self::Deny | Self::Escape => Some(false),
            Self::Close => None,
        }
    }
}

/// `org.tuna.shell.launcher`, when installed with the keys of `lists`.
pub fn settings(lists: Lists) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    (schema.has_key(lists.allowed) && schema.has_key(lists.denied))
        .then(|| gio::Settings::new(SCHEMA))
}

/// `(allowed, denied)` from the settings; both empty without the schema.
pub fn read_clients(settings: Option<&gio::Settings>, lists: Lists) -> (Vec<String>, Vec<String>) {
    let Some(settings) = settings else {
        return (Vec::new(), Vec::new());
    };
    let read = |key: &str| {
        settings
            .strv(key)
            .iter()
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty())
            .collect()
    };
    (read(lists.allowed), read(lists.denied))
}

/// Saves the user's verdict on `app_id`.
pub fn write_verdict(settings: Option<&gio::Settings>, lists: Lists, app_id: &str, allow: bool) {
    let Some(settings) = settings else {
        return;
    };
    let (allowed, denied) = read_clients(Some(settings), lists);
    let (next_allowed, next_denied) = update_client_lists(&allowed, &denied, app_id, allow);
    let allowed_refs: Vec<&str> = next_allowed.iter().map(String::as_str).collect();
    let denied_refs: Vec<&str> = next_denied.iter().map(String::as_str).collect();
    let _ = settings.set_strv(lists.allowed, allowed_refs.as_slice());
    let _ = settings.set_strv(lists.denied, denied_refs.as_slice());
}

fn desktop_id(app: &str) -> String {
    if app.ends_with(".desktop") {
        app.to_owned()
    } else {
        format!("{app}.desktop")
    }
}

/// Resolve an application's display name from XDG desktop entries,
/// falling back to the app id itself when no desktop file exists.
pub fn display_name(app: &str, dirs: &[PathBuf]) -> String {
    let file = desktop_id(app);
    let stem = file.trim_end_matches(".desktop");
    let desktop = (!stem.contains('/'))
        .then(|| dirs.iter().map(|dir| dir.join(&file)).find(|p| p.is_file()))
        .flatten();
    desktop
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name)
        .unwrap_or_else(|| app.to_owned())
}

/// The question about `name`.
pub fn title(lists: Lists, name: &str) -> String {
    let what = if lists == WINDOWS {
        "see and switch your windows"
    } else {
        "see and paste your clipboard history"
    };
    format!("Allow “{name}” to {what}?")
}

/// The line under the question.
pub fn detail(lists: Lists) -> &'static str {
    if lists == WINDOWS {
        "It will see the titles of your open windows, and can focus or close them."
    } else {
        "You can change this permission in settings."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_title_uses_app_name_and_expected_question() {
        assert_eq!(
            title(CLIPBOARD, "Compass"),
            "Allow “Compass” to see and paste your clipboard history?"
        );
        assert_eq!(
            title(WINDOWS, "Compass"),
            "Allow “Compass” to see and switch your windows?"
        );
    }

    #[test]
    fn display_name_reads_desktop_entry_or_falls_back_to_app_id() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.tunaos.compass.desktop"),
            "[Desktop Entry]\nName=Compass\nExec=compass\nType=Application\n",
        )
        .unwrap();
        assert_eq!(
            display_name("org.tunaos.compass", &[dir.path().to_path_buf()]),
            "Compass"
        );
        assert_eq!(
            display_name("org.example.Missing", &[dir.path().to_path_buf()]),
            "org.example.Missing"
        );
        assert_eq!(display_name("sub/evil", &[]), "sub/evil");
    }

    #[test]
    fn choices_map_allow_deny_escape_and_close() {
        assert_eq!(Choice::Allow.verdict(), Some(true));
        assert_eq!(Choice::Deny.verdict(), Some(false));
        assert_eq!(Choice::Escape.verdict(), Some(false));
        // Closing unanswered saves nothing and denies nothing.
        assert_eq!(Choice::Close.verdict(), None);
    }

    #[test]
    fn verdicts_are_saved_to_the_launcher_clipboard_keys() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.path().join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return;
        }
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(read_clients(Some(&settings), CLIPBOARD), (vec![], vec![]));
        write_verdict(Some(&settings), CLIPBOARD, "org.tunaos.compass", true);
        write_verdict(Some(&settings), CLIPBOARD, "org.example.Spy", false);
        assert_eq!(
            read_clients(Some(&settings), CLIPBOARD),
            (
                vec!["org.tunaos.compass".to_owned()],
                vec!["org.example.Spy".to_owned()]
            )
        );
        // The list-windows grant is separate.
        assert_eq!(read_clients(Some(&settings), WINDOWS), (vec![], vec![]));
        write_verdict(Some(&settings), WINDOWS, "org.tunaos.compass", true);
        write_verdict(Some(&settings), WINDOWS, "org.tunaos.compass", false);
        assert_eq!(
            read_clients(Some(&settings), WINDOWS),
            (vec![], vec!["org.tunaos.compass".to_owned()])
        );
        assert_eq!(
            read_clients(Some(&settings), CLIPBOARD).0,
            ["org.tunaos.compass"]
        );
        // The clipboard preferences schema carries no grant.
        let prefs = source.lookup("org.tuna.shell.clipboard", false).unwrap();
        assert!(!prefs.has_key("allowed-clients") && !prefs.has_key(CLIPBOARD.allowed));
    }
}
