#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Voice {
    pub provider: String,
    pub name: String,
    pub identifier: String,
}

impl Voice {
    fn is_from_provider(&self, provider: &str) -> bool {
        self.provider
            .to_lowercase()
            .contains(&provider.to_lowercase())
    }

    fn is_high_quality_piper(&self) -> bool {
        self.is_from_provider("piper")
            && self.identifier.to_lowercase().contains("ljspeech")
            && self.identifier.to_lowercase().contains("high")
    }
}

pub fn pick<'a>(voices: &'a [Voice], provider: &str, voice: &str) -> Option<&'a Voice> {
    let by_identifier = |id: &str| voices.iter().find(|v| !id.is_empty() && v.identifier == id);
    let in_provider = |v: &&Voice| provider.is_empty() || v.is_from_provider(provider);
    by_identifier(voice)
        .or_else(|| {
            voices
                .iter()
                .filter(in_provider)
                .find(|v| v.is_high_quality_piper())
        })
        .or_else(|| {
            voices
                .iter()
                .filter(in_provider)
                .find(|v| v.is_from_provider("piper"))
        })
        .or_else(|| {
            voices
                .iter()
                .filter(in_provider)
                .find(|v| v.is_from_provider("espeak"))
        })
        .or_else(|| voices.iter().find(in_provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(provider: &str, identifier: &str) -> Voice {
        Voice {
            provider: provider.into(),
            name: identifier.into(),
            identifier: identifier.into(),
        }
    }

    fn installed() -> Vec<Voice> {
        vec![
            voice("org.espeak.Speech.Provider", "en-us"),
            voice("ai.piper.Speech.Provider", "en_US-lessac-medium"),
            voice("ai.piper.Speech.Provider", "en_US-ljspeech-high"),
        ]
    }

    #[test]
    fn piper_high_quality_is_the_default_when_installed() {
        assert_eq!(
            pick(&installed(), "", "").unwrap().identifier,
            "en_US-ljspeech-high"
        );
    }

    #[test]
    fn espeak_is_the_default_without_piper() {
        let voices = vec![voice("org.espeak.Speech.Provider", "en-us")];
        assert_eq!(pick(&voices, "", "").unwrap().identifier, "en-us");
    }

    #[test]
    fn a_chosen_voice_wins_and_a_missing_one_falls_back() {
        assert_eq!(pick(&installed(), "", "en-us").unwrap().identifier, "en-us");
        assert_eq!(
            pick(&installed(), "", "gone").unwrap().identifier,
            "en_US-ljspeech-high"
        );
    }

    #[test]
    fn a_chosen_provider_limits_the_default() {
        assert_eq!(
            pick(&installed(), "espeak", "").unwrap().identifier,
            "en-us"
        );
        assert_eq!(pick(&[], "", ""), None);
    }
}
