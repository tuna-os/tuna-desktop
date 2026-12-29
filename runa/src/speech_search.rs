//! Read Aloud's own results in the overview's search.

use std::time::Duration;

use tuna_read_aloud::command::Command;

use crate::commands::settings_panel;
use crate::results::{Hit, Program, Section};
use crate::session::Same;

const KEYWORDS: [&str; 6] = ["speech", "voice", "tts", "read", "narrator", "speak"];
const SPEAK_SELECTION: &str = "speak-selection";
const SETTINGS: &str = "settings";
const SETTINGS_PANEL: &str = "universal-access";
/// The overview has to be gone before the selection of the window below it is read.
const AFTER_OVERVIEW: Duration = Duration::from_millis(300);

const RESULTS: [(&str, &str, &str); 3] = [
    (
        SPEAK_SELECTION,
        "Speak Selection",
        "Read the selected text aloud",
    ),
    (SETTINGS, "Read Aloud", "Speech settings"),
    (SETTINGS, "Text to Speech", "Speech settings"),
];

fn matches(terms: &[String], name: &str) -> bool {
    let words: Vec<String> = name
        .split_whitespace()
        .chain(KEYWORDS)
        .map(str::to_lowercase)
        .collect();
    terms
        .iter()
        .all(|term| words.iter().any(|word| word.starts_with(term.as_str())))
}

fn section(terms: &[String]) -> Option<Section> {
    let hits: Vec<Hit> = RESULTS
        .iter()
        .filter(|(_, name, _)| matches(terms, name))
        .map(|(id, name, about)| Hit {
            id: format!("{id}:{name}"),
            name: (*name).into(),
            about: Some((*about).into()),
            icon: None,
        })
        .collect();
    (!terms.is_empty() && !hits.is_empty()).then(|| Section {
        program: Program::Speech,
        app: "Read Aloud".into(),
        icon: None,
        hits,
    })
}

/// Puts the section for what is typed ahead of what other programs found.
#[derive(Default)]
pub struct SpeechSearch {
    section: Option<Section>,
    merged: Option<Merged>,
}

type Merged = (Same<Vec<Section>>, Same<Vec<Section>>);

impl SpeechSearch {
    pub fn find(&mut self, terms: &[String]) {
        self.section = section(terms);
        self.merged = None;
    }

    pub fn with(&mut self, others: Same<Vec<Section>>) -> Same<Vec<Section>> {
        let Some(own) = &self.section else {
            return others;
        };
        if let Some((given, merged)) = &self.merged
            && *given == others
        {
            return merged.clone();
        }
        let all: Vec<Section> = std::iter::once(own.clone())
            .chain(others.iter().cloned())
            .collect();
        let merged = Same::new(all);
        self.merged = Some((others, merged.clone()));
        merged
    }
}

/// Carries out a result. The overview closes meanwhile.
pub fn activate(id: &str) {
    match id.split_once(':').map(|(what, _)| what) {
        Some(SPEAK_SELECTION) => {
            glib::timeout_add_local_once(AFTER_OVERVIEW, || {
                tuna_read_aloud::client::send(Command::SpeakSelection);
            });
        }
        Some(SETTINGS) => settings_panel(SETTINGS_PANEL),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(typed: &str) -> Vec<String> {
        let terms = crate::providers::terms(typed);
        section(&terms).map_or_else(Vec::new, |s| s.hits.into_iter().map(|h| h.name).collect())
    }

    #[test]
    fn every_keyword_finds_all_three() {
        for keyword in KEYWORDS {
            let all = ["Speak Selection", "Read Aloud", "Text to Speech"];
            assert_eq!(names(keyword), all, "{keyword}");
        }
    }

    #[test]
    fn a_name_narrows_to_its_result() {
        assert_eq!(names("text to"), ["Text to Speech"]);
        assert_eq!(names("aloud"), ["Read Aloud"]);
        assert_eq!(names("firefox"), Vec::<String>::new());
        assert_eq!(names(""), Vec::<String>::new());
    }

    #[test]
    fn the_section_goes_ahead_of_the_others_and_stays_the_same_while_they_do() {
        let others = Same::new(Vec::new());
        let mut search = SpeechSearch::default();
        assert!(search.with(others.clone()) == others);
        search.find(&["voice".into()]);
        let merged = search.with(others.clone());
        assert_eq!(merged[0].program, Program::Speech);
        assert!(search.with(others) == merged);
    }
}
