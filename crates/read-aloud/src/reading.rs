#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Speaking,
    Paused,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Speaking => "speaking",
            State::Paused => "paused",
        }
    }

    pub fn parse(name: &str) -> State {
        match name {
            "speaking" => State::Speaking,
            "paused" => State::Paused,
            _ => State::Idle,
        }
    }
}

pub fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends_line = c == '\n' && chars.peek() == Some(&'\n');
        current.push(if c == '\n' { ' ' } else { c });
        let ends_sentence = matches!(c, '.' | '!' | '?' | '。' | '！' | '？')
            && chars.peek().is_none_or(|next| next.is_whitespace());
        if ends_sentence || ends_line {
            push_trimmed(&mut sentences, &mut current);
        }
    }
    push_trimmed(&mut sentences, &mut current);
    sentences
}

fn push_trimmed(sentences: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        sentences.push(trimmed.to_owned());
    }
    current.clear();
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Say(String),
    Finished,
}

#[derive(Debug)]
pub struct Reading {
    sentences: Vec<String>,
    next: usize,
    state: State,
}

impl Default for Reading {
    fn default() -> Self {
        Reading {
            sentences: Vec::new(),
            next: 0,
            state: State::Idle,
        }
    }
}

impl Reading {
    pub fn state(&self) -> State {
        self.state
    }

    pub fn is_active(&self) -> bool {
        self.state != State::Idle
    }

    pub fn current(&self) -> Option<&str> {
        self.next
            .checked_sub(1)
            .and_then(|i| self.sentences.get(i))
            .map(String::as_str)
    }

    pub fn begin(&mut self, text: &str) -> Step {
        self.sentences = split_sentences(text);
        self.next = 0;
        self.state = State::Speaking;
        self.advance()
    }

    pub fn advance(&mut self) -> Step {
        match self.sentences.get(self.next) {
            Some(sentence) => {
                self.next += 1;
                Step::Say(sentence.clone())
            }
            None => {
                self.stop();
                Step::Finished
            }
        }
    }

    pub fn stop(&mut self) {
        self.sentences.clear();
        self.next = 0;
        self.state = State::Idle;
    }

    pub fn toggle_pause(&mut self) -> State {
        self.state = match self.state {
            State::Speaking => State::Paused,
            State::Paused => State::Speaking,
            State::Idle => State::Idle,
        };
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip_and_unknown_names_are_idle() {
        for state in [State::Idle, State::Speaking, State::Paused] {
            assert_eq!(State::parse(state.name()), state);
        }
        assert_eq!(State::parse("bogus"), State::Idle);
    }

    #[test]
    fn text_splits_at_sentence_ends_and_blank_lines() {
        assert_eq!(
            split_sentences("One. Two!  Three?\n\nA heading\n\nversion 1.2 is out"),
            ["One.", "Two!", "Three?", "A heading", "version 1.2 is out"]
        );
        assert!(split_sentences("  \n ").is_empty());
    }

    #[test]
    fn a_reading_walks_the_sentences_then_finishes_idle() {
        let mut reading = Reading::default();
        assert_eq!(reading.begin("One. Two."), Step::Say("One.".into()));
        assert_eq!(reading.state(), State::Speaking);
        assert_eq!(reading.advance(), Step::Say("Two.".into()));
        assert_eq!(reading.current(), Some("Two."));
        assert_eq!(reading.advance(), Step::Finished);
        assert!(!reading.is_active());
    }

    #[test]
    fn skipping_is_advancing_and_stopping_forgets_the_rest() {
        let mut reading = Reading::default();
        reading.begin("One. Two. Three.");
        assert_eq!(reading.advance(), Step::Say("Two.".into()));
        reading.stop();
        assert_eq!(reading.advance(), Step::Finished);
    }

    #[test]
    fn pausing_toggles_only_an_active_reading() {
        let mut reading = Reading::default();
        assert_eq!(reading.toggle_pause(), State::Idle);
        reading.begin("One.");
        assert_eq!(reading.toggle_pause(), State::Paused);
        assert_eq!(reading.toggle_pause(), State::Speaking);
    }
}
