use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;

use crate::voice::Voice;

#[derive(Clone, Debug, PartialEq)]
pub struct Utterance {
    pub text: String,
    pub voice: Option<String>,
    pub rate: f64,
    pub pitch: f64,
}

pub trait Speaker {
    fn voices(&self) -> Vec<Voice>;
    /// False when there is nothing to speak with.
    fn can_speak(&self) -> bool {
        true
    }
    fn speak(&self, utterance: &Utterance);
    fn pause(&self);
    fn resume(&self);
    fn cancel(&self);
    fn on_finished(&self, callback: Box<dyn Fn()>);
}

pub const RECORD_ENV: &str = "TUNA_READ_ALOUD_RECORD";
pub const HOLD_ENV: &str = "TUNA_READ_ALOUD_HOLD";

/// Stands in for Spiel in proofs (with HOLD_ENV set an utterance never finishes): each utterance is appended to a file as one JSON-free
/// line `rate<TAB>pitch<TAB>voice<TAB>text`, and finishes at once.
pub struct RecordingSpeaker {
    path: PathBuf,
    finished: RefCell<Option<Rc<dyn Fn()>>>,
}

impl RecordingSpeaker {
    pub fn new(path: PathBuf) -> RecordingSpeaker {
        RecordingSpeaker {
            path,
            finished: RefCell::new(None),
        }
    }

    pub fn from_env() -> Option<RecordingSpeaker> {
        std::env::var_os(RECORD_ENV).map(|path| RecordingSpeaker::new(path.into()))
    }
}

pub fn record_line(utterance: &Utterance) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        utterance.rate,
        utterance.pitch,
        utterance.voice.as_deref().unwrap_or(""),
        utterance.text.replace(['\n', '\t'], " ")
    )
}

impl Speaker for RecordingSpeaker {
    fn voices(&self) -> Vec<Voice> {
        Vec::new()
    }

    fn speak(&self, utterance: &Utterance) {
        let written = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut file| writeln!(file, "{}", record_line(utterance)));
        if let Err(error) = written {
            eprintln!("tuna-read-aloud: cannot record an utterance: {error}");
        }
        if std::env::var_os(HOLD_ENV).is_some() {
            return;
        }
        if let Some(finished) = self.finished.borrow().clone() {
            glib::idle_add_local_once(move || finished());
        }
    }

    fn pause(&self) {}
    fn resume(&self) {}
    fn cancel(&self) {}

    fn on_finished(&self, callback: Box<dyn Fn()>) {
        *self.finished.borrow_mut() = Some(Rc::from(callback));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_line_carries_the_settings_and_one_line_of_text() {
        let line = record_line(&Utterance {
            text: "Two\nlines\there".into(),
            voice: Some("en-us".into()),
            rate: 1.25,
            pitch: 1.0,
        });
        assert_eq!(line, "1.25\t1\ten-us\tTwo lines here");
    }
}
