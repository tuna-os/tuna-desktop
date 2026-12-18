//! A test-only answer to "has the shell seen this setting yet?".
//!
//! A proof that runs `gsettings set` and acts at once can still meet the
//! old value in the shell: the proofs' keyfile GSettings backend tells the
//! shell about a write only when its file monitor fires, tens of
//! milliseconds later (#1809, #1997's G-BRIGHTNESS-FLOOR). With
//! `TUNA_SETTINGS_PROBE` set, the shell owns `org.tuna.Shell.SettingsProbe`
//! and answers `Holds(schema, key, value)`: whether its own GSettings
//! backend holds `value` (text as `gsettings get` prints it) for the key,
//! and what it holds, printed the same way.
//!
//! Every `GSettings` in the process shares that backend, and the backend
//! reloads its file and emits `changed` on the main loop, the same loop
//! that answers this call. So once `Holds` says yes, every
//! `changed` handler in the shell has already run. The proofs' shared
//! `tuna_gsettings_set` (`scripts/lib/tuna-settings.sh`) polls it after
//! each write. Without the variable nothing is owned, so a session never
//! exposes it.

use gio::prelude::*;
use glib::variant::ToVariant;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub const ENV: &str = "TUNA_SETTINGS_PROBE";
const NAME: &str = "org.tuna.Shell.SettingsProbe";
const PATH: &str = "/org/tuna/Shell/SettingsProbe";
const XML: &str = r#"<node><interface name="org.tuna.Shell.SettingsProbe">
<method name="Holds"><arg type="s" direction="in" name="schema"/><arg type="s" direction="in" name="key"/><arg type="s" direction="in" name="value"/><arg type="b" direction="out" name="holds"/><arg type="s" direction="out" name="current"/></method>
</interface></node>"#;
const UNKNOWN_SCHEMA: &str = "org.tuna.Shell.SettingsProbe.Error.UnknownSchema";
const UNKNOWN_KEY: &str = "org.tuna.Shell.SettingsProbe.Error.UnknownKey";
const BAD_VALUE: &str = "org.tuna.Shell.SettingsProbe.Error.BadValue";

/// `SCHEMA` or `SCHEMA:PATH`, as `gsettings` takes it, split into the
/// schema id and the path of a relocatable schema.
pub fn split_schema(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once(':') {
        Some((schema, path)) if !path.is_empty() => (schema, Some(path)),
        Some((schema, _)) => (schema, None),
        None => (arg, None),
    }
}

/// A GSettings path: starts and ends with `/` and has no `//`.
fn valid_path(path: &str) -> bool {
    path.starts_with('/') && path.ends_with('/') && !path.contains("//")
}

#[derive(Debug, PartialEq, Eq)]
enum Lookup {
    Schema,
    Key,
    Value,
}

#[derive(Default)]
struct Probe {
    /// One `GSettings` per schema and path asked about, kept so polling
    /// does not build a new object on every call.
    settings: RefCell<HashMap<String, gio::Settings>>,
}

impl Probe {
    /// Whether the shell holds `want` for the key, and what it holds.
    fn holds(&self, schema_arg: &str, key: &str, want: &str) -> Result<(bool, String), Lookup> {
        let (schema_id, path) = split_schema(schema_arg);
        let schema = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(schema_id, true))
            .ok_or(Lookup::Schema)?;
        if !schema.has_key(key) {
            return Err(Lookup::Key);
        }
        // A relocatable schema needs its path, and a fixed one takes none.
        // GSettings aborts the process on a malformed path, so check it.
        if schema.path().is_none() != path.is_some() || !path.is_none_or(valid_path) {
            return Err(Lookup::Schema);
        }
        let mut cache = self.settings.borrow_mut();
        let settings = cache
            .entry(schema_arg.to_owned())
            .or_insert_with(|| match path {
                Some(path) => gio::Settings::with_path(schema_id, path),
                None => gio::Settings::new(schema_id),
            });
        let current = settings.value(key);
        let want = glib::Variant::parse(Some(current.type_()), want).map_err(|_| Lookup::Value)?;
        Ok((current == want, current.print(true).to_string()))
    }
}

/// Own the probe's name when the proofs ask for it.
pub fn start() {
    if std::env::var_os(ENV).is_none() {
        return;
    }
    let info = gio::DBusNodeInfo::for_xml(XML)
        .expect("settings probe interface XML")
        .lookup_interface(NAME)
        .expect("settings probe interface");
    let probe = Rc::new(Probe::default());
    let _owner = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |conn, _| {
            let probe = probe.clone();
            let result = conn
                .register_object(PATH, &info)
                .method_call(move |_, _, _, _, method, params, invocation| {
                    if method != "Holds" {
                        invocation
                            .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method);
                        return;
                    }
                    let Some((schema, key, want)) = params.get::<(String, String, String)>() else {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "expected (schema, key, value)",
                        );
                        return;
                    };
                    match probe.holds(&schema, &key, &want) {
                        Ok(answer) => invocation.return_value(Some(&answer.to_variant())),
                        Err(Lookup::Schema) => {
                            invocation.return_dbus_error(UNKNOWN_SCHEMA, &schema)
                        }
                        Err(Lookup::Key) => invocation.return_dbus_error(UNKNOWN_KEY, &key),
                        Err(Lookup::Value) => invocation.return_dbus_error(BAD_VALUE, &want),
                    }
                })
                .build();
            if let Err(e) = result {
                eprintln!("tuna-shell-gtk: settings probe DBus registration: {e}");
            }
        },
        |_, _| {},
        |_, _| {},
    );
}

#[cfg(test)]
mod tests {
    use super::{split_schema, valid_path};

    #[test]
    fn only_well_formed_paths_are_used() {
        assert!(valid_path("/org/tuna/one/"));
        assert!(!valid_path("org/tuna/one/"));
        assert!(!valid_path("/org/tuna/one"));
        assert!(!valid_path("/org//one/"));
    }

    #[test]
    fn a_plain_schema_has_no_path() {
        assert_eq!(
            split_schema("org.tuna.shell.brightness"),
            ("org.tuna.shell.brightness", None)
        );
    }

    #[test]
    fn a_relocatable_schema_keeps_its_path() {
        assert_eq!(
            split_schema(
                "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/"
            ),
            (
                "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding",
                Some("/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/")
            )
        );
    }

    #[test]
    fn an_empty_path_is_no_path() {
        assert_eq!(split_schema("org.example:"), ("org.example", None));
    }
}
