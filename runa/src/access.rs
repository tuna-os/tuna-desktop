//! The consent question of Tuna's portals, asked in the shell's own dialog: the standard
//! `org.freedesktop.impl.portal.Access` under a name of the shell's, so that nothing about the
//! desktop's portal routing changes.
//!
//! Only the owner of [`CALLER`] may ask. Allow answers 0 and Deny 1, which the portal remembers.
//! Escape, the lock screen and everything that keeps the question from being seen answer 2, which
//! it doesn't. Titles and texts are the caller's; the buttons are always Deny and Allow.
//!
//! Allow and Deny count only once the question has been on the screen for [`ARM`], so that a click
//! or an Enter that was meant for something else decides nothing. An app whose question was
//! escaped isn't asked about again for a while.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;

use crate::bus_names::{own_name, watch_name};
use crate::consent::{Choice, OnChoice};

pub const BUS_NAME: &str = "org.tuna.Shell.Access";
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// Whose questions are asked.
pub const CALLER: &str = "org.tunaos.portal.Accounts";
const XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.Access">
  <method name="AccessDialog">
    <arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sv}" direction="in"/>
    <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
  </method>
</interface></node>"#;

pub const ALLOWED: u32 = 0;
pub const DENIED: u32 = 1;
pub const ENDED: u32 = 2;

/// Questions that wait, the one on the screen included.
const WAITING: usize = 4;
/// After an answer, before the next question shows, whether it waited already or comes later.
const BETWEEN: Duration = Duration::from_millis(600);
/// How long a question is on the screen before Allow and Deny count.
const ARM: Duration = Duration::from_secs(1);
/// No question for an app for this long after one of its questions was escaped.
const QUIET: Duration = Duration::from_secs(10);
/// And for this long after [`ESCAPES`] in a row.
const LONG_QUIET: Duration = Duration::from_secs(10 * 60);
const ESCAPES: u32 = 3;
/// What fits on the screen; a longer text is not cut but refused. The portal's titles hold an app
/// id of up to 255 characters.
const TITLE: usize = 360;
const BODY: usize = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub app_id: String,
    pub title: String,
    pub body: String,
}

impl Question {
    fn new(app_id: String, title: String, subtitle: String, body: String) -> Option<Self> {
        let body = match subtitle.is_empty() {
            true => body,
            false => format!("{subtitle}\n\n{body}"),
        };
        let fits = app_id.len() <= 255
            && !title.is_empty()
            && title.chars().count() <= TITLE
            && body.chars().count() <= BODY;
        fits.then_some(Self {
            app_id,
            title,
            body,
        })
    }
}

type Reply = Box<dyn FnOnce(u32)>;
/// Shows a question, or takes it away.
type Show = Box<dyn Fn(Option<&Question>, OnChoice)>;

pub struct Access {
    show: Show,
    waiting: RefCell<VecDeque<(Question, Reply)>>,
    /// Nothing is asked until the session is known to be unlocked.
    unlocked: Cell<bool>,
    /// Which question the choices are for.
    shown: Cell<u64>,
    pause: RefCell<Option<glib::SourceId>>,
    /// Since when the question has been on the screen.
    there: Cell<Option<Instant>>,
    /// Apps whose questions were escaped: how often in a row, and until when they are quiet.
    escaped: RefCell<HashMap<String, (u32, Instant)>>,
    /// Time that tests let pass.
    #[cfg(test)]
    later: Cell<Duration>,
}

impl Access {
    pub fn new(show: impl Fn(Option<&Question>, OnChoice) + 'static) -> Rc<Self> {
        Rc::new(Self {
            show: Box::new(show),
            waiting: RefCell::default(),
            unlocked: Cell::new(false),
            shown: Cell::new(0),
            pause: RefCell::default(),
            there: Cell::new(None),
            escaped: RefCell::default(),
            #[cfg(test)]
            later: Cell::default(),
        })
    }

    fn now(&self) -> Instant {
        let now = Instant::now();
        #[cfg(test)]
        let now = now + self.later.get();
        now
    }

    /// Whether the question is what the person sees: nothing is in front of it.
    pub fn on_screen(&self, there: bool) {
        let since = self.there.get().unwrap_or_else(|| self.now());
        self.there.set(there.then_some(since));
    }

    pub fn ask(self: &Rc<Self>, question: Question, reply: Reply) {
        let count = self.waiting.borrow().len();
        let quiet = self.escaped.borrow().get(&question.app_id).copied();
        let quiet = quiet.is_some_and(|(_, until)| self.now() < until);
        if !self.unlocked.get() || count >= WAITING || quiet {
            return reply(ENDED);
        }
        self.waiting.borrow_mut().push_back((question, reply));
        if count == 0 && self.pause.borrow().is_none() {
            self.present();
        }
    }

    pub fn lock(self: &Rc<Self>, locked: bool) {
        self.unlocked.set(!locked);
        if locked {
            self.end();
        }
    }

    /// Every question is over without a verdict.
    pub fn end(self: &Rc<Self>) {
        if let Some(pause) = self.pause.take() {
            pause.remove();
        }
        let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
        if waiting.is_empty() {
            return;
        }
        self.hide();
        for (_, reply) in waiting {
            reply(ENDED);
        }
    }

    fn hide(&self) {
        self.there.set(None);
        self.shown.set(self.shown.get() + 1);
        (self.show)(None, Rc::new(|_| {}));
    }

    fn present(self: &Rc<Self>) {
        let question = self.waiting.borrow().front().map(|(q, _)| q.clone());
        let Some(question) = question else {
            return;
        };
        let serial = self.shown.get() + 1;
        self.shown.set(serial);
        self.there.set(None);
        let weak = Rc::downgrade(self);
        let chosen: OnChoice = Rc::new(move |choice| {
            if let Some(me) = weak.upgrade() {
                me.answer(serial, choice);
            }
        });
        (self.show)(Some(&question), chosen);
    }

    fn answer(self: &Rc<Self>, serial: u64, choice: Choice) {
        if serial != self.shown.get() {
            return;
        }
        let decides = matches!(choice, Choice::Allow | Choice::Deny);
        let armed = self.there.get().is_some_and(|t| self.now() >= t + ARM);
        if decides && !armed {
            return;
        }
        let Some((question, reply)) = self.waiting.borrow_mut().pop_front() else {
            return;
        };
        self.hide();
        let app = question.app_id;
        let mut over = vec![reply];
        if decides {
            self.escaped.borrow_mut().remove(&app);
        } else {
            let now = self.now();
            let mut escaped = self.escaped.borrow_mut();
            let (count, until) = escaped.entry(app.clone()).or_insert((0, now));
            *count += 1;
            *until = now + if *count >= ESCAPES { LONG_QUIET } else { QUIET };
            // What else the app has waiting goes the same way.
            let mut waiting = self.waiting.borrow_mut();
            let (same, others): (VecDeque<_>, VecDeque<_>) =
                waiting.drain(..).partition(|(q, _)| q.app_id == app);
            *waiting = others;
            over.extend(same.into_iter().map(|(_, reply)| reply));
        }
        let weak = Rc::downgrade(self);
        let pause = glib::timeout_add_local_once(BETWEEN, move || {
            if let Some(me) = weak.upgrade() {
                me.pause.take();
                me.present();
            }
        });
        if let Some(old) = self.pause.replace(Some(pause)) {
            old.remove();
        }
        let response = match choice {
            Choice::Allow => ALLOWED,
            Choice::Deny => DENIED,
            Choice::Escape | Choice::Close => ENDED,
        };
        for reply in over {
            reply(response);
        }
    }
}

/// Whether `sender` is the portal: whatever owns its name. A sandboxed app can't own it, and the
/// answer goes to nobody but the one who asked.
async fn may_ask(bus: &gio::DBusConnection, sender: &str) -> bool {
    let owner = bus
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(CALLER,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    owner
        .ok()
        .and_then(|reply| reply.get::<(String,)>())
        .is_some_and(|(owner,)| owner == sender)
}

fn question(params: &glib::Variant) -> Option<Question> {
    let text = |i| params.try_child_value(i)?.get::<String>();
    Question::new(text(1)?, text(3)?, text(4)?, text(5)?)
}

fn respond(invocation: gio::DBusMethodInvocation) -> Reply {
    Box::new(move |response| {
        let results = glib::VariantDict::new(None).end();
        let reply = glib::Variant::tuple_from_iter([response.to_variant(), results]);
        invocation.return_value(Some(&reply));
    })
}

/// Serves `access` on `bus` and takes its name.
pub fn serve(access: &Rc<Access>, bus: &gio::DBusConnection) {
    let interface = gio::DBusNodeInfo::for_xml(XML)
        .ok()
        .and_then(|node| node.lookup_interface("org.freedesktop.impl.portal.Access"));
    let Some(interface) = interface else {
        return;
    };
    let weak = Rc::downgrade(access);
    let registered = bus
        .register_object(OBJECT_PATH, &interface)
        .method_call(move |bus, sender, _, _, _, params, invocation| {
            let (weak, sender) = (weak.clone(), sender.map(str::to_owned));
            glib::spawn_future_local(async move {
                let allowed = match &sender {
                    Some(sender) => may_ask(&bus, sender).await,
                    None => false,
                };
                let Some(access) = weak.upgrade().filter(|_| allowed) else {
                    let error = "only Tuna's portal may ask";
                    let name = "org.freedesktop.DBus.Error.AccessDenied";
                    return invocation.return_dbus_error(name, error);
                };
                match question(&params) {
                    Some(question) => access.ask(question, respond(invocation)),
                    None => respond(invocation)(ENDED),
                }
            });
        })
        .build();
    if let Err(e) = registered {
        eprintln!("runa-tuna: the portals' dialog: {e}");
        return;
    }
    // Nobody waits for the answers of a portal that is gone.
    let weak = Rc::downgrade(access);
    watch_name(bus, CALLER, move |running| {
        if let Some(access) = weak.upgrade().filter(|_| !running) {
            access.end();
        }
    });
    own_name(
        bus,
        BUS_NAME,
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        || {},
        || eprintln!("runa-tuna: {BUS_NAME} is not ours; portals ask with another dialog"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    type Log<T> = Rc<RefCell<Vec<T>>>;

    struct Fixture {
        access: Rc<Access>,
        shown: Log<Option<(String, OnChoice)>>,
        replies: Log<(u32, u32)>,
        context: glib::MainContext,
        _one: Box<dyn std::any::Any>,
    }

    impl Drop for Fixture {
        /// The pause's timer belongs to this thread; no other test may come to run it.
        fn drop(&mut self) {
            self.access.end();
            if let Some(pause) = self.access.pause.take() {
                pause.remove();
            }
        }
    }

    impl Fixture {
        fn new() -> Self {
            // The pause after an answer is a timer of the main context.
            let one = Box::new(crate::test_dispatch_guard());
            let shown = Log::<Option<(String, OnChoice)>>::default();
            let view = shown.clone();
            let access = Access::new(move |question, chosen| {
                let question = question.map(|q| (q.title.clone(), chosen));
                view.borrow_mut().push(question);
            });
            access.lock(false);
            Self {
                access,
                shown,
                replies: Log::default(),
                context: glib::MainContext::default(),
                _one: one,
            }
        }

        fn ask(&self, number: u32) {
            self.ask_for("org.example.App", number);
        }

        fn ask_for(&self, app: &str, number: u32) {
            let question = Question::new(
                app.into(),
                format!("Question {number}"),
                String::new(),
                "Body".into(),
            );
            let replies = self.replies.clone();
            let reply = Box::new(move |r| replies.borrow_mut().push((number, r)));
            self.access.ask(question.unwrap(), reply);
        }

        fn last(&self) -> (String, OnChoice) {
            self.shown.borrow().last().cloned().flatten().unwrap()
        }

        fn visible(&self) -> Option<String> {
            let shown = self.shown.borrow();
            shown.last().cloned().flatten().map(|s| s.0)
        }

        fn pass(&self, time: Duration) {
            self.access.later.set(self.access.later.get() + time);
        }

        /// The question has been looked at for long enough.
        fn read_it(&self) {
            self.access.on_screen(true);
            self.pass(ARM);
        }

        fn wait_for(&self, title: &str) {
            let _owner = self.context.acquire().unwrap();
            while self.visible().as_deref() != Some(title) {
                self.context.iteration(true);
            }
        }

        fn choose(&self, choice: Choice) {
            let _owner = self.context.acquire().unwrap();
            (self.last().1)(choice);
        }
    }

    #[test]
    fn only_allow_allows_and_only_deny_is_remembered() {
        for (choice, response) in [
            (Choice::Allow, ALLOWED),
            (Choice::Deny, DENIED),
            (Choice::Escape, ENDED),
            (Choice::Close, ENDED),
        ] {
            let f = Fixture::new();
            f.ask(1);
            let chosen = f.last().1;
            f.read_it();
            f.choose(choice);
            chosen(Choice::Allow);
            assert_eq!(*f.replies.borrow(), [(1, response)]);
            assert!(f.visible().is_none());
        }
    }

    #[test]
    fn nothing_is_decided_until_the_question_has_been_seen() {
        let f = Fixture::new();
        f.ask(1);
        f.choose(Choice::Allow);
        f.choose(Choice::Deny);
        // Time that passes while something else is in front doesn't count.
        f.pass(ARM * 2);
        f.choose(Choice::Allow);
        f.access.on_screen(true);
        f.pass(ARM / 2);
        f.access.on_screen(false);
        f.pass(ARM);
        f.access.on_screen(true);
        f.choose(Choice::Allow);
        assert!(f.replies.borrow().is_empty());
        assert_eq!(f.visible().as_deref(), Some("Question 1"));
        f.pass(ARM);
        f.access.on_screen(true);
        f.choose(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(1, ALLOWED)]);
    }

    #[test]
    fn a_question_that_comes_after_an_answer_waits_too() {
        let f = Fixture::new();
        f.ask(1);
        f.read_it();
        f.choose(Choice::Allow);
        f.ask(2);
        assert!(f.visible().is_none(), "a double click finds nothing");
        f.wait_for("Question 2");
        // And the new one is armed anew.
        f.choose(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(1, ALLOWED)]);
    }

    #[test]
    fn an_escaped_app_is_quiet_for_a_while_and_longer_after_three() {
        let f = Fixture::new();
        f.ask(1);
        f.ask(2);
        f.choose(Choice::Escape);
        assert_eq!(*f.replies.borrow(), [(1, ENDED), (2, ENDED)]);
        f.ask(3);
        assert_eq!(f.replies.borrow().last(), Some(&(3, ENDED)));
        f.ask_for("org.example.Other", 4);
        f.wait_for("Question 4");
        f.read_it();
        f.choose(Choice::Deny);
        for n in [5, 6] {
            f.pass(QUIET);
            f.ask(n);
            f.wait_for(&format!("Question {n}"));
            f.choose(Choice::Escape);
        }
        f.pass(QUIET);
        f.ask(7);
        assert_eq!(f.replies.borrow().last(), Some(&(7, ENDED)));
        f.pass(LONG_QUIET);
        f.ask(8);
        f.wait_for("Question 8");
    }

    #[test]
    fn nothing_is_asked_while_locked_or_before_the_lock_is_known() {
        let f = Fixture::new();
        let unknown = Access::new(|q, _| assert!(q.is_none()));
        let replies = Log::default();
        let into = replies.clone();
        let question = Question::new("a.b".into(), "T".into(), String::new(), String::new());
        unknown.ask(
            question.unwrap(),
            Box::new(move |r| into.borrow_mut().push(r)),
        );
        assert_eq!(*replies.borrow(), [ENDED]);

        f.ask(1);
        let chosen = f.last().1;
        f.read_it();
        f.access.lock(true);
        f.ask(2);
        chosen(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(1, ENDED), (2, ENDED)]);
        assert!(f.visible().is_none());
    }

    #[test]
    fn the_next_question_waits_and_an_old_choice_does_not_answer_it() {
        let f = Fixture::new();
        for n in 1..=WAITING as u32 + 1 {
            f.ask(n);
        }
        assert_eq!(*f.replies.borrow(), [(5, ENDED)], "the queue is short");
        let (title, first) = f.last();
        assert_eq!(title, "Question 1");
        f.read_it();
        f.choose(Choice::Allow);
        assert!(f.visible().is_none(), "a pause");
        first(Choice::Allow);
        f.wait_for("Question 2");
        f.read_it();
        first(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(5, ENDED), (1, ALLOWED)]);
        f.access.end();
        assert_eq!(f.replies.borrow().len(), 5);
    }

    #[test]
    fn the_portals_titles_fit_with_the_longest_app_id() {
        let app = format!("a.{}", "b".repeat(253));
        assert_eq!(app.len(), 255);
        for title in [
            format!("Allow {app} to access your account?"),
            format!("Allow {app} to publish a key in your identity?"),
        ] {
            assert!(Question::new(app.clone(), title, String::new(), "B".into()).is_some());
        }
        let long = format!("{app}b");
        assert!(Question::new(long, "T".into(), String::new(), "B".into()).is_none());
    }

    #[test]
    fn a_text_that_would_not_fit_is_refused_and_a_subtitle_is_kept() {
        let ask = |title: &str, sub: &str, body: &str| {
            Question::new("a.b".into(), title.into(), sub.into(), body.into())
        };
        assert_eq!(ask("T", "S", "B").unwrap().body, "S\n\nB");
        assert!(ask("", "", "B").is_none());
        assert!(ask(&"x".repeat(TITLE + 1), "", "B").is_none());
        assert!(ask("T", "", &"x".repeat(BODY + 1)).is_none());
    }
}
