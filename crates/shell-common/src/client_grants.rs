//! What the prompts for the shell's guarded interfaces ask, without a toolkit.
//! [`CLIPBOARD`] is `org.tuna.Shell.ClipboardHistory1`, [`WINDOWS`] Compass's
//! window list; neither grants the other. The saved verdicts and the pending
//! requests are `tuna_shell_agents::{clipboard_consent, windows_consent}`.

use std::path::PathBuf;

/// What an app asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// To see and paste the clipboard history.
    Clipboard,
    /// To see and switch the windows.
    Windows,
}

pub use Access::{Clipboard as CLIPBOARD, Windows as WINDOWS};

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
pub fn title(access: Access, name: &str) -> String {
    let what = if access == WINDOWS {
        "see and switch your windows"
    } else {
        "see and paste your clipboard history"
    };
    format!("Allow “{name}” to {what}?")
}

/// The line under the question.
pub fn detail(access: Access) -> &'static str {
    if access == WINDOWS {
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
}
