use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use glib::translate::ToGlibPtr;

use crate::speaker::{Speaker, Utterance};
use crate::voice::Voice;

const LIBRARY_NAMES: [&str; 3] = ["libspiel-1.0.so.1", "libspiel-1.0.so.0", "libspiel-1.0.so"];

type TypeFn = unsafe extern "C" fn() -> glib::ffi::GType;
type SpeakerFn = unsafe extern "C" fn(*mut glib::gobject_ffi::GObject);
type FinishedCallback = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type SpeakFn =
    unsafe extern "C" fn(*mut glib::gobject_ffi::GObject, *mut glib::gobject_ffi::GObject);

pub struct SpielSpeaker {
    speaker: glib::Object,
    utterance_type: glib::Type,
    speak: SpeakFn,
    pause: SpeakerFn,
    resume: SpeakerFn,
    cancel: SpeakerFn,
    current: Rc<RefCell<Option<glib::Object>>>,
    finished: FinishedCallback,
    _library: libloading::Library,
}

fn load_library() -> Result<libloading::Library, String> {
    let mut last = String::from("no library names");
    for name in LIBRARY_NAMES {
        // SAFETY: libspiel runs no unsound initialisers when loaded.
        match unsafe { libloading::Library::new(name) } {
            Ok(library) => return Ok(library),
            Err(error) => last = error.to_string(),
        }
    }
    Err(last)
}

fn string_property(object: &glib::Object, name: &str) -> String {
    if object.find_property(name).is_none() {
        return String::new();
    }
    object.property::<Option<String>>(name).unwrap_or_default()
}

fn provider_name(voice: &glib::Object) -> String {
    if voice.find_property("provider").is_none() {
        return String::new();
    }
    voice
        .property::<Option<glib::Object>>("provider")
        .map(|provider| string_property(&provider, "well-known-name"))
        .unwrap_or_default()
}

impl SpielSpeaker {
    pub async fn connect() -> Result<SpielSpeaker, String> {
        let library = load_library()?;
        // SAFETY: the symbols have these C signatures in libspiel's public header.
        let (speaker_type, utterance_type, speak, pause, resume, cancel) = unsafe {
            let symbol = |name: &[u8]| library.get::<*const ()>(name).map(|s| *s);
            let speaker_type: TypeFn = std::mem::transmute(
                symbol(b"spiel_speaker_get_type\0").map_err(|e| e.to_string())?,
            );
            let utterance_type: TypeFn = std::mem::transmute(
                symbol(b"spiel_utterance_get_type\0").map_err(|e| e.to_string())?,
            );
            let speak: SpeakFn =
                std::mem::transmute(symbol(b"spiel_speaker_speak\0").map_err(|e| e.to_string())?);
            let pause: SpeakerFn =
                std::mem::transmute(symbol(b"spiel_speaker_pause\0").map_err(|e| e.to_string())?);
            let resume: SpeakerFn =
                std::mem::transmute(symbol(b"spiel_speaker_resume\0").map_err(|e| e.to_string())?);
            let cancel: SpeakerFn =
                std::mem::transmute(symbol(b"spiel_speaker_cancel\0").map_err(|e| e.to_string())?);
            (
                speaker_type(),
                utterance_type(),
                speak,
                pause,
                resume,
                cancel,
            )
        };
        // SAFETY: SpielSpeaker implements GAsyncInitable.
        let speaker = unsafe {
            gio::AsyncInitable::with_type_future(
                glib::translate::from_glib(speaker_type),
                glib::Priority::DEFAULT,
            )
        }
        .await
        .map_err(|e: glib::Error| e.to_string())?;
        let speaker: glib::Object = speaker;
        let current: Rc<RefCell<Option<glib::Object>>> = Rc::default();
        let finished: FinishedCallback = Rc::default();
        let (watching, notify) = (current.clone(), finished.clone());
        speaker.connect_local("utterance-finished", false, move |args| {
            let done = args.get(1).and_then(|v| v.get::<glib::Object>().ok());
            let is_current = watching.borrow().as_ref() == done.as_ref();
            if is_current {
                watching.borrow_mut().take();
                if let Some(callback) = notify.borrow().clone() {
                    callback();
                }
            }
            None
        });
        Ok(SpielSpeaker {
            speaker,
            utterance_type: unsafe { glib::translate::from_glib(utterance_type) },
            speak,
            pause,
            resume,
            cancel,
            current,
            finished,
            _library: library,
        })
    }

    fn voice_objects(&self) -> Vec<glib::Object> {
        if self.speaker.find_property("voices").is_none() {
            return Vec::new();
        }
        let Some(model) = self.speaker.property::<Option<gio::ListModel>>("voices") else {
            return Vec::new();
        };
        (0..model.n_items()).filter_map(|i| model.item(i)).collect()
    }

    fn call(&self, function: SpeakerFn) {
        // SAFETY: the speaker is a live SpielSpeaker.
        unsafe { function(self.speaker.to_glib_none().0) }
    }
}

impl Speaker for SpielSpeaker {
    fn voices(&self) -> Vec<Voice> {
        self.voice_objects()
            .iter()
            .map(|voice| Voice {
                provider: provider_name(voice),
                name: string_property(voice, "name"),
                identifier: string_property(voice, "identifier"),
            })
            .collect()
    }

    fn speak(&self, utterance: &Utterance) {
        let voice = utterance.voice.as_deref().and_then(|id| {
            self.voice_objects()
                .into_iter()
                .find(|v| string_property(v, "identifier") == id)
        });
        let object = glib::Object::builder_with_type(self.utterance_type)
            .property("text", utterance.text.as_str())
            .property("rate", utterance.rate)
            .property("pitch", utterance.pitch)
            .build();
        if let Some(voice) = voice {
            object.set_property("voice", voice);
        }
        *self.current.borrow_mut() = Some(object.clone());
        // SAFETY: both are live objects of the types the function takes.
        unsafe { (self.speak)(self.speaker.to_glib_none().0, object.to_glib_none().0) }
    }

    fn pause(&self) {
        self.call(self.pause);
    }

    fn resume(&self) {
        self.call(self.resume);
    }

    fn cancel(&self) {
        self.current.borrow_mut().take();
        self.call(self.cancel);
    }

    fn on_finished(&self, callback: Box<dyn Fn()>) {
        *self.finished.borrow_mut() = Some(Rc::from(callback));
    }
}
