//! The controller over what Read Aloud is saying, drawn like the on-screen display.

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_read_aloud::client;
use tuna_read_aloud::command::Command;
use tuna_read_aloud::reading::State;

use crate::popups::Popup;

pub const NAMESPACE: &str = "tuna-read-aloud";
pub const HIDE_AFTER_IDLE: std::time::Duration = std::time::Duration::from_millis(1500);

const MAX_SENTENCE_CHARS: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub state: State,
    pub sentence: String,
    pub show_sentence: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub sentence: Option<String>,
    pub pause_icon: &'static str,
    pub pause_label: &'static str,
}

pub fn look(reading: &Reading) -> Option<Look> {
    let (pause_icon, pause_label) = match reading.state {
        State::Idle => return None,
        State::Paused => ("media-playback-start-symbolic", "Resume"),
        State::Speaking => ("media-playback-pause-symbolic", "Pause"),
    };
    Some(Look {
        sentence: reading
            .show_sentence
            .then(|| ellipsize(&reading.sentence, MAX_SENTENCE_CHARS)),
        pause_icon,
        pause_label,
    })
}

fn ellipsize(text: &str, most: usize) -> String {
    match text.chars().count() > most {
        true => text.chars().take(most - 1).chain(['…']).collect(),
        false => text.to_owned(),
    }
}

pub fn size() -> (f32, f32) {
    (600.0, shell::osd_height() + 5.0)
}

fn button(key: &str, label: &str, icon: &str, command: Command) -> El {
    shell::message_button(key, label, icon).on_press(move |_: &mut Popup| client::send(command))
}

pub fn key(_: &mut Popup, key: &KeyEvent, _: &mut Tx) -> bool {
    let stop = key.key == Key::Escape;
    if stop {
        client::send(Command::Stop);
    }
    stop
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(look) = p
        .session
        .read_aloud
        .as_ref()
        .filter(|_| p.shown)
        .and_then(look)
    else {
        return el();
    };
    let mut pill = shell::osd("read-aloud", "Read Aloud").gap(6.0);
    if let Some(sentence) = &look.sentence {
        pill = pill.child(shell::line(sentence.clone(), shell::bold()).pr(6.0));
    }
    pill = pill
        .child(button(
            "slower",
            "Slower",
            "go-down-symbolic",
            Command::Slower,
        ))
        .child(button(
            "pause",
            look.pause_label,
            look.pause_icon,
            Command::TogglePause,
        ))
        .child(button(
            "skip",
            "Skip sentence",
            "media-skip-forward-symbolic",
            Command::SkipSentence,
        ))
        .child(button(
            "faster",
            "Faster",
            "go-up-symbolic",
            Command::Faster,
        ))
        .child(button(
            "stop",
            "Stop",
            "media-playback-stop-symbolic",
            Command::Stop,
        ));
    let page = crate::direction::read(row())
        .w_full()
        .h_full()
        .items_end()
        .justify_center();
    page.child(shell::fading(pill))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(state: State, show_sentence: bool) -> Reading {
        Reading {
            state,
            sentence: "Pick this sentence.".into(),
            show_sentence,
        }
    }

    #[test]
    fn idle_shows_nothing() {
        assert_eq!(look(&reading(State::Idle, true)), None);
    }

    #[test]
    fn speaking_offers_pause_and_the_sentence() {
        let look = look(&reading(State::Speaking, true)).unwrap();
        assert_eq!(look.pause_label, "Pause");
        assert_eq!(look.sentence.as_deref(), Some("Pick this sentence."));
    }

    #[test]
    fn paused_offers_resume_and_hides_the_sentence_when_asked() {
        let look = look(&reading(State::Paused, false)).unwrap();
        assert_eq!(look.pause_label, "Resume");
        assert_eq!(look.sentence, None);
    }

    #[test]
    fn long_sentences_are_cut() {
        let long = "a".repeat(100);
        assert_eq!(ellipsize(&long, 60).chars().count(), 60);
        assert!(ellipsize(&long, 60).ends_with('…'));
    }
}
