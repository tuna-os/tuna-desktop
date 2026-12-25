//! Shared pieces for the ported extensions (docs/extension-ports.md).
//!
//! - [`settings`]: an upstream GNOME extension schema read in place,
//!   from the ports' private compiled schema directory, so Dakota's
//!   dconf defaults and the user's own values apply unchanged.
//! - [`http`]: a minimal HTTP/1.1 client over a Unix or TCP socket for
//!   local daemons (Tailscale's LocalAPI, Syncthing's REST API), with
//!   timeouts and a response size cap.
//! - [`command`]: run a program with a timeout and a bounded output.
//!
//! Ports: [`tailscale`]. Tuna's own: [`agent_quota`].

pub mod agent_quota;
pub mod budslink;
pub mod command;
pub mod command_menu;
pub mod http;
pub mod power_status;
pub mod syncthing;
pub mod taildrop;
pub mod tailscale;
pub mod valent;

use std::io;
use std::path::PathBuf;

use gio::prelude::*;
use tuna_extension::protocol::Event;
use tuna_extension::sdk::Extension;

/// Read the shell's events on a thread of their own (which also answers
/// its pings) and hand each to `deliver`, so a port's loop can sleep until
/// there is work instead of polling the socket. `Ok(None)` or an error is
/// the last one; so is the one `deliver` refuses with `false`.
///
/// The pings are answered whatever the port's loop is doing, so the
/// shell's heartbeat no longer notices a loop that is stuck.
pub fn forward_events(
    mut ext: Extension,
    mut deliver: impl FnMut(io::Result<Option<Event>>) -> bool + Send + 'static,
) {
    std::thread::spawn(move || loop {
        let event = ext.next_event();
        let last = !matches!(event, Ok(Some(_)));
        if !deliver(event) || last {
            break;
        }
    });
}

/// Call `changed` whenever `key` of `settings` changes, from the thread
/// default context `settings` was made in, so a loop asleep in it wakes.
pub fn watch_setting(settings: &gio::Settings, key: &str, changed: impl Fn() + 'static) {
    settings.connect_changed(Some(key), move |_, _| changed());
    // GSettings subscribes to its backend (dconf then watches the path)
    // only on a read made while a handler is connected.
    let _ = settings.value(key);
}

/// The ports' private schema directory: upstream extension schemas,
/// compiled, kept out of `/usr/share/glib-2.0/schemas` so they never
/// clash with a distribution that still packages the GNOME extension.
pub const SCHEMA_DIR: &str = "/usr/share/tuna/extensions/schemas";

/// Where to look for the ports' schemas: `$TUNA_EXTENSION_SCHEMA_DIR`
/// (tests, source-tree runs), then [`SCHEMA_DIR`].
pub fn schema_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("TUNA_EXTENSION_SCHEMA_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    dirs.push(PathBuf::from(SCHEMA_DIR));
    dirs
}

/// Settings for `schema` from the ports' schema directory (falling back
/// to the system's schemas), or `None` when it is installed nowhere.
pub fn settings(schema: &str) -> Option<gio::Settings> {
    let parent = gio::SettingsSchemaSource::default();
    for dir in schema_dirs() {
        if !dir.join("gschemas.compiled").exists() {
            continue;
        }
        if let Ok(source) = gio::SettingsSchemaSource::from_directory(&dir, parent.as_ref(), false)
        {
            if let Some(found) = source.lookup(schema, true) {
                return Some(gio::Settings::new_full(
                    &found,
                    None::<&gio::SettingsBackend>,
                    None,
                ));
            }
        }
    }
    let found = parent?.lookup(schema, true)?;
    Some(gio::Settings::new_full(
        &found,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_from_a_private_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.example.port.gschema.xml"),
            r#"<schemalist><schema id="org.example.port" path="/org/example/port/">
                 <key name="flag" type="b"><default>true</default></key>
               </schema></schemalist>"#,
        )
        .unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::env::set_var("TUNA_EXTENSION_SCHEMA_DIR", dir.path());
        std::env::set_var("GSETTINGS_BACKEND", "memory");
        let s = settings("org.example.port").expect("found in the private dir");
        assert!(s.boolean("flag"));
        assert!(settings("org.example.missing").is_none());
    }

    #[test]
    fn a_watched_setting_reports_its_change() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.example.watch.gschema.xml"),
            r#"<schemalist><schema id="org.example.watch" path="/org/example/watch/">
                 <key name="flag" type="b"><default>false</default></key>
               </schema></schemalist>"#,
        )
        .unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup("org.example.watch", false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        let dirty = std::rc::Rc::new(std::cell::Cell::new(false));
        let mark = dirty.clone();
        watch_setting(&settings, "flag", move || mark.set(true));
        settings.set_boolean("flag", true).unwrap();
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(dirty.get(), "the change was not reported");
    }
}
