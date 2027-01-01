//! The dictation state machine: idle → recording → transcribing → commit
//! (or error), with cancellation. Pure: the engine performs the actions.
//!
//! Every recording is a numbered session. A recorder or transcription
//! result names its session, so one that arrives after a cancel (or after
//! a newer session began) is dropped instead of typed into whatever field
//! has focus now.

/// Where dictation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    /// Hex is being asked to record.
    Starting(u64),
    Recording(u64),
    Transcribing(u64),
}

/// What happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The toggle key or the Start/Stop property.
    Toggle,
    /// Escape.
    Cancel,
    /// The input context lost focus: never type into the next one.
    FocusOut,
    /// The engine was switched away from or destroyed.
    Disable,
    /// The recording hit its length limit.
    Limit(u64),
    /// Hex is recording.
    Started(u64),
    /// Hex could not record.
    RecorderFailed(u64, String),
    /// Hex's text, or why there is none.
    Transcribed(u64, Result<String, String>),
}

/// What the engine must do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ask Hex to record session `n`.
    StartRecording(u64),
    /// Stop the recording and ask for its text.
    Transcribe(u64),
    /// Stop the recording and throw the audio away.
    DiscardRecording(u64),
    Preedit(Preedit),
    HidePreedit,
    Commit(String),
    Error(String),
    /// The state changed: refresh the IBus properties.
    Properties,
}

/// The preedit shown while dictation is busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preedit {
    Starting,
    Listening,
    Transcribing,
}

impl Preedit {
    pub fn text(self) -> &'static str {
        match self {
            Preedit::Starting => "Starting…",
            Preedit::Listening => "Listening…",
            Preedit::Transcribing => "Transcribing…",
        }
    }
}

/// The state and the next session number.
#[derive(Debug, Default)]
pub struct Machine {
    state: State,
    sessions: u64,
}

impl Machine {
    pub fn state(&self) -> State {
        self.state
    }

    /// The preedit the current state shows, if any.
    pub fn preedit(&self) -> Option<Preedit> {
        match self.state {
            State::Idle => None,
            State::Starting(_) => Some(Preedit::Starting),
            State::Recording(_) => Some(Preedit::Listening),
            State::Transcribing(_) => Some(Preedit::Transcribing),
        }
    }

    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        use Action::*;
        match (self.state, event) {
            (State::Idle, Event::Toggle) => {
                self.sessions += 1;
                let session = self.sessions;
                self.state = State::Starting(session);
                vec![
                    StartRecording(session),
                    Preedit(self::Preedit::Starting),
                    Properties,
                ]
            }
            (State::Starting(session), Event::Started(n)) if n == session => {
                self.state = State::Recording(session);
                vec![Preedit(self::Preedit::Listening), Properties]
            }
            // Pressed again before anything could be said.
            (
                State::Starting(session),
                Event::Toggle | Event::Cancel | Event::FocusOut | Event::Disable,
            ) => {
                self.state = State::Idle;
                vec![DiscardRecording(session), HidePreedit, Properties]
            }
            (State::Starting(session), Event::RecorderFailed(n, error)) if n == session => {
                self.state = State::Idle;
                vec![HidePreedit, Error(error), Properties]
            }
            (State::Recording(session), Event::Toggle) => self.stop(session),
            (State::Recording(session), Event::Limit(n)) if n == session => self.stop(session),
            (State::Recording(session), Event::Cancel | Event::FocusOut | Event::Disable) => {
                self.state = State::Idle;
                vec![DiscardRecording(session), HidePreedit, Properties]
            }
            (State::Recording(session), Event::RecorderFailed(n, error)) if n == session => {
                self.state = State::Idle;
                vec![
                    DiscardRecording(session),
                    HidePreedit,
                    Error(error),
                    Properties,
                ]
            }
            // Its answer is dropped, and the wait for it ends.
            (State::Transcribing(session), Event::Cancel | Event::FocusOut | Event::Disable) => {
                self.state = State::Idle;
                vec![DiscardRecording(session), HidePreedit, Properties]
            }
            (State::Transcribing(session), Event::Transcribed(n, result)) if n == session => {
                self.state = State::Idle;
                let mut actions = vec![HidePreedit];
                match result {
                    Ok(text) if !text.is_empty() => actions.push(Commit(text)),
                    Ok(_) => {}
                    Err(error) => actions.push(Error(error)),
                }
                actions.push(Properties);
                actions
            }
            // A second toggle while Hex works is ignored; Escape
            // cancels. Stale session results and idle cancels do nothing.
            _ => vec![],
        }
    }

    fn stop(&mut self, session: u64) -> Vec<Action> {
        self.state = State::Transcribing(session);
        vec![
            Action::Transcribe(session),
            Action::Preedit(Preedit::Transcribing),
            Action::Properties,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::Action::*;
    use super::*;

    /// F9, and Hex saying it records.
    fn record(m: &mut Machine) {
        m.handle(Event::Toggle);
        let State::Starting(session) = m.state() else {
            panic!("{:?}", m.state());
        };
        m.handle(Event::Started(session));
    }

    #[test]
    fn toggle_records_then_transcribes_then_commits() {
        let mut m = Machine::default();
        assert_eq!(
            m.handle(Event::Toggle),
            [
                StartRecording(1),
                Preedit(super::Preedit::Starting),
                Properties
            ]
        );
        assert_eq!(m.state(), State::Starting(1));
        assert_eq!(
            m.handle(Event::Started(1)),
            [Preedit(super::Preedit::Listening), Properties]
        );
        assert_eq!(m.preedit().map(super::Preedit::text), Some("Listening…"));
        assert_eq!(
            m.handle(Event::Toggle),
            [
                Transcribe(1),
                Preedit(super::Preedit::Transcribing),
                Properties
            ]
        );
        assert_eq!(m.state(), State::Transcribing(1));
        assert_eq!(m.preedit().map(super::Preedit::text), Some("Transcribing…"));
        assert_eq!(
            m.handle(Event::Transcribed(1, Ok("Hello there.".into()))),
            [HidePreedit, Commit("Hello there.".into()), Properties]
        );
        assert_eq!(m.state(), State::Idle);
        assert_eq!(m.preedit(), None);
    }

    #[test]
    fn failures_end_in_idle_with_an_error_and_no_commit() {
        let mut m = Machine::default();
        record(&mut m);
        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::Transcribed(1, Err("server down".into()))),
            [HidePreedit, Error("server down".into()), Properties]
        );
        assert_eq!(m.state(), State::Idle);

        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::RecorderFailed(2, "no Hex".into())),
            [HidePreedit, Error("no Hex".into()), Properties]
        );
        assert_eq!(m.state(), State::Idle);
    }

    #[test]
    fn silence_commits_nothing() {
        let mut m = Machine::default();
        record(&mut m);
        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::Transcribed(1, Ok(String::new()))),
            [HidePreedit, Properties]
        );
    }

    #[test]
    fn focus_out_escape_and_disable_cancel_a_recording() {
        for cancel in [Event::Cancel, Event::FocusOut, Event::Disable] {
            let mut m = Machine::default();
            record(&mut m);
            assert_eq!(
                m.handle(cancel.clone()),
                [DiscardRecording(1), HidePreedit, Properties],
                "{cancel:?}"
            );
            assert_eq!(m.state(), State::Idle);
        }
    }

    #[test]
    fn a_cancelled_transcription_never_commits() {
        for cancel in [Event::Cancel, Event::FocusOut, Event::Disable] {
            let mut m = Machine::default();
            record(&mut m);
            m.handle(Event::Toggle);
            assert_eq!(
                m.handle(cancel.clone()),
                [DiscardRecording(1), HidePreedit, Properties]
            );
            // The answer arrives later, maybe while another field has focus.
            assert_eq!(m.handle(Event::Transcribed(1, Ok("late".into()))), []);
            assert_eq!(m.state(), State::Idle);
        }
    }

    #[test]
    fn a_stale_answer_does_not_end_a_newer_session() {
        let mut m = Machine::default();
        record(&mut m);
        m.handle(Event::Toggle);
        m.handle(Event::Cancel);
        record(&mut m);
        assert_eq!(m.state(), State::Recording(2));
        assert_eq!(m.handle(Event::Transcribed(1, Ok("old".into()))), []);
        assert_eq!(m.handle(Event::RecorderFailed(1, "old".into())), []);
        assert_eq!(m.handle(Event::Limit(1)), []);
        assert_eq!(m.state(), State::Recording(2));
        m.handle(Event::Toggle);
        assert_eq!(m.handle(Event::Transcribed(1, Ok("old".into()))), []);
        assert_eq!(
            m.handle(Event::Transcribed(2, Ok("new".into()))),
            [HidePreedit, Commit("new".into()), Properties]
        );
    }

    #[test]
    fn the_length_limit_stops_and_transcribes() {
        let mut m = Machine::default();
        record(&mut m);
        assert_eq!(
            m.handle(Event::Limit(1)),
            [
                Transcribe(1),
                Preedit(super::Preedit::Transcribing),
                Properties
            ]
        );
    }

    #[test]
    fn idle_ignores_everything_but_toggle_and_transcribing_ignores_toggle() {
        let mut m = Machine::default();
        for event in [
            Event::Cancel,
            Event::FocusOut,
            Event::Disable,
            Event::Limit(0),
            Event::Transcribed(0, Ok("x".into())),
        ] {
            assert_eq!(m.handle(event), []);
        }
        record(&mut m);
        m.handle(Event::Toggle);
        assert_eq!(m.handle(Event::Toggle), []);
        assert_eq!(m.state(), State::Transcribing(1));
    }

    #[test]
    fn pressing_again_before_hex_records_cancels() {
        let mut m = Machine::default();
        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::Toggle),
            [DiscardRecording(1), HidePreedit, Properties]
        );
        assert_eq!(m.handle(Event::Started(1)), []);
        assert_eq!(m.state(), State::Idle);
    }
}
