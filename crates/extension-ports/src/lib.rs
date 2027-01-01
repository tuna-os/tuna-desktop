//! Tuna's own extensions (docs/extension-ports.md, "Agent Quota"), and the
//! pieces they share. Ohio's are in tuna-os/ohio, `extensions/`.
//!
//! - [`settings`]: a schema from the extensions' private compiled schema
//!   directory.
//! - [`http`]: a minimal HTTP/1.1 client for local daemons, with timeouts
//!   and a response size cap.

pub mod agent_quota;
pub mod http;

use std::path::PathBuf;

/// The extensions' private schema directory, compiled, kept out of `/usr/share/glib-2.0/schemas` so they never
/// clash with a distribution that still packages the GNOME extension.
pub const SCHEMA_DIR: &str = "/usr/share/tuna/extensions/schemas";

/// Where to look for the extensions' schemas: `$TUNA_EXTENSION_SCHEMA_DIR`
/// (tests, source-tree runs), then [`SCHEMA_DIR`].
pub fn schema_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("TUNA_EXTENSION_SCHEMA_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    dirs.push(PathBuf::from(SCHEMA_DIR));
    dirs
}

/// Settings for `schema` from the extensions' schema directory (falling back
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
    use gio::prelude::*;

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
}
