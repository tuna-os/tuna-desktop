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

pub const MIN_RATE: f64 = 0.1;
pub const MAX_RATE: f64 = 10.0;
pub const RATE_STEP: f64 = 0.25;

pub fn open() -> Option<gio::Settings> {
    open_schema(SCHEMA)
}

pub const SPIEL_SCHEMA: &str = "org.monotonous.libspiel";

fn open_schema(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// The voice Settings > Accessibility > Speech chose for every Spiel client.
pub fn spiel_default_voice() -> Option<(String, String)> {
    let value = open_schema(SPIEL_SCHEMA)?.value("default-voice");
    value.as_maybe()?.get::<(String, String)>()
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
            return Preferences::default().or_spiel_default(spiel_default_voice());
        };
        Preferences {
            provider: s.string(PROVIDER).to_string(),
            voice: s.string(VOICE).to_string(),
            rate: s.double(RATE).clamp(MIN_RATE, MAX_RATE),
            pitch: s.double(PITCH),
            highlight_words: s.boolean(HIGHLIGHT_WORDS),
            shortcuts_enabled: s.boolean(SHORTCUTS_ENABLED),
        }
        .or_spiel_default(spiel_default_voice())
    }

    fn or_spiel_default(mut self, spiel: Option<(String, String)>) -> Preferences {
        if let Some((provider, voice)) = spiel.filter(|_| self.voice.is_empty()) {
            if self.provider.is_empty() {
                self.provider = provider;
            }
            self.voice = voice;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speech_pages_spiel_voice_applies_unless_read_aloud_has_its_own() {
        let spiel = Some((
            "ai.piper.Speech.Provider".to_owned(),
            "en_US-ljspeech-high".to_owned(),
        ));
        let followed = Preferences::default().or_spiel_default(spiel.clone());
        assert_eq!(followed.voice, "en_US-ljspeech-high");
        assert_eq!(followed.provider, "ai.piper.Speech.Provider");
        let own = Preferences {
            voice: "en-us".into(),
            ..Preferences::default()
        };
        assert_eq!(own.or_spiel_default(spiel).voice, "en-us");
    }

    #[test]
    fn the_rate_range_is_spiels_and_the_schemas() {
        let schema = include_str!("../../../share/glib-2.0/schemas/org.tuna.speech.gschema.xml");
        let rate = schema.split(r#"<key name="rate""#).nth(1).unwrap();
        assert!(rate.contains(&format!(r#"<range min="{MIN_RATE}" max="{MAX_RATE:.1}"/>"#)));
        assert_eq!((MIN_RATE, MAX_RATE), (0.1, 10.0));
    }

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
            let after = schema
                .split(&format!(r#"<key name="{key}""#))
                .nth(1)
                .unwrap();
            assert!(after.contains("<default>false</default>"), "{key}");
        }
    }
}
