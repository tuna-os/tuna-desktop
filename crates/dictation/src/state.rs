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
    /// The recorder could not start or failed.
    RecorderFailed(u64, String),
    /// The server's answer, or why there is none.
    Transcribed(u64, Result<String, String>),
}

/// What the engine must do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Check the endpoint and start recording session `n`.
    StartRecording(u64),
    /// Stop the recorder and send what it captured.
    Transcribe(u64),
    /// Stop the recorder and throw the audio away.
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
    Listening,
    Transcribing,
}

impl Preedit {
    pub fn text(self) -> &'static str {
        match self {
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
                self.state = State::Recording(session);
                vec![
                    StartRecording(session),
                    Preedit(self::Preedit::Listening),
                    Properties,
                ]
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
            // The request runs to completion; its answer is dropped.
            (State::Transcribing(_), Event::Cancel | Event::FocusOut | Event::Disable) => {
                self.state = State::Idle;
                vec![HidePreedit, Properties]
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
            // A second toggle while the server works is ignored; Escape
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

    #[test]
    fn toggle_records_then_transcribes_then_commits() {
        let mut m = Machine::default();
        assert_eq!(
            m.handle(Event::Toggle),
            [
                StartRecording(1),
                Preedit(super::Preedit::Listening),
                Properties
            ]
        );
        assert_eq!(m.state(), State::Recording(1));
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
        m.handle(Event::Toggle);
        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::Transcribed(1, Err("server down".into()))),
            [HidePreedit, Error("server down".into()), Properties]
        );
        assert_eq!(m.state(), State::Idle);

        m.handle(Event::Toggle);
        assert_eq!(
            m.handle(Event::RecorderFailed(2, "no pw-record".into())),
            [
                DiscardRecording(2),
                HidePreedit,
                Error("no pw-record".into()),
                Properties
            ]
        );
        assert_eq!(m.state(), State::Idle);
    }

    #[test]
    fn silence_commits_nothing() {
        let mut m = Machine::default();
        m.handle(Event::Toggle);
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
            m.handle(Event::Toggle);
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
            m.handle(Event::Toggle);
            m.handle(Event::Toggle);
            assert_eq!(m.handle(cancel.clone()), [HidePreedit, Properties]);
            // The answer arrives later, maybe while another field has focus.
            assert_eq!(m.handle(Event::Transcribed(1, Ok("late".into()))), []);
            assert_eq!(m.state(), State::Idle);
        }
    }

    #[test]
    fn a_stale_answer_does_not_end_a_newer_session() {
        let mut m = Machine::default();
        m.handle(Event::Toggle);
        m.handle(Event::Toggle);
        m.handle(Event::Cancel);
        m.handle(Event::Toggle);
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
        m.handle(Event::Toggle);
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
        m.handle(Event::Toggle);
        m.handle(Event::Toggle);
        assert_eq!(m.handle(Event::Toggle), []);
        assert_eq!(m.state(), State::Transcribing(1));
    }
}
