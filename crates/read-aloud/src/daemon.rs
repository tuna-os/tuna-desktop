use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;

use crate::command::Command;
use crate::reading::{Reading, State, Step};
use crate::settings::{self, Preferences};
use crate::speaker::{Speaker, Utterance};
use crate::{atspi, orca, sources, voice};
use crate::{BUS_NAME, INTERFACE, OBJECT_PATH};

const NODE_XML: &str = r#"<node><interface name="org.tuna.ReadAloud">
  <method name="Do"><arg type="s" direction="in" name="command"/></method>
  <method name="Speak"><arg type="s" direction="in" name="text"/></method>
  <method name="ListVoices"><arg type="a(sss)" direction="out" name="voices"/></method>
  <signal name="Changed"><arg type="s" name="state"/><arg type="s" name="sentence"/><arg type="b" name="show_sentence"/></signal>
</interface></node>"#;

pub struct Daemon {
    settings: Option<gio::Settings>,
    speaker: Rc<dyn Speaker>,
    connection: RefCell<Option<gio::DBusConnection>>,
    reading: RefCell<Reading>,
    defer_to_orca: Box<dyn Fn() -> bool>,
}

fn screen_reader_enabled() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    let id = "org.gnome.desktop.a11y.applications";
    source.lookup(id, true).is_some_and(|schema| {
        schema.has_key("screen-reader-enabled")
            && gio::Settings::new(id).boolean("screen-reader-enabled")
    })
}

pub fn orca_is_speaking() -> bool {
    orca::should_defer(screen_reader_enabled(), orca::orca_running())
}

fn selected_else_focused() -> Option<String> {
    sources::first_text(&[&atspi::selected_text, &atspi::focused_text])
}

async fn blocking_text(read: fn() -> Option<String>) -> Option<String> {
    gio::spawn_blocking(read).await.ok().flatten()
}

impl Daemon {
    pub fn new(
        settings: Option<gio::Settings>,
        speaker: Rc<dyn Speaker>,
        defer_to_orca: Box<dyn Fn() -> bool>,
    ) -> Rc<Daemon> {
        let daemon = Rc::new(Daemon {
            settings,
            speaker,
            connection: RefCell::new(None),
            reading: RefCell::new(Reading::default()),
            defer_to_orca,
        });
        let weak = Rc::downgrade(&daemon);
        daemon.speaker.on_finished(Box::new(move || {
            if let Some(daemon) = weak.upgrade() {
                daemon.sentence_finished();
            }
        }));
        daemon
    }

    fn preferences(&self) -> Preferences {
        Preferences::read(self.settings.as_ref())
    }

    fn voices_reply(&self) -> glib::Variant {
        let voices: Vec<(String, String, String)> = self
            .speaker
            .voices()
            .into_iter()
            .map(|v| (v.provider, v.identifier, v.name))
            .collect();
        (voices,).to_variant()
    }

    pub fn state(&self) -> State {
        self.reading.borrow().state()
    }

    pub fn handle(self: &Rc<Self>, command: Command) {
        let active = self.reading.borrow().is_active();
        match command {
            Command::Stop => self.stop(),
            Command::TogglePause => self.toggle_pause(),
            Command::Faster | Command::Slower => self.change_rate(command == Command::Faster),
            Command::SkipSentence => self.skip(),
            Command::SpeakSelection | Command::ReadWindow if active => self.stop(),
            Command::SpeakSelection | Command::ReadWindow => {
                if !self.preferences().shortcuts_enabled {
                    return;
                }
                let daemon = self.clone();
                glib::spawn_future_local(async move {
                    let text = if command == Command::SpeakSelection {
                        daemon.selection_text().await
                    } else {
                        blocking_text(atspi::window_text).await
                    };
                    match text {
                        Some(text) => daemon.begin(&text),
                        None => eprintln!("tuna-read-aloud: {}: nothing to read", command.name()),
                    }
                });
            }
        }
    }

    async fn selection_text(&self) -> Option<String> {
        blocking_text(selected_else_focused).await
    }

    pub fn speak_notification(self: &Rc<Self>, text: &str) {
        let wanted = self
            .settings
            .as_ref()
            .is_some_and(|s| s.boolean(settings::READ_NOTIFICATIONS));
        if wanted && !self.reading.borrow().is_active() {
            if let Some(text) = sources::clean(text.to_owned()) {
                self.begin(&text);
            }
        }
    }

    pub fn begin(self: &Rc<Self>, text: &str) {
        if (self.defer_to_orca)() {
            eprintln!("tuna-read-aloud: Orca is running, leaving the speech to it");
            return;
        }
        if !self.speaker.can_speak() {
            eprintln!("tuna-read-aloud: no Spiel voices are installed");
            return;
        }
        let step = self.reading.borrow_mut().begin(text);
        self.apply(step);
    }

    fn apply(&self, step: Step) {
        let prefs = self.preferences();
        match step {
            Step::Say(text) => {
                let voices = self.speaker.voices();
                let chosen = voice::pick(&voices, &prefs.provider, &prefs.voice);
                self.speaker.speak(&Utterance {
                    text,
                    voice: chosen.map(|v| v.identifier.clone()),
                    rate: prefs.rate,
                    pitch: prefs.pitch,
                });
            }
            Step::Finished => {}
        }
        self.announce();
    }

    fn sentence_finished(&self) {
        if self.reading.borrow().state() != State::Speaking {
            return;
        }
        let step = self.reading.borrow_mut().advance();
        self.apply(step);
    }

    fn skip(&self) {
        if !self.reading.borrow().is_active() {
            return;
        }
        self.speaker.cancel();
        let step = self.reading.borrow_mut().advance();
        self.apply(step);
    }

    fn stop(&self) {
        self.reading.borrow_mut().stop();
        self.speaker.cancel();
        self.announce();
    }

    fn toggle_pause(&self) {
        match self.reading.borrow_mut().toggle_pause() {
            State::Paused => self.speaker.pause(),
            State::Speaking => self.speaker.resume(),
            State::Idle => {}
        }
        self.announce();
    }

    fn change_rate(&self, faster: bool) {
        if let Some(settings) = &self.settings {
            let rate = settings::stepped_rate(settings.double(settings::RATE), faster);
            let _ = settings.set_double(settings::RATE, rate);
        }
    }

    fn announce(&self) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let reading = self.reading.borrow();
        let show = self.preferences().highlight_words;
        let body = (
            reading.state().name(),
            reading.current().unwrap_or(""),
            show,
        );
        if let Err(error) = connection.emit_signal(
            None,
            OBJECT_PATH,
            INTERFACE,
            "Changed",
            Some(&body.to_variant()),
        ) {
            eprintln!("tuna-read-aloud: cannot announce the reading: {error}");
        }
    }

    pub fn serve(
        self: &Rc<Self>,
        on_name_lost: impl Fn() + 'static,
    ) -> Result<gio::OwnerId, glib::Error> {
        let info = gio::DBusNodeInfo::for_xml(NODE_XML)?;
        let interface = info
            .lookup_interface(INTERFACE)
            .expect("interface in NODE_XML");
        let daemon = self.clone();
        Ok(gio::bus_own_name(
            gio::BusType::Session,
            BUS_NAME,
            gio::BusNameOwnerFlags::NONE,
            move |connection, _| {
                *daemon.connection.borrow_mut() = Some(connection.clone());
                let daemon = daemon.clone();
                let registered = connection
                    .register_object(OBJECT_PATH, &interface)
                    .method_call(move |_, _, _, _, method, params, invocation| {
                        if method == "ListVoices" {
                            invocation.return_value(Some(&daemon.voices_reply()));
                            return;
                        }
                        let argument = params.child_value(0).str().unwrap_or_default().to_owned();
                        match method {
                            "Do" => match Command::parse(&argument) {
                                Some(command) => daemon.handle(command),
                                None => eprintln!("tuna-read-aloud: unknown command {argument:?}"),
                            },
                            "Speak" => daemon.speak_notification(&argument),
                            _ => {}
                        }
                        invocation.return_value(None);
                    })
                    .build();
                if let Err(error) = registered {
                    eprintln!("tuna-read-aloud: cannot export the object: {error}");
                }
            },
            |_, _| {},
            move |_, _| on_name_lost(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::Voice;
    use std::cell::Cell;

    #[derive(Default)]
    struct Fake {
        said: RefCell<Vec<String>>,
        cancels: Cell<u32>,
        paused: Cell<bool>,
        installed: Vec<Voice>,
        mute: bool,
    }

    impl Speaker for Rc<Fake> {
        fn voices(&self) -> Vec<Voice> {
            self.installed.clone()
        }
        fn can_speak(&self) -> bool {
            !self.mute
        }
        fn speak(&self, utterance: &Utterance) {
            self.said.borrow_mut().push(utterance.text.clone());
        }
        fn pause(&self) {
            self.paused.set(true);
        }
        fn resume(&self) {
            self.paused.set(false);
        }
        fn cancel(&self) {
            self.cancels.set(self.cancels.get() + 1);
        }
        fn on_finished(&self, _: Box<dyn Fn()>) {}
    }

    fn daemon(orca: bool) -> (Rc<Daemon>, Rc<Fake>) {
        let fake = Rc::new(Fake::default());
        let daemon = Daemon::new(None, Rc::new(fake.clone()), Box::new(move || orca));
        (daemon, fake)
    }

    #[test]
    fn reading_starts_with_the_first_sentence() {
        let (daemon, fake) = daemon(false);
        daemon.begin("One. Two.");
        assert_eq!(*fake.said.borrow(), ["One."]);
        assert_eq!(daemon.state(), State::Speaking);
    }

    #[test]
    fn orca_running_means_nothing_is_spoken() {
        let (daemon, fake) = daemon(true);
        daemon.begin("One.");
        assert!(fake.said.borrow().is_empty());
        assert_eq!(daemon.state(), State::Idle);
    }

    #[test]
    fn the_shortcut_again_stops_the_reading() {
        let (daemon, fake) = daemon(false);
        daemon.begin("One. Two.");
        daemon.handle(Command::SpeakSelection);
        assert_eq!(daemon.state(), State::Idle);
        assert_eq!(fake.cancels.get(), 1);
    }

    #[test]
    fn pause_resume_and_skip_drive_the_speaker() {
        let (daemon, fake) = daemon(false);
        daemon.begin("One. Two. Three.");
        daemon.handle(Command::TogglePause);
        assert!(fake.paused.get());
        daemon.handle(Command::TogglePause);
        assert!(!fake.paused.get());
        daemon.handle(Command::SkipSentence);
        assert_eq!(*fake.said.borrow(), ["One.", "Two."]);
    }

    #[test]
    fn notifications_are_not_read_while_the_setting_is_off() {
        let (daemon, fake) = daemon(false);
        daemon.speak_notification("New mail");
        assert!(fake.said.borrow().is_empty());
    }

    #[test]
    fn list_voices_replies_with_provider_identifier_and_name() {
        let fake = Rc::new(Fake {
            installed: vec![Voice {
                provider: "ai.piper.Speech.Provider".into(),
                name: "ljspeech".into(),
                identifier: "en_US-ljspeech-high".into(),
            }],
            ..Fake::default()
        });
        let daemon = Daemon::new(None, Rc::new(fake), Box::new(|| false));
        let reply = daemon.voices_reply();
        assert_eq!(reply.type_().as_str(), "(a(sss))");
        assert_eq!(
            reply.child_value(0).get::<Vec<(String, String, String)>>(),
            Some(vec![(
                "ai.piper.Speech.Provider".into(),
                "en_US-ljspeech-high".into(),
                "ljspeech".into()
            )])
        );
    }

    #[test]
    fn a_speaker_without_voices_starts_no_reading() {
        let fake = Rc::new(Fake {
            mute: true,
            ..Fake::default()
        });
        let daemon = Daemon::new(None, Rc::new(fake.clone()), Box::new(|| false));
        daemon.begin("One.");
        assert!(fake.said.borrow().is_empty());
        assert_eq!(daemon.state(), State::Idle);
    }
}
