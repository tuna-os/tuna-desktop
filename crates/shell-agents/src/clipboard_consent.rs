//! The clipboard history consent (`read-clipboard-history`, #1651,
//! `docs/design/clipboard-history.md`): the stored grant lists, the verdict
//! and the one pending request. This is the service part; the shell names the
//! app and draws the dialog.
//!
//! The grant keys live in the launcher schema, not `org.tuna.shell.clipboard`,
//! so that an agent's settings tools, which may write the clipboard
//! preferences, can never grant access.

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;

/// `org.tuna.shell.launcher`, which holds the grant lists.
pub const SCHEMA: &str = "org.tuna.shell.launcher";
pub const ALLOWED_KEY: &str = "clipboard-history-allowed-clients";
pub const DENIED_KEY: &str = "clipboard-history-denied-clients";

/// What the user did with the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Deny,
    Escape,
    Close,
}

impl Choice {
    /// The verdict to save and send; `None` saves nothing.
    pub(crate) fn verdict(self) -> Option<bool> {
        match self {
            Self::Allow => Some(true),
            Self::Deny | Self::Escape => Some(false),
            Self::Close => None,
        }
    }
}

/// `org.tuna.shell.launcher`, when installed with the clipboard grant keys.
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
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty())
            .collect()
    };
    (read(ALLOWED_KEY), read(DENIED_KEY))
}

/// Record a verdict for `app_id` in the two lists, without duplicates.
/// The window list's grant uses it too.
pub fn update_client_lists(
    allowed: &[String],
    denied: &[String],
    app_id: &str,
    allow: bool,
) -> (Vec<String>, Vec<String>) {
    let keep = |list: &[String]| -> Vec<String> {
        list.iter().filter(|id| *id != app_id).cloned().collect()
    };
    let (mut allowed, mut denied) = (keep(allowed), keep(denied));
    if allow {
        allowed.push(app_id.to_owned());
    } else {
        denied.push(app_id.to_owned());
    }
    (allowed, denied)
}

fn write_verdict(settings: Option<&gio::Settings>, app_id: &str, allow: bool) {
    let Some(settings) = settings else {
        return;
    };
    let (allowed, denied) = read_clients(Some(settings));
    let (next_allowed, next_denied) = update_client_lists(&allowed, &denied, app_id, allow);
    let allowed_refs: Vec<&str> = next_allowed.iter().map(String::as_str).collect();
    let denied_refs: Vec<&str> = next_denied.iter().map(String::as_str).collect();
    let _ = settings.set_strv(ALLOWED_KEY, allowed_refs.as_slice());
    let _ = settings.set_strv(DENIED_KEY, denied_refs.as_slice());
}

#[derive(Debug, Default)]
struct Pending(Option<(u64, String)>);

impl Pending {
    fn show(&mut self, id: u64, app_id: String) {
        self.0 = Some((id, app_id));
    }

    fn clear(&mut self) {
        self.0 = None;
    }

    fn is(&self, id: u64) -> bool {
        self.0.as_ref().is_some_and(|(pending, _)| *pending == id)
    }

    fn take(&mut self) -> Option<(u64, String)> {
        self.0.take()
    }
}

/// What the shell's dialog shows: may this app see and paste the clipboard
/// history? The answer names `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub request: u64,
    pub app_id: String,
    /// The app's display name.
    pub name: String,
}

/// Sends the user's answer for a request: `Some(allow)`, or `None` when
/// the prompt was closed unanswered.
type Answer = Rc<dyn Fn(u64, Option<bool>)>;

/// The shell's dialog.
type View = dyn Fn(Question);

pub struct ClipboardConsent {
    pending: RefCell<Pending>,
    view: RefCell<Option<Rc<View>>>,
    settings: Option<gio::Settings>,
    answer: Answer,
}

impl ClipboardConsent {
    pub fn new(settings: Option<gio::Settings>, answer: Answer) -> Rc<Self> {
        Rc::new(Self {
            pending: RefCell::default(),
            view: RefCell::default(),
            settings,
            answer,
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

    /// Run `changed` whenever a grant list changes (a verdict here, or a
    /// revocation with `gsettings`), so the compositor hears of it at once.
    pub fn watch(&self, changed: impl Fn() + 'static) {
        if let Some(settings) = &self.settings {
            settings.connect_changed(None, move |_, key| {
                if key == ALLOWED_KEY || key == DENIED_KEY {
                    changed();
                }
            });
        }
    }

    /// Drop the request without answering it.
    pub fn dismiss(&self) {
        self.pending.borrow_mut().clear();
    }

    /// Follow the compositor's one request.
    pub fn sync(&self, question: Option<Question>) {
        self.dismiss();
        let Some(question) = question else {
            return;
        };
        self.pending
            .borrow_mut()
            .show(question.request, question.app_id.clone());
        let view = self.view.borrow().clone();
        match view {
            Some(view) => view(question),
            None => self.cannot_show(question.request),
        }
    }

    /// The user's choice. A request that is over is left alone (`false`).
    pub fn answer(&self, request: u64, choice: Choice) -> bool {
        if !self.pending.borrow().is(request) {
            return false;
        }
        let Some((id, app_id)) = self.pending.borrow_mut().take() else {
            return false;
        };
        let verdict = choice.verdict();
        if let Some(allow) = verdict {
            write_verdict(self.settings.as_ref(), &app_id, allow);
        }
        (self.answer)(id, verdict);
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

    #[test]
    fn choices_map_allow_deny_escape_and_close() {
        assert_eq!(Choice::Allow.verdict(), Some(true));
        assert_eq!(Choice::Deny.verdict(), Some(false));
        assert_eq!(Choice::Escape.verdict(), Some(false));
        // Closing unanswered saves nothing and denies nothing.
        assert_eq!(Choice::Close.verdict(), None);
    }

    #[test]
    fn pending_answers_once() {
        let mut pending = Pending::default();
        pending.show(7, "org.tunaos.compass".into());
        assert_eq!(pending.take(), Some((7, "org.tunaos.compass".into())));
        assert_eq!(pending.take(), None);
    }

    /// The launcher settings in memory, with the schema source; `None`
    /// without `glib-compile-schemas`.
    fn memory_settings() -> Option<(gio::SettingsSchemaSource, gio::Settings)> {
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
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        Some((source, settings))
    }

    #[test]
    fn verdicts_are_saved_to_the_launcher_clipboard_keys() {
        let Some((source, settings)) = memory_settings() else {
            return;
        };
        assert_eq!(read_clients(Some(&settings)), (vec![], vec![]));
        write_verdict(Some(&settings), "org.tunaos.compass", true);
        write_verdict(Some(&settings), "org.example.Spy", false);
        assert_eq!(
            read_clients(Some(&settings)),
            (
                vec!["org.tunaos.compass".to_owned()],
                vec!["org.example.Spy".to_owned()]
            )
        );
        // The list-windows grant is separate.
        assert!(settings.strv("list-windows-allowed-clients").is_empty());
        // The clipboard preferences schema carries no grant.
        let prefs = source.lookup("org.tuna.shell.clipboard", false).unwrap();
        assert!(!prefs.has_key("allowed-clients") && !prefs.has_key(ALLOWED_KEY));
    }

    /// What the compositor was told.
    type Log<T> = Rc<RefCell<Vec<T>>>;

    fn service(
        settings: Option<gio::Settings>,
    ) -> (Rc<ClipboardConsent>, Log<(u64, Option<bool>)>) {
        let answers = Log::<(u64, Option<bool>)>::default();
        let told = answers.clone();
        let service = ClipboardConsent::new(
            settings,
            Rc::new(move |id, verdict| told.borrow_mut().push((id, verdict))),
        );
        (service, answers)
    }

    fn question(request: u64, app_id: &str) -> Question {
        Question {
            request,
            app_id: app_id.to_owned(),
            name: app_id.to_owned(),
        }
    }

    #[test]
    fn a_question_that_cannot_be_shown_is_cancelled_and_not_saved() {
        let settings = memory_settings().map(|(_, settings)| settings);
        let (service, answers) = service(settings.clone());
        // No view hook: cancelled at once.
        service.sync(Some(question(1, "one")));
        assert_eq!(*answers.borrow(), [(1, None)]);
        assert!(!service.answer(1, Choice::Allow), "already cancelled");
        // The shell reports it cannot show the view.
        service.on_question(|_| {});
        service.sync(Some(question(2, "two")));
        service.cannot_show(2);
        service.cannot_show(2);
        assert_eq!(*answers.borrow(), [(1, None), (2, None)]);
        assert!(!service.answer(2, Choice::Deny), "already cancelled");
        assert_eq!(read_clients(settings.as_ref()), (vec![], vec![]));
    }

    #[test]
    fn answers_for_a_finished_request_do_nothing() {
        let settings = memory_settings().map(|(_, settings)| settings);
        let (service, answers) = service(settings.clone());
        let shown = Log::<u64>::default();
        let view = shown.clone();
        service.on_question(move |q| view.borrow_mut().push(q.request));
        service.sync(Some(question(1, "one")));
        service.sync(Some(question(2, "two")));
        assert_eq!(*shown.borrow(), [1, 2]);
        assert!(!service.answer(1, Choice::Allow), "superseded");
        service.cannot_show(1);
        assert!(answers.borrow().is_empty());
        assert!(service.answer(2, Choice::Allow));
        assert!(!service.answer(2, Choice::Deny), "answered once");
        service.sync(Some(question(3, "three")));
        service.dismiss();
        assert!(!service.answer(3, Choice::Allow), "dismissed");
        assert_eq!(*answers.borrow(), [(2, Some(true))]);
        if settings.is_some() {
            assert_eq!(
                read_clients(settings.as_ref()),
                (vec!["two".to_owned()], vec![])
            );
        }
    }

    #[test]
    fn a_verdict_is_saved_before_it_is_sent_and_close_saves_nothing() {
        let Some((_, settings)) = memory_settings() else {
            return;
        };
        let seen = Log::<(Option<bool>, Vec<String>)>::default();
        let (told, saved) = (seen.clone(), settings.clone());
        let service = ClipboardConsent::new(
            Some(settings),
            Rc::new(move |_, verdict| {
                told.borrow_mut()
                    .push((verdict, read_clients(Some(&saved)).1));
            }),
        );
        service.on_question(|_| {});
        for (request, app, choice) in [
            (1, "closed", Choice::Close),
            (2, "denied", Choice::Deny),
            (3, "escaped", Choice::Escape),
        ] {
            service.sync(Some(question(request, app)));
            assert!(service.answer(request, choice));
        }
        assert_eq!(
            *seen.borrow(),
            [
                (None, vec![]),
                (Some(false), vec!["denied".to_owned()]),
                (Some(false), vec!["denied".to_owned(), "escaped".to_owned()]),
            ]
        );
    }
}
