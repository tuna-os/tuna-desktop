//! The `org.tuna.dictation` settings, read fresh at each start so a change
//! applies to the next dictation without restarting the engine.

use gio::prelude::*;

pub const SCHEMA: &str = "org.tuna.dictation";
pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:8000/v1";
pub const DEFAULT_MODEL: &str = "whisper-1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Dictation answers the shells' dictation key. Off by default.
    pub enabled: bool,
    /// `auto`, `builtin` or `server` ([`crate::backend`]).
    pub engine: String,
    /// The person set `endpoint` or `model`: they run a server.
    pub server_set: bool,
    /// The OpenAI-compatible base URL (`…/v1`).
    pub endpoint: String,
    pub model: String,
    /// Empty: the server detects the language; the built-in recogniser
    /// takes the session's.
    pub language: String,
    /// Audio may leave this computer. Off by default.
    pub allow_remote: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            engine: crate::backend::AUTO.into(),
            server_set: false,
            endpoint: DEFAULT_ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            language: String::new(),
            allow_remote: false,
        }
    }
}

impl Config {
    /// The installed settings, or the defaults when the schema is not
    /// installed (constructing GSettings for a missing schema aborts).
    pub fn load() -> Self {
        let Some(schema) =
            gio::SettingsSchemaSource::default().and_then(|source| source.lookup(SCHEMA, true))
        else {
            return Self::default();
        };
        let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
        let string = |key: &str, default: &str| {
            if schema.has_key(key) {
                settings.string(key).to_string()
            } else {
                default.to_owned()
            }
        };
        Self {
            enabled: schema.has_key("enabled") && settings.boolean("enabled"),
            engine: string("engine", crate::backend::AUTO),
            server_set: ["endpoint", "model"]
                .iter()
                .any(|key| schema.has_key(key) && settings.user_value(key).is_some()),
            endpoint: string("endpoint", DEFAULT_ENDPOINT),
            model: string("model", DEFAULT_MODEL),
            language: string("language", ""),
            allow_remote: schema.has_key("allow-remote") && settings.boolean("allow-remote"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_local_and_never_remote() {
        let config = Config::default();
        assert!(!config.allow_remote);
        assert!(!config.enabled);
        assert!(crate::endpoint::resolve(&config.endpoint, false).is_ok_and(|e| e.loopback));
    }

    #[test]
    fn the_shipped_schema_matches_the_built_in_defaults() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.dictation.gschema.xml");
        assert!(xml.contains(&format!("id=\"{SCHEMA}\"")));
        assert!(xml.contains(&format!("<default>'{DEFAULT_ENDPOINT}'</default>")));
        assert!(xml.contains(&format!("<default>'{DEFAULT_MODEL}'</default>")));
        for engine in [
            crate::backend::AUTO,
            crate::backend::BUILTIN,
            crate::backend::SERVER,
        ] {
            assert!(xml.contains(&format!("<choice value='{engine}'/>")));
        }
        let remote = xml.split("name=\"allow-remote\"").nth(1).unwrap();
        assert!(remote.trim_start().starts_with("type=\"b\""));
        assert!(remote.contains("<default>false</default>"));
        assert!(remote.contains("off this computer"));
        let enabled = xml.split("name=\"enabled\"").nth(1).unwrap();
        assert!(enabled.trim_start().starts_with("type=\"b\""));
        assert!(enabled.contains("<default>false</default>"));
    }
}
