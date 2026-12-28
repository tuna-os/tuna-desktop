use gio::prelude::*;

pub const SCHEMA: &str = "org.tuna.speech";
pub const PROVIDER: &str = "provider";
pub const VOICE: &str = "voice";
pub const RATE: &str = "rate";
pub const PITCH: &str = "pitch";
pub const HIGHLIGHT_WORDS: &str = "highlight-words";
pub const SHORTCUTS_ENABLED: &str = "shortcuts-enabled";
pub const READ_NOTIFICATIONS: &str = "read-notifications";
pub const READ_CLIPBOARD: &str = "read-clipboard";
pub const QUICK_SETTINGS_TOGGLE: &str = "quick-settings-toggle";

pub const MIN_RATE: f64 = 0.5;
pub const MAX_RATE: f64 = 3.0;
pub const RATE_STEP: f64 = 0.25;

pub fn open() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

pub fn stepped_rate(rate: f64, faster: bool) -> f64 {
    let step = if faster { RATE_STEP } else { -RATE_STEP };
    (rate + step).clamp(MIN_RATE, MAX_RATE)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub provider: String,
    pub voice: String,
    pub rate: f64,
    pub pitch: f64,
    pub highlight_words: bool,
    pub shortcuts_enabled: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Preferences {
            provider: String::new(),
            voice: String::new(),
            rate: 1.0,
            pitch: 1.0,
            highlight_words: true,
            shortcuts_enabled: true,
        }
    }
}

impl Preferences {
    pub fn read(settings: Option<&gio::Settings>) -> Preferences {
        let Some(s) = settings else {
            return Preferences::default();
        };
        Preferences {
            provider: s.string(PROVIDER).to_string(),
            voice: s.string(VOICE).to_string(),
            rate: s.double(RATE).clamp(MIN_RATE, MAX_RATE),
            pitch: s.double(PITCH),
            highlight_words: s.boolean(HIGHLIGHT_WORDS),
            shortcuts_enabled: s.boolean(SHORTCUTS_ENABLED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_steps_stay_inside_the_range() {
        assert_eq!(stepped_rate(1.0, true), 1.25);
        assert_eq!(stepped_rate(1.0, false), 0.75);
        assert_eq!(stepped_rate(MAX_RATE, true), MAX_RATE);
        assert_eq!(stepped_rate(MIN_RATE, false), MIN_RATE);
    }

    #[test]
    fn the_shipped_schema_defines_every_key_the_daemon_reads() {
        let schema = include_str!("../../../share/glib-2.0/schemas/org.tuna.speech.gschema.xml");
        for key in [
            PROVIDER,
            VOICE,
            RATE,
            PITCH,
            HIGHLIGHT_WORDS,
            SHORTCUTS_ENABLED,
            READ_NOTIFICATIONS,
            READ_CLIPBOARD,
            QUICK_SETTINGS_TOGGLE,
        ] {
            assert!(schema.contains(&format!(r#"<key name="{key}""#)), "{key}");
        }
    }

    #[test]
    fn reading_aloud_is_opt_in_everywhere_but_the_shortcuts() {
        let schema = include_str!("../../../share/glib-2.0/schemas/org.tuna.speech.gschema.xml");
        for key in [READ_NOTIFICATIONS, READ_CLIPBOARD, QUICK_SETTINGS_TOGGLE] {
            let after = schema.split(&format!(r#"<key name="{key}""#)).nth(1).unwrap();
            assert!(after.contains("<default>false</default>"), "{key}");
        }
    }
}
