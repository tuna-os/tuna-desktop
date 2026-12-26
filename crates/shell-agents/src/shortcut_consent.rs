//! GNOME's shortcuts-inhibitor consent (`inhibitShortcutsDialog.js`) and its
//! PermissionStore vocabulary: the allowlist, the stored verdict and the one
//! pending request. This is the service part; the shell identifies the app and
//! draws the dialog. Unknown/window-backed apps are deliberately not remembered.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::*;

const BUS: &str = "org.freedesktop.impl.portal.PermissionStore";
const PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const TABLE: &str = "gnome";
const ID: &str = "shortcuts-inhibitor";

/// The apps GNOME Shell allows without asking (inhibitShortcutsDialog.js).
const APP_ALLOWLIST: [&str; 1] = ["org.gnome.Settings.desktop"];

/// What the user did with the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Deny,
    /// GNOME binds Escape to the Deny button, so it is remembered too.
    Escape,
    /// The window went away without a button: this request only.
    Close,
}

impl Choice {
    /// Whether the request is allowed, and whether the verdict is saved.
    fn response(self) -> (bool, bool) {
        match self {
            Self::Allow => (true, true),
            Self::Deny | Self::Escape => (false, true),
            Self::Close => (false, false),
        }
    }
}

/// A PermissionStore verdict for one app (`Lookup`'s `a{sas}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stored {
    Granted,
    Denied,
    /// No usable entry, or no usable store: open the prompt.
    Ask,
}

/// `Lookup`'s reply: the table's permissions and the entry's data.
const LOOKUP_REPLY: &str = "(a{sas}v)";

/// Read `app_id`'s verdict from a `Lookup` reply (`None`: the call
/// failed). Only an exact first `GRANTED` grants; anything absent,
/// malformed or unknown asks rather than deciding. The shape is checked
/// first: glib's map conversion panics on non-dictionary containers.
fn stored_decision(reply: Option<&glib::Variant>, app_id: &str) -> Stored {
    let first = reply
        .filter(|v| v.type_().as_str() == LOOKUP_REPLY)
        .and_then(|v| v.try_child_value(0))
        .and_then(|v| v.get::<HashMap<String, Vec<String>>>())
        .and_then(|p| p.get(app_id).and_then(|v| v.first()).cloned());
    match first.as_deref() {
        Some("GRANTED") => Stored::Granted,
        Some("DENIED") => Stored::Denied,
        _ => Stored::Ask,
    }
}

/// Whether `app_id` inhibits shortcuts without a prompt or a stored verdict.
fn always_allowed(app_id: &str) -> bool {
    APP_ALLOWLIST.contains(&app_id)
}

/// `SetPermission(table, create, id, app, permissions)` for a verdict.
fn set_permission_args(app_id: &str, allow: bool) -> glib::Variant {
    let grant = if allow { "GRANTED" } else { "DENIED" };
    (TABLE, true, ID, app_id, vec![grant]).to_variant()
}

/// An answer to send, once.
#[derive(Debug, PartialEq, Eq)]
struct Answered {
    id: u64,
    allow: bool,
    /// The app id to save the verdict for.
    store: Option<String>,
}

/// The one request on screen: its id and stable app id.
#[derive(Debug, Default)]
struct Pending(Option<(u64, Option<String>)>);

impl Pending {
    fn show(&mut self, id: u64, app: Option<String>) {
        self.0 = Some((id, app));
    }

    fn clear(&mut self) {
        self.0 = None;
    }

    fn is(&self, id: u64) -> bool {
        self.0.as_ref().is_some_and(|(pending, _)| *pending == id)
    }

    /// Answer the request at most once; only known apps are saved.
    fn answer(&mut self, allow: bool, remember: bool) -> Option<Answered> {
        let (id, app) = self.0.take()?;
        Some(Answered {
            id,
            allow,
            store: app.filter(|_| remember),
        })
    }
}

/// What the shell's dialog shows: may this app inhibit the shortcuts? The
/// answer names `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub request: u64,
    /// The app's stable desktop id; `None` when no desktop file backs it,
    /// and then nothing is looked up or saved.
    pub app_id: Option<String>,
    /// The app's display name.
    pub name: Option<String>,
}

/// Tells the compositor: the request number, and whether it is allowed.
type Answer = Rc<dyn Fn(u64, bool)>;

/// Saves a verdict for an app id.
type Save = Box<dyn Fn(String, bool)>;

/// The shell's dialog.
type View = dyn Fn(Question);

pub struct ShortcutConsent {
    pending: RefCell<Pending>,
    view: RefCell<Option<Rc<View>>>,
    answer: Answer,
    save: Save,
}

impl ShortcutConsent {
    pub fn new(answer: Rc<dyn Fn(u64, bool)>) -> Rc<Self> {
        Self::with_save(answer, Box::new(save_permission))
    }

    fn with_save(answer: Answer, save: Save) -> Rc<Self> {
        Rc::new(Self {
            pending: RefCell::default(),
            view: RefCell::default(),
            answer,
            save,
        })
    }

    /// The dialog: `f` shows the question, and the shell then calls
    /// [`Self::answer`] or [`Self::cannot_show`]. Without one every question
    /// is refused.
    pub fn on_question(&self, f: impl Fn(Question) + 'static) {
        *self.view.borrow_mut() = Some(Rc::new(f));
    }

    /// Drop the request without answering it.
    pub fn dismiss(&self) {
        self.pending.borrow_mut().clear();
    }

    /// Follow the compositor's one request, asking the shell only when
    /// neither the allowlist nor a stored verdict decides it.
    pub fn sync(self: &Rc<Self>, question: Option<Question>) {
        self.dismiss();
        let Some(question) = question else {
            return;
        };
        let id = question.request;
        self.pending.borrow_mut().show(id, question.app_id.clone());
        let Some(app_id) = question.app_id.clone() else {
            self.ask(question);
            return;
        };
        if always_allowed(&app_id) {
            self.respond(true, false);
            return;
        }
        // Both bus acquisition and calls are asynchronous and bounded;
        // missing/broken PermissionStore opens the prompt, never grants.
        let weak = Rc::downgrade(self);
        gio::bus_get(
            gio::BusType::Session,
            gio::Cancellable::NONE,
            move |result| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if !this.is_pending(id) {
                    return;
                }
                let Ok(conn) = result else {
                    this.ask(question);
                    return;
                };
                let weak = Rc::downgrade(&this);
                conn.call(
                    Some(BUS),
                    PATH,
                    BUS,
                    "Lookup",
                    Some(&(TABLE, ID).to_variant()),
                    glib::VariantTy::new(LOOKUP_REPLY).ok(),
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                    move |result| {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        if !this.is_pending(id) {
                            return;
                        }
                        match stored_decision(result.ok().as_ref(), &app_id) {
                            Stored::Granted => this.respond(true, false),
                            Stored::Denied => this.respond(false, false),
                            Stored::Ask => this.ask(question),
                        }
                    },
                );
            },
        );
    }

    /// The user's choice. A request that is over is left alone (`false`).
    pub fn answer(&self, request: u64, choice: Choice) -> bool {
        if !self.is_pending(request) {
            return false;
        }
        let (allow, remember) = choice.response();
        self.respond(allow, remember);
        true
    }

    /// The shell cannot show the question: it is not allowed, and nothing
    /// is saved.
    pub fn cannot_show(&self, request: u64) {
        if self.is_pending(request) {
            self.respond(false, false);
        }
    }

    fn ask(&self, question: Question) {
        let view = self.view.borrow().clone();
        match view {
            Some(view) => view(question),
            None => self.cannot_show(question.request),
        }
    }

    fn is_pending(&self, id: u64) -> bool {
        self.pending.borrow().is(id)
    }

    fn respond(&self, allow: bool, remember: bool) {
        let Some(Answered { id, allow, store }) = self.pending.borrow_mut().answer(allow, remember)
        else {
            return;
        };
        (self.answer)(id, allow);
        if let Some(app) = store {
            (self.save)(app, allow);
        }
    }
}

/// Write a verdict to the PermissionStore; nothing waits for the reply.
fn save_permission(app: String, allow: bool) {
    gio::bus_get(
        gio::BusType::Session,
        gio::Cancellable::NONE,
        move |result| {
            let Ok(conn) = result else {
                return;
            };
            conn.call(
                Some(BUS),
                PATH,
                BUS,
                "SetPermission",
                Some(&set_permission_args(&app, allow)),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
                |_| {},
            );
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup_reply(entries: &[(&str, &[&str])]) -> glib::Variant {
        let table: HashMap<String, Vec<String>> = entries
            .iter()
            .map(|(app, perms)| {
                (
                    (*app).to_owned(),
                    perms.iter().map(|p| (*p).to_owned()).collect(),
                )
            })
            .collect();
        // Lookup returns (a{sas}v): permissions and the entry's data.
        glib::Variant::tuple_from_iter([
            table.to_variant(),
            glib::Variant::from_variant(&0u8.to_variant()),
        ])
    }

    #[test]
    fn buttons_escape_and_close_map_to_gnome_responses() {
        // inhibitShortcutsDialog.js: Allow saves GRANTED, Deny (and its
        // Escape key) saves DENIED; a dialog closed without a button
        // denies just this request.
        assert_eq!(Choice::Allow.response(), (true, true));
        assert_eq!(Choice::Deny.response(), (false, true));
        assert_eq!(Choice::Escape.response(), Choice::Deny.response());
        assert_eq!(Choice::Close.response(), (false, false));
    }

    #[test]
    fn verdicts_are_written_for_the_app_to_gnomes_table() {
        let allow = set_permission_args("org.example.Vm.desktop", true);
        assert_eq!(allow.type_().as_str(), "(sbssas)");
        let (table, create, id, app, perms) = allow
            .get::<(String, bool, String, String, Vec<String>)>()
            .unwrap();
        assert_eq!(
            (table.as_str(), create, id.as_str(), app.as_str()),
            (
                "gnome",
                true,
                "shortcuts-inhibitor",
                "org.example.Vm.desktop"
            )
        );
        assert_eq!(perms, ["GRANTED"]);
        let deny = set_permission_args("org.example.Vm.desktop", false);
        let (.., perms) = deny
            .get::<(String, bool, String, String, Vec<String>)>()
            .unwrap();
        assert_eq!(perms, ["DENIED"]);
        // A written verdict reads back as the same decision.
        assert_eq!(
            stored_decision(
                Some(&lookup_reply(&[("a.desktop", &["GRANTED"])])),
                "a.desktop"
            ),
            Stored::Granted
        );
    }

    #[test]
    fn only_an_exact_stored_grant_skips_the_prompt() {
        let reply = lookup_reply(&[
            ("granted.desktop", &["GRANTED"]),
            ("denied.desktop", &["DENIED", "GRANTED"]),
            ("empty.desktop", &[]),
            ("lower.desktop", &["granted"]),
            ("odd.desktop", &["yes"]),
        ]);
        assert_eq!(
            stored_decision(Some(&reply), "granted.desktop"),
            Stored::Granted
        );
        // The first entry decides.
        assert_eq!(
            stored_decision(Some(&reply), "denied.desktop"),
            Stored::Denied
        );
        for app in [
            "empty.desktop",
            "lower.desktop",
            "odd.desktop",
            "absent.desktop",
        ] {
            assert_eq!(stored_decision(Some(&reply), app), Stored::Ask, "{app}");
        }
        // Another app's grant is not this app's.
        assert_eq!(stored_decision(Some(&reply), "granted"), Stored::Ask);
    }

    #[test]
    fn settings_alone_inhibits_without_a_prompt() {
        // inhibitShortcutsDialog.js APP_ALLOWLIST: Settings captures the
        // chord of a keyboard shortcut.
        assert!(always_allowed("org.gnome.Settings.desktop"));
        for app in [
            "org.gnome.Settings",
            "org.gnome.settings.desktop",
            "org.example.Vm.desktop",
            "",
        ] {
            assert!(!always_allowed(app), "{app:?}");
        }
    }

    #[test]
    fn missing_or_malformed_store_data_asks_and_never_grants() {
        // The call failed (no PermissionStore, timeout, no table yet).
        assert_eq!(stored_decision(None, "a.desktop"), Stored::Ask);
        // Wrong shapes from a broken or hostile store.
        let malformed = [
            ("GRANTED",).to_variant(),
            glib::Variant::tuple_from_iter(std::iter::empty::<glib::Variant>()),
            // Containers glib's map conversion would index blindly.
            (vec!["GRANTED"],).to_variant(),
            (vec![("a.desktop", "GRANTED")],).to_variant(),
            (HashMap::from([(
                "a.desktop".to_owned(),
                vec!["GRANTED".to_owned()],
            )]),)
                .to_variant(),
            (HashMap::from([(
                "a.desktop".to_owned(),
                "GRANTED".to_owned(),
            )]),)
                .to_variant(),
            "GRANTED".to_variant(),
        ];
        for reply in &malformed {
            assert_eq!(
                stored_decision(Some(reply), "a.desktop"),
                Stored::Ask,
                "{reply}"
            );
        }
    }

    #[test]
    fn each_request_is_answered_once_and_superseded_ones_never() {
        let mut pending = Pending::default();
        assert_eq!(pending.answer(true, true), None, "nothing to answer");
        pending.show(1, Some("one.desktop".into()));
        // The compositor moved on to request 2 before 1 was answered:
        // a late PermissionStore verdict for 1 must not answer 2.
        pending.show(2, Some("two.desktop".into()));
        assert!(!pending.is(1));
        assert!(pending.is(2));
        assert_eq!(
            pending.answer(true, true),
            Some(Answered {
                id: 2,
                allow: true,
                store: Some("two.desktop".into()),
            })
        );
        // A second click, Escape or close after the answer is a no-op.
        assert!(!pending.is(2));
        assert_eq!(pending.answer(false, true), None);

        // Requests answered in the order they are shown.
        let mut answered = Vec::new();
        for id in 3..6 {
            pending.show(id, None);
            answered.extend(pending.answer(id % 2 == 0, true).map(|a| a.id));
        }
        assert_eq!(answered, [3, 4, 5]);

        // Dismissal (lock) drops the request without answering it.
        pending.show(6, Some("six.desktop".into()));
        pending.clear();
        assert_eq!(pending.answer(true, true), None);
    }

    #[test]
    fn only_remembered_answers_for_known_apps_are_saved() {
        let mut pending = Pending::default();
        pending.show(1, Some("app.desktop".into()));
        let (allow, remember) = Choice::Close.response();
        assert_eq!(pending.answer(allow, remember).unwrap().store, None);
        // A stored verdict replays without rewriting the store.
        pending.show(2, Some("app.desktop".into()));
        assert_eq!(pending.answer(true, false).unwrap().store, None);
        // Window-backed / unknown apps are never remembered.
        pending.show(3, None);
        let (allow, remember) = Choice::Deny.response();
        let answered = pending.answer(allow, remember).unwrap();
        assert!(!answered.allow);
        assert_eq!(answered.store, None);
        pending.show(4, Some("app.desktop".into()));
        let (allow, remember) = Choice::Escape.response();
        assert_eq!(
            pending.answer(allow, remember),
            Some(Answered {
                id: 4,
                allow: false,
                store: Some("app.desktop".into()),
            })
        );
    }

    /// What the compositor was told, and what the store was asked to save.
    type Log<T> = Rc<RefCell<Vec<T>>>;

    type Fixture = (Rc<ShortcutConsent>, Log<(u64, bool)>, Log<(String, bool)>);

    fn service() -> Fixture {
        let answers = Log::<(u64, bool)>::default();
        let saved = Log::<(String, bool)>::default();
        let (told, written) = (answers.clone(), saved.clone());
        let service = ShortcutConsent::with_save(
            Rc::new(move |id, allow| told.borrow_mut().push((id, allow))),
            Box::new(move |app, allow| written.borrow_mut().push((app, allow))),
        );
        (service, answers, saved)
    }

    /// Run `test` owning a context for the `Lookup` of a known app; it is
    /// never iterated, so no bus is asked.
    fn with_context(test: impl FnOnce()) {
        glib::MainContext::new().with_thread_default(test).unwrap();
    }

    fn question(request: u64, app_id: Option<&str>) -> Question {
        Question {
            request,
            app_id: app_id.map(str::to_owned),
            name: app_id.map(str::to_owned),
        }
    }

    #[test]
    fn a_question_that_cannot_be_shown_is_refused_and_not_saved() {
        with_context(|| {
            let (service, answers, saved) = service();
            // A known app: its Lookup is still pending (no main loop runs).
            service.sync(Some(question(1, Some("app.desktop"))));
            service.cannot_show(1);
            assert_eq!(*answers.borrow(), [(1, false)]);
            assert!(!service.answer(1, Choice::Allow), "already refused");
            // No view hook at all: refused as soon as it has to be asked.
            service.sync(Some(question(2, None)));
            assert_eq!(*answers.borrow(), [(1, false), (2, false)]);
            assert!(saved.borrow().is_empty());
        });
    }

    #[test]
    fn answers_for_a_finished_request_do_nothing() {
        let (service, answers, saved) = service();
        let shown = Log::<u64>::default();
        let view = shown.clone();
        service.on_question(move |q| view.borrow_mut().push(q.request));
        // Unknown apps are asked about without a store lookup.
        service.sync(Some(question(1, None)));
        service.sync(Some(question(2, None)));
        assert_eq!(*shown.borrow(), [1, 2]);
        assert!(!service.answer(1, Choice::Allow), "superseded");
        service.cannot_show(1);
        assert!(answers.borrow().is_empty());
        assert!(service.answer(2, Choice::Allow));
        assert!(!service.answer(2, Choice::Deny), "answered once");
        service.sync(Some(question(3, None)));
        service.dismiss();
        assert!(!service.answer(3, Choice::Allow), "dismissed");
        assert_eq!(*answers.borrow(), [(2, true)]);
        assert!(saved.borrow().is_empty(), "unknown apps are not saved");
    }

    #[test]
    fn a_users_verdict_is_saved_and_a_closed_window_is_not() {
        with_context(|| {
            let (service, answers, saved) = service();
            for (request, choice) in [(1, Choice::Deny), (2, Choice::Escape), (3, Choice::Close)] {
                service.sync(Some(question(request, Some("app.desktop"))));
                assert!(service.answer(request, choice));
            }
            assert_eq!(*answers.borrow(), [(1, false), (2, false), (3, false)]);
            let denied = ("app.desktop".to_owned(), false);
            assert_eq!(*saved.borrow(), [denied.clone(), denied]);
        });
    }
}
