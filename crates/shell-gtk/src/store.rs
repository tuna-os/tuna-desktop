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
