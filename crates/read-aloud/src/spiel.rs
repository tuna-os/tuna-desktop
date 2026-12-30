use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::speaker::{Speaker, Utterance};
use crate::voice::Voice;

const PROGRAM: &str = "spiel";

type FinishedCallback = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Speaks through libspiel's `spiel` tool, one process per sentence, so the service links no C
/// library: stopping kills the process, pausing stops it.
pub struct SpielSpeaker {
    voices: Vec<Voice>,
    current: RefCell<Option<gio::Subprocess>>,
    generation: Rc<Cell<u64>>,
    finished: FinishedCallback,
}

/// `spiel --list-voices`: a header, then NAME LANGUAGES IDENTIFIER PROVIDER, the name padded and
/// possibly with spaces, so the other columns are read from the right.
pub fn parse_voices(listing: &str) -> Vec<Voice> {
    listing
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace().rev();
            let provider = columns.next()?.to_owned();
            let identifier = columns.next()?.to_owned();
            let _languages = columns.next()?;
            let name: Vec<&str> = columns.collect();
            let name = name.into_iter().rev().collect::<Vec<_>>().join(" ");
            Some(Voice {
                provider,
                name,
                identifier,
            })
        })
        .collect()
}

pub fn arguments(utterance: &Utterance, provider: Option<&str>) -> Vec<String> {
    let mut argv = vec![
        PROGRAM.to_owned(),
        format!("--rate={}", utterance.rate),
        format!("--pitch={}", utterance.pitch),
    ];
    if let (Some(voice), Some(provider)) = (&utterance.voice, provider) {
        argv.push(format!("--voice={voice}"));
        argv.push(format!("--provider={provider}"));
    }
    argv.push("--".to_owned());
    argv.push(utterance.text.clone());
    argv
}

async fn list_voices(program: &str) -> Result<String, glib::Error> {
    let process = gio::Subprocess::newv(
        &[program.as_ref(), "--list-voices".as_ref()],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )?;
    let (stdout, _) = process.communicate_utf8_future(None).await?;
    Ok(stdout.map(Into::into).unwrap_or_default())
}

impl SpielSpeaker {
    /// Lists the installed voices. There may be none, and a listing that fails (no `spiel`
    /// tool, say) counts as none, so the daemon still starts and answers its callers.
    pub async fn connect() -> SpielSpeaker {
        Self::connect_to(PROGRAM).await
    }

    async fn connect_to(program: &str) -> SpielSpeaker {
        let listing = list_voices(program).await.unwrap_or_else(|error| {
            eprintln!("tuna-read-aloud: cannot list the Spiel voices: {error}");
            String::new()
        });
        SpielSpeaker {
            voices: parse_voices(&listing),
            current: RefCell::new(None),
            generation: Rc::default(),
            finished: Rc::default(),
        }
    }

    fn signal(&self, signal: rustix::process::Signal) {
        if let Some(process) = self.current.borrow().as_ref() {
            process.send_signal(signal.as_raw());
        }
    }
}

impl Speaker for SpielSpeaker {
    fn voices(&self) -> Vec<Voice> {
        self.voices.clone()
    }

    fn can_speak(&self) -> bool {
        !self.voices.is_empty()
    }

    fn speak(&self, utterance: &Utterance) {
        let provider = utterance.voice.as_deref().and_then(|id| {
            self.voices
                .iter()
                .find(|v| v.identifier == id)
                .map(|v| v.provider.as_str())
        });
        let argv = arguments(utterance, provider);
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_ref()).collect();
        let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_SILENCE) {
            Ok(process) => process,
            Err(error) => {
                eprintln!("tuna-read-aloud: cannot run {PROGRAM}: {error}");
                return;
            }
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let (current, finished) = (self.generation.clone(), self.finished.clone());
        process.wait_async(gio::Cancellable::NONE, move |_| {
            if current.get() == generation {
                if let Some(callback) = finished.borrow().clone() {
                    callback();
                }
            }
        });
        *self.current.borrow_mut() = Some(process);
    }

    fn pause(&self) {
        self.signal(rustix::process::Signal::STOP);
    }

    fn resume(&self) {
        self.signal(rustix::process::Signal::CONT);
    }

    fn cancel(&self) {
        self.generation.set(self.generation.get() + 1);
        if let Some(process) = self.current.borrow_mut().take() {
            process.send_signal(rustix::process::Signal::CONT.as_raw());
            process.force_exit();
        }
    }

    fn on_finished(&self, callback: Box<dyn Fn()>) {
        *self.finished.borrow_mut() = Some(Rc::from(callback));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_listing_gives_a_speaker_without_voices() {
        let speaker =
            glib::MainContext::new().block_on(SpielSpeaker::connect_to("/nonexistent/spiel"));
        assert!(speaker.voices().is_empty());
        assert!(!speaker.can_speak());
    }

    #[test]
    fn voices_are_read_from_the_right_so_names_may_have_spaces() {
        let listing = "NAME                      LANGUAGES  IDENTIFIER PROVIDER\n\
            English (America)         en-us      gmw/en-US  org.espeak.Speech.Provider\n\
            ljspeech                  en-us      en_US-ljspeech-high ai.piper.Speech.Provider\n";
        let voices = parse_voices(listing);
        assert_eq!(voices.len(), 2);
        assert_eq!(voices[0].name, "English (America)");
        assert_eq!(voices[0].identifier, "gmw/en-US");
        assert_eq!(voices[1].provider, "ai.piper.Speech.Provider");
    }

    #[test]
    fn the_text_comes_after_the_options_and_a_voice_needs_its_provider() {
        let utterance = Utterance {
            text: "--help me".into(),
            voice: Some("en-us".into()),
            rate: 1.5,
            pitch: 1.0,
        };
        let argv = arguments(&utterance, Some("org.espeak.Speech.Provider"));
        assert_eq!(argv[argv.len() - 2..], ["--", "--help me"]);
        assert!(argv.contains(&"--provider=org.espeak.Speech.Provider".to_owned()));
        assert!(!arguments(&utterance, None)
            .iter()
            .any(|a| a.starts_with("--voice")));
    }
}
