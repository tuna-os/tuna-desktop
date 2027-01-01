//! The `org.tuna.dictation` setting, read fresh at each key press so a change
//! applies without restarting the engine.

use gio::prelude::*;

pub const SCHEMA: &str = "org.tuna.dictation";

/// Dictation answers the shells' dictation key. Off unless the schema or the
/// person says otherwise, and off when the schema is not installed
/// (constructing GSettings for a missing schema aborts).
pub fn enabled() -> bool {
    let Some(schema) =
        gio::SettingsSchemaSource::default().and_then(|source| source.lookup(SCHEMA, true))
    else {
        return false;
    };
    schema.has_key("enabled")
        && gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None).boolean("enabled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_schema_is_off_by_default() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.dictation.gschema.xml");
        assert!(xml.contains(&format!("id=\"{SCHEMA}\"")));
        let enabled = xml.split("name=\"enabled\"").nth(1).unwrap();
        assert!(enabled.trim_start().starts_with("type=\"b\""));
        assert!(enabled.contains("<default>false</default>"));
    }
}
