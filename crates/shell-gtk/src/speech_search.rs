use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_read_aloud::client;
use tuna_read_aloud::command::Command;

use crate::search_nav::Selection;

const SPEECH_SETTLE: Duration = Duration::from_millis(300);
const KEYWORDS: &str = "speech voice tts read narrator speak";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    SpeakSelection,
    ReadAloud,
    TextToSpeech,
}

impl Entry {
    const ALL: [Entry; 3] = [Entry::SpeakSelection, Entry::ReadAloud, Entry::TextToSpeech];

    fn title(self) -> &'static str {
        match self {
            Entry::SpeakSelection => "Speak Selection",
            Entry::ReadAloud => "Read Aloud",
            Entry::TextToSpeech => "Text to Speech",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Entry::SpeakSelection => "Read the selected text aloud",
            Entry::ReadAloud | Entry::TextToSpeech => "Speech settings",
        }
    }

    fn matches(self, terms: &[String]) -> bool {
        let haystack = format!("{} {KEYWORDS}", self.title().to_lowercase());
        !terms.is_empty() && terms.iter().all(|term| haystack.contains(term.as_str()))
    }
}

fn matching(terms: &[String]) -> Vec<Entry> {
    Entry::ALL
        .into_iter()
        .filter(|entry| entry.matches(terms))
        .collect()
}

fn activate(entry: Entry) {
    match entry {
        Entry::SpeakSelection => {
            glib::timeout_add_local_once(SPEECH_SETTLE, || client::send(Command::SpeakSelection));
        }
        Entry::ReadAloud | Entry::TextToSpeech => crate::accessibility::open_settings(),
    }
}

pub fn append(
    parent: &gtk::Box,
    terms: &[String],
    selection: &Rc<Selection>,
    close_overview: Rc<dyn Fn()>,
) {
    let entries = matching(terms);
    if entries.is_empty() {
        return;
    }
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for entry in entries {
        let button = crate::overview::result_row(
            &gtk::Image::from_icon_name("audio-speakers-symbolic"),
            entry.title(),
            Some(entry.subtitle()),
        );
        let close = close_overview.clone();
        button.connect_clicked(move |_| {
            close();
            activate(entry);
        });
        rows.append(&button);
    }
    parent.append(&rows);
    parent.set_visible(true);
    selection.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(query: &str) -> Vec<String> {
        crate::providers::terms(query)
    }

    #[test]
    fn keywords_find_every_entry() {
        for keyword in ["speech", "voice", "tts", "read", "narrator", "speak"] {
            assert!(!matching(&terms(keyword)).is_empty(), "{keyword}");
        }
        assert_eq!(matching(&terms("tts")).len(), 3);
    }

    #[test]
    fn every_term_must_match() {
        assert_eq!(matching(&terms("speak sel")), [Entry::SpeakSelection]);
        assert_eq!(matching(&terms("read aloud")), [Entry::ReadAloud]);
        assert!(matching(&terms("firefox")).is_empty());
        assert!(matching(&[]).is_empty());
    }
}
