//! The `list-windows` consent for `org.tunaos.compass.Shell.Windows`
//! (#1687): the stored grant lists, the verdict and the one pending request.
//! This is the service part; the shell names the app and draws the dialog.
//!
//! When an app with no verdict calls the contract, the call is refused and
//! the user is asked once. Allow and Deny (and Escape, Deny's key) are saved
//! to `org.tuna.shell.launcher list-windows-allowed-clients` /
//! `list-windows-denied-clients`; closing the prompt otherwise saves
//! nothing. The app calls again after a grant, as it does after any change.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;

pub use crate::clipboard_consent::Choice;
use crate::window_list::{update_client_lists, SCHEMA};

pub const ALLOWED_KEY: &str = "list-windows-allowed-clients";
pub const DENIED_KEY: &str = "list-windows-denied-clients";

/// `org.tuna.shell.launcher`, when installed with the grant keys.
pub fn settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    (schema.has_key(ALLOWED_KEY) && schema.has_key(DENIED_KEY)).then(|| gio::Settings::new(SCHEMA))
}

/// `(allowed, denied)` from the settings; both empty without the schema.
pub fn read_clients(settings: Option<&gio::Settings>) -> (Vec<String>, Vec<String>) {
    let Some(settings) = settings else {
        return (Vec::new(), Vec::new());
    };
    let read = |key: &str| {
        settings
            .strv(key)
            .iter()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty())
            .collect()
    };
    (read(ALLOWED_KEY), read(DENIED_KEY))
}

fn write_verdict(settings: Option<&gio::Settings>, app_id: &str, allow: bool) {
    let Some(settings) = settings else {
        return;
    };
    let (allowed, denied) = read_clients(Some(settings));
    let (allowed, denied) = update_client_lists(&allowed, &denied, app_id, allow);
    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let denied: Vec<&str> = denied.iter().map(String::as_str).collect();
    let _ = settings.set_strv(ALLOWED_KEY, allowed.as_slice());
    let _ = settings.set_strv(DENIED_KEY, denied.as_slice());
}

/// What the shell's dialog shows: may this app see and switch the windows?
/// The answer names `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub request: u64,
    pub app_id: String,
    /// The app's display name.
    pub name: String,
}

/// The shell's dialog.
type View = dyn Fn(Question);

pub struct WindowsConsent {
    /// The request on screen and its app; one prompt at a time, later ones
    /// wait for the app's next call.
    pending: RefCell<Option<(u64, String)>>,
    last_request: Cell<u64>,
    view: RefCell<Option<Rc<View>>>,
    settings: Option<gio::Settings>,
}

impl WindowsConsent {
    pub fn new(settings: Option<gio::Settings>) -> Rc<Self> {
        Rc::new(Self {
            pending: RefCell::default(),
            last_request: Cell::default(),
            view: RefCell::default(),
            settings,
        })
    }

    /// The dialog: `f` shows the question, and the shell then calls
    /// [`Self::answer`] or [`Self::cannot_show`]. Without one every question
    /// is cancelled.
    pub fn on_question(&self, f: impl Fn(Question) + 'static) {
        *self.view.borrow_mut() = Some(Rc::new(f));
    }

    /// The grant lists as saved.
    pub fn clients(&self) -> (Vec<String>, Vec<String>) {
        read_clients(self.settings.as_ref())
    }

    /// Ask about `app_id`, unless a prompt is already up. Without the
    /// settings schema there is nowhere to keep a verdict: no prompt.
    pub fn ask(&self, app_id: &str, name: &str) {
        if self.settings.is_none() || self.pending.borrow().is_some() {
            return;
        }
        self.prompt(app_id, name);
    }

    /// Put the question about `app_id` to the view, whatever the settings.
    pub fn prompt(&self, app_id: &str, name: &str) {
        let request = self.last_request.get() + 1;
        self.last_request.set(request);
        *self.pending.borrow_mut() = Some((request, app_id.to_owned()));
        let view = self.view.borrow().clone();
        match view {
            Some(view) => view(Question {
                request,
                app_id: app_id.to_owned(),
                name: name.to_owned(),
            }),
            None => self.cannot_show(request),
        }
    }

    /// Drop the request without answering it (the session locked). `true`
    /// when there was one, so the shell takes its dialog down.
    pub fn dismiss(&self) -> bool {
        self.pending.borrow_mut().take().is_some()
    }

    /// The user's choice. A request that is over is left alone (`false`).
    pub fn answer(&self, request: u64, choice: Choice) -> bool {
        let app_id = {
            let mut pending = self.pending.borrow_mut();
            match pending.take_if(|(id, _)| *id == request) {
                Some((_, app_id)) => app_id,
                None => return false,
            }
        };
        if let Some(allow) = choice.verdict() {
            write_verdict(self.settings.as_ref(), &app_id, allow);
        }
        true
    }

    /// The shell cannot show the question: it is cancelled, as by a closed
    /// prompt, and nothing is saved.
    pub fn cannot_show(&self, request: u64) {
        self.answer(request, Choice::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The launcher settings in memory; `None` without `glib-compile-schemas`.
    fn memory_settings() -> Option<gio::Settings> {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.path().join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return None;
        }
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        Some(gio::Settings::new_full(&schema, Some(&backend), None))
    }

    /// The service with a view that records what it was asked.
    fn shown(settings: gio::Settings) -> (Rc<WindowsConsent>, Rc<RefCell<Vec<Question>>>) {
        let service = WindowsConsent::new(Some(settings));
        let asked: Rc<RefCell<Vec<Question>>> = Rc::default();
        let view = asked.clone();
        service.on_question(move |q| view.borrow_mut().push(q));
        (service, asked)
    }

    #[test]
    fn verdicts_are_saved_to_the_launcher_keys() {
        let Some(settings) = memory_settings() else {
            return;
        };
        assert_eq!(
            read_clients(Some(&settings)),
            (vec![], vec![]),
            "empty by default"
        );
        write_verdict(Some(&settings), "org.tunaos.compass", true);
        write_verdict(Some(&settings), "org.example.Spy", false);
        assert_eq!(
            read_clients(Some(&settings)),
            (
                vec!["org.tunaos.compass".to_owned()],
                vec!["org.example.Spy".to_owned()]
            )
        );
        write_verdict(Some(&settings), "org.tunaos.compass", false);
        assert_eq!(
            read_clients(Some(&settings)).1,
            ["org.example.Spy", "org.tunaos.compass"]
        );
    }

    #[test]
    fn a_question_that_cannot_be_shown_is_cancelled_and_not_saved() {
        let Some(settings) = memory_settings() else {
            return;
        };
        // No view hook: cancelled at once.
        let service = WindowsConsent::new(Some(settings.clone()));
        service.ask("one", "One");
        assert!(!service.answer(1, Choice::Allow), "already cancelled");
        assert!(!service.dismiss(), "nothing left pending");
        // The shell reports it cannot show the view; a later ask prompts again.
        let asked: Rc<RefCell<Vec<u64>>> = Rc::default();
        let view = asked.clone();
        service.on_question(move |q| view.borrow_mut().push(q.request));
        service.ask("two", "Two");
        service.cannot_show(2);
        assert!(!service.answer(2, Choice::Deny), "already cancelled");
        service.ask("two", "Two");
        assert_eq!(*asked.borrow(), [2, 3]);
        assert_eq!(read_clients(Some(&settings)), (vec![], vec![]));
    }

    #[test]
    fn one_prompt_at_a_time_and_stale_answers_do_nothing() {
        let Some(settings) = memory_settings() else {
            return;
        };
        let (service, asked) = shown(settings.clone());
        service.ask("one", "One");
        service.ask("later", "Later");
        assert_eq!(
            *asked.borrow(),
            [Question {
                request: 1,
                app_id: "one".into(),
                name: "One".into()
            }]
        );
        assert!(service.dismiss());
        assert!(!service.answer(1, Choice::Allow), "dismissed");
        service.ask("two", "Two");
        assert!(!service.answer(1, Choice::Allow), "stale");
        service.cannot_show(1);
        assert_eq!(read_clients(Some(&settings)), (vec![], vec![]));
        assert!(service.answer(2, Choice::Escape));
        assert!(!service.answer(2, Choice::Allow), "answered once");
        service.ask("three", "Three");
        assert!(service.answer(3, Choice::Close));
        service.ask("four", "Four");
        assert!(service.answer(4, Choice::Allow));
        assert_eq!(
            read_clients(Some(&settings)),
            (vec!["four".to_owned()], vec!["two".to_owned()])
        );
    }

    #[test]
    fn no_prompt_without_the_settings_schema() {
        let service = WindowsConsent::new(None);
        service.on_question(|_| panic!("asked"));
        service.ask("one", "One");
        assert!(!service.dismiss());
    }

    #[test]
    fn neither_grant_is_the_other() {
        use crate::clipboard_consent as clipboard;
        let Some(settings) = memory_settings() else {
            return;
        };
        write_verdict(Some(&settings), "org.tunaos.compass", true);
        assert_eq!(clipboard::read_clients(Some(&settings)), (vec![], vec![]));
        let app = vec!["org.tunaos.compass"];
        settings
            .set_strv(clipboard::ALLOWED_KEY, app.as_slice())
            .unwrap();
        write_verdict(Some(&settings), "org.tunaos.compass", false);
        assert_eq!(
            read_clients(Some(&settings)),
            (vec![], vec!["org.tunaos.compass".to_owned()])
        );
        assert_eq!(clipboard::read_clients(Some(&settings)).0, app);
    }
}
