//! The app that shows software to install and update.

use gio::prelude::*;

/// The installed app among `apps` whose desktop id is `store_app_id`
/// (with or without `.desktop`).
pub fn find_store<'a>(store_app_id: &str, apps: &'a [gio::AppInfo]) -> Option<&'a gio::AppInfo> {
    let wanted = format!("{}.desktop", store_app_id.trim_end_matches(".desktop"));
    apps.iter()
        .find(|info| info.id().is_some_and(|id| id == wanted))
}

/// The store: `org.tuna.shell.app-menu store-app-id` if that app is
/// installed; with the key empty, whatever handles `appstream:` URIs.
pub fn store_app() -> Option<gio::AppInfo> {
    thread_local! {
        static SETTINGS: Option<gio::Settings> = crate::settings("org.tuna.shell.app-menu");
    }
    let id = SETTINGS
        .with(|s| s.as_ref().map(|s| s.string("store-app-id").to_string()))
        .unwrap_or_default();
    if id.is_empty() {
        gio::AppInfo::default_for_uri_scheme("appstream")
    } else {
        find_store(&id, &gio::AppInfo::all()).cloned()
    }
}

/// Whether a desktop file path is a Flatpak export, as Bazaar
/// Companion tells (`/var/lib/flatpak/exports/share/applications/`,
/// `~/.local/share/flatpak/exports/share/applications/`, or any
/// installation's `…/flatpak/exports/share/applications/`).
pub fn is_flatpak_export(path: &str) -> bool {
    path.contains("/flatpak/exports/share/applications/")
}

/// The store page for desktop id `id` (with or without `.desktop`).
pub fn appstream_uri(id: &str) -> String {
    format!("appstream:{}", id.strip_suffix(".desktop").unwrap_or(id))
}

/// Whether the desktop file `file` resolves to, in XDG order, is a Flatpak
/// export (gio 0.22 has no `DesktopAppInfo`).
pub fn is_flatpak(file: &str) -> bool {
    tuna_shell_host::apps::default_app_dirs()
        .iter()
        .map(|dir| dir.join(file))
        .find(|path| path.is_file())
        .is_some_and(|path| is_flatpak_export(&path.to_string_lossy()))
}

/// A Flatpak app's store page (Bazaar Companion's `_openInBazaar`): the
/// store launched with `appstream:<id>`.
pub fn open_store_page(id: &str) {
    let Some(store) = store_app() else { return };
    let context = tuna_shell_host::apps::application_launch_context();
    if let Err(e) = store.launch_uris(&[&appstream_uri(id)], Some(&context)) {
        eprintln!("{}: App Details: {e}", crate::NAME);
    }
}

/// `org.tuna.shell.app-menu flatpak-store-pages`: Bazaar Companion's
/// App Details and Uninstall for Flatpak apps (docs/extension-ports.md).
/// Off by default, so the menu is GNOME 51's; an image such as Ohio turns
/// it on for its Dakota heritage.
pub fn store_pages_enabled() -> bool {
    thread_local! {
        static SETTINGS: Option<gio::Settings> = crate::settings("org.tuna.shell.app-menu");
    }
    SETTINGS.with(|s| s.as_ref().is_some_and(|s| s.boolean("flatpak-store-pages")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatpak_exports_are_told_apart() {
        for path in [
            "/var/lib/flatpak/exports/share/applications/org.mozilla.firefox.desktop",
            "/home/u/.local/share/flatpak/exports/share/applications/io.github.kolunmi.Bazaar.desktop",
            "/mnt/extra/flatpak/exports/share/applications/com.example.App.desktop",
        ] {
            assert!(is_flatpak_export(path), "{path}");
        }
        for path in [
            "/usr/share/applications/org.gnome.Nautilus.desktop",
            "/home/u/.local/share/applications/flatpak.desktop",
        ] {
            assert!(!is_flatpak_export(path), "{path}");
        }
        assert_eq!(
            appstream_uri("org.mozilla.firefox.desktop"),
            "appstream:org.mozilla.firefox"
        );
        assert_eq!(
            appstream_uri("org.mozilla.firefox"),
            "appstream:org.mozilla.firefox"
        );
    }
}
