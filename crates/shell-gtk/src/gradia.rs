//! Gradia hand-off for saved screenshots.
//!
//! Dakota enables Gradia's GNOME Shell extension
//! (`gradia-integration@alexandervanhee.github.io`, GPL-3.0) by default.
//! It puts Gradia's annotation tools inside the screenshot UI. Tuna
//! keeps capture in the shell and hands the saved file to Gradia instead
//! (docs/extension-ports.md): when the Gradia app
//! (`be.alexandervanhee.gradia`) is installed, the "Screenshot captured"
//! notification offers **Open in Gradia** (the app, launched with the
//! file's URI, as the extension's `gio launch`) and **Extract Text**
//! (`flatpak run be.alexandervanhee.gradia --ocr-file=<path>`, the
//! extension's OCR). Without Gradia, or for a shot kept only on the
//! clipboard, the notification is unchanged.

use std::path::Path;
use std::rc::Rc;

use gio::prelude::*;

use crate::notify::NotifyUi;
use tuna_shell_host::notifications::Urgency;

/// Gradia's desktop id.
pub const APP_ID: &str = "be.alexandervanhee.gradia.desktop";
/// The notification's actions: (key, label).
pub const OPEN: &str = "gradia-open";
pub const OCR: &str = "gradia-ocr";

/// The actions a saved screenshot's notification carries.
pub fn actions(gradia_installed: bool, saved_to_file: bool) -> Vec<(String, String)> {
    if !(gradia_installed && saved_to_file) {
        return Vec::new();
    }
    vec![
        (OPEN.to_owned(), "Open in Gradia".to_owned()),
        (OCR.to_owned(), "Extract Text".to_owned()),
    ]
}

/// The OCR command for `path` (the extension's `--ocr-file`).
pub fn ocr_command(path: &Path) -> Vec<String> {
    vec![
        "flatpak".to_owned(),
        "run".to_owned(),
        "be.alexandervanhee.gradia".to_owned(),
        format!("--ocr-file={}", path.display()),
    ]
}

/// Gradia's app info, when installed (gio 0.22 has no
/// `DesktopAppInfo`, so scan the installed apps).
fn gradia() -> Option<gio::AppInfo> {
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(APP_ID))
}

/// Post "Screenshot captured" for a shot saved at `path` (`None`: kept
/// on the clipboard only), with Gradia's actions when it is installed.
pub fn post_saved(
    notify: &Rc<NotifyUi>,
    source: &str,
    summary: &str,
    body: &str,
    path: Option<&Path>,
) {
    const ICON: &str = "screenshot-recorded-symbolic";
    let app = path.filter(|_| enabled()).and_then(|_| gradia());
    let actions = actions(app.is_some(), path.is_some());
    let (Some(app), Some(path), false) = (app, path, actions.is_empty()) else {
        if let Some(id) =
            notify.post_with_actions(source, ICON, summary, body, &[], Urgency::Normal, None)
        {
            notify.transient(id);
        }
        return;
    };
    let Some(id) =
        notify.post_with_actions(source, ICON, summary, body, &actions, Urgency::Normal, None)
    else {
        return;
    };
    notify.transient(id);
    let uri = gio::File::for_path(path).uri().to_string();
    notify.on_notification_action(
        id,
        OPEN,
        Rc::new(move || {
            let context = tuna_shell_host::apps::application_launch_context();
            if let Err(e) = app.launch_uris(&[uri.as_str()], Some(&context)) {
                eprintln!("{}: Open in Gradia: {e}", crate::NAME);
            }
        }),
    );
    let command = ocr_command(path);
    notify.on_notification_action(
        id,
        OCR,
        Rc::new(move || {
            let spawned = std::process::Command::new(&command[0])
                .args(&command[1..])
                .stdin(std::process::Stdio::null())
                .spawn();
            match spawned {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(e) => eprintln!("{}: Extract Text: {e}", crate::NAME),
            }
        }),
    );
}

/// `org.tuna.shell.screenshot gradia-integration`: Gradia's actions on
/// the screenshot notification (docs/extension-ports.md). Off by default,
/// so the notification is GNOME 51's; an image such as Ohio turns it on
/// for its Dakota heritage.
fn enabled() -> bool {
    thread_local! {
        static SETTINGS: Option<gio::Settings> = crate::settings("org.tuna.shell.screenshot");
    }
    SETTINGS.with(|s| s.as_ref().is_some_and(|s| s.boolean("gradia-integration")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_only_with_gradia_and_a_file() {
        let labels = |a: Vec<(String, String)>| a.into_iter().map(|(_, l)| l).collect::<Vec<_>>();
        assert_eq!(
            labels(actions(true, true)),
            ["Open in Gradia", "Extract Text"]
        );
        assert!(actions(false, true).is_empty());
        assert!(actions(true, false).is_empty());
        assert!(actions(false, false).is_empty());
    }

    #[test]
    fn ocr_runs_gradia_on_the_file() {
        assert_eq!(
            ocr_command(Path::new(
                "/home/u/Pictures/Screenshots/Screenshot From 2026-12-04.png"
            )),
            [
                "flatpak",
                "run",
                "be.alexandervanhee.gradia",
                "--ocr-file=/home/u/Pictures/Screenshots/Screenshot From 2026-12-04.png"
            ]
        );
    }
}
