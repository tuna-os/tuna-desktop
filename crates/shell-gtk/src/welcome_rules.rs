//! When GNOME Shell's welcome dialog ("Welcome to <OS>") is due, and the
//! system it names:
//! gnome-shell `js/ui/welcomeDialog.js`, opened at startup by
//! `main.js` `_handleShowWelcomeScreen` (#1196).
//!
//! The session shows it once: when `org.gnome.shell
//! welcome-dialog-last-shown-version` predates `40.beta`, the key is set to
//! the shell's version and the dialog opens, if it has something to offer:
//! the key is written either way, so installing an offer later does not
//! bring the dialog back. A live medium is left alone: the installer is
//! what belongs on screen there.

use std::cmp::Ordering;

use gio::prelude::*;

use crate::i18n::tr;

/// `org.gnome.shell`'s key for the last version the dialog was shown for.
pub const KEY: &str = "welcome-dialog-last-shown-version";
/// `WELCOME_DIALOG_LAST_TOUR_CHANGE`: shown again for any version of the
/// tour older than this.
pub const LAST_TOUR_CHANGE: &str = "40.beta";
/// The dialog's image is 300 px square (`.welcome-dialog-image`).
pub const IMAGE_SIZE: i32 = 300;

/// `_GNOMEversionToNumber`: numbers as `Number()` reads them, the
/// pre-release words ordered before every release, anything else NaN.
fn version_number(part: &str) -> Option<f64> {
    let part = if part.is_empty() { "0" } else { part };
    match part {
        "alpha" => return Some(-3.0),
        "beta" => return Some(-2.0),
        "rc" => return Some(-1.0),
        _ => {}
    }
    let part = part.trim();
    if part.is_empty() {
        return Some(0.0);
    }
    // `Number()` takes decimal and exponent forms, not Rust's `inf`/`nan`.
    if !part
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
    {
        return None;
    }
    part.parse().ok()
}

/// `Util.GNOMEversionCompare`: older, equal or newer, element by element
/// on dotted parts; a missing part reads 0 and an unreadable one (NaN)
/// compares equal to everything.
pub fn version_compare(version1: &str, version2: &str) -> Ordering {
    let (v1, v2): (Vec<&str>, Vec<&str>) =
        (version1.split('.').collect(), version2.split('.').collect());
    for i in 0..v1.len().max(v2.len()) {
        let a = version_number(v1.get(i).copied().unwrap_or("0"));
        let b = version_number(v2.get(i).copied().unwrap_or("0"));
        if let (Some(a), Some(b)) = (a, b) {
            if a < b {
                return Ordering::Less;
            }
            if a > b {
                return Ordering::Greater;
            }
        }
    }
    Ordering::Equal
}

/// `_handleShowWelcomeScreen`'s test: the dialog is due when the last
/// version it was shown for predates [`LAST_TOUR_CHANGE`].
pub fn due(last_shown: &str) -> bool {
    version_compare(LAST_TOUR_CHANGE, last_shown) == Ordering::Greater
}

/// One `KEY=value` of an os-release file, unquoted as the spec's shell
/// syntax allows.
fn os_release_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        Some(value.replace("\\\"", "\"").replace("\\\\", "\\"))
    })
}

/// `_getOSName`: `PRETTY_NAME`, else `NAME` and `VERSION`, else GNOME
/// plus the major version.
pub fn os_name(os_release: &str, shell_version: &str) -> String {
    if let Some(pretty) = os_release_value(os_release, "PRETTY_NAME").filter(|v| !v.is_empty()) {
        return pretty;
    }
    if let Some(name) = os_release_value(os_release, "NAME").filter(|v| !v.is_empty()) {
        return match os_release_value(os_release, "VERSION").filter(|v| !v.is_empty()) {
            Some(version) => format!("{name} {version}"),
            None => name,
        };
    }
    let major = shell_version.split('.').next().unwrap_or(shell_version);
    format!("GNOME {major}")
}

/// Whether the kernel command line says this is a live medium.
pub fn live_medium(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|arg| {
        let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
        // tunaOS's media, and dracut's live boot.
        matches!(key, "tunaos.live" | "rd.live.image")
            || (key == "root" && value.starts_with("live:"))
    })
}

/// The dialog's title.
pub fn title(os_name: &str) -> String {
    tr("Welcome to %s").replacen("%s", os_name, 1)
}

/// The system's os-release file.
pub fn os_release() -> String {
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
}

/// The icon `os-release` names as the OS logo.
pub fn logo(os_release: &str) -> Option<String> {
    os_release_value(os_release, "LOGO").filter(|logo| !logo.is_empty())
}

/// Whether this session may show the dialog at all.
pub fn allowed(settings: &gio::Settings) -> bool {
    // GNOME shows a privileged-user warning instead of the welcome.
    rustix::process::geteuid().as_raw() != 0
        // Nothing over the installer, and nothing recorded for the medium's user.
        && !std::fs::read_to_string("/proc/cmdline").is_ok_and(|cmdline| live_medium(&cmdline))
        && settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
}

/// Whether this session has to show the dialog.
pub fn wanted(settings: &gio::Settings) -> bool {
    allowed(settings) && due(settings.string(KEY).as_str())
}

/// Records that the dialog was shown, which GNOME does whether or not it
/// could open.
pub fn shown(settings: &gio::Settings, shell_version: &str) {
    if let Err(error) = settings.set_string(KEY, shell_version) {
        eprintln!("tuna-shell: {KEY} not saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_like_gnome_shell() {
        // Util.GNOMEversionCompare: pre-release words sort before releases.
        assert_eq!(version_compare("40.beta", "40.0"), Ordering::Less);
        assert_eq!(version_compare("40.beta", "40.beta"), Ordering::Equal);
        assert_eq!(version_compare("40.rc", "40.beta"), Ordering::Greater);
        assert_eq!(version_compare("40.alpha", "40.beta"), Ordering::Less);
        assert_eq!(version_compare("51.1", "51"), Ordering::Greater);
        assert_eq!(version_compare("51.0", "51"), Ordering::Equal);
        assert_eq!(version_compare("9", "40"), Ordering::Less);
        // The empty string is the oldest possible version.
        assert_eq!(version_compare("40.beta", ""), Ordering::Greater);
        // NaN parts never order.
        assert_eq!(version_compare("40.beta", "40.x"), Ordering::Equal);
    }

    #[test]
    fn dialog_is_due_until_the_shell_has_shown_it() {
        // The key's schema default (oldest version) and GNOME 3 era values.
        assert!(due(""));
        assert!(due("3.38"));
        assert!(due("39.0"));
        // Written after showing: the shell's version, never due again.
        assert!(!due("51.0"));
        assert!(!due("40.beta"));
        assert!(!due("40.0"));
        // "A huge number disables the dialog" (the key's description).
        assert!(!due("99999"));
    }

    #[test]
    fn welcome_stays_off_a_live_medium() {
        assert!(live_medium("BOOT_IMAGE=/vmlinuz quiet tunaos.live\n"));
        assert!(live_medium("tunaos.live=1 quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna rd.live.image quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna"));
        assert!(!live_medium("root=UUID=abc ro quiet tunaos.liveness"));
        assert!(!live_medium(""));
    }

    #[test]
    fn os_name_follows_os_info() {
        let pretty = "NAME=\"Tuna\"\nVERSION=\"1\"\nPRETTY_NAME=\"Tuna OS Marlin\"\n";
        assert_eq!(os_name(pretty, "51.0"), "Tuna OS Marlin");
        assert_eq!(
            os_name("NAME=Fedora\nVERSION=\"43 (Workstation)\"\n", "51.0"),
            "Fedora 43 (Workstation)"
        );
        assert_eq!(os_name("NAME='Arch Linux'\n", "51.0"), "Arch Linux");
        assert_eq!(os_name("", "51.1"), "GNOME 51");
        assert_eq!(title("Tuna OS Marlin"), "Welcome to Tuna OS Marlin");
        assert_eq!(logo("LOGO=tuna-logo\n").as_deref(), Some("tuna-logo"));
        assert_eq!(logo("LOGO=\"\"\n"), None);
    }
}
