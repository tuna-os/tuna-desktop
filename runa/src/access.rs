//! The consent question of Tuna's portals, asked in the shell's own dialog: the standard
//! `org.freedesktop.impl.portal.Access` under a name of the shell's, so that nothing about the
//! desktop's portal routing changes.
//!
//! Only the owner of [`CALLER`] may ask. A press of Allow answers 0 and one of Deny 1, which the
//! portal remembers. Every other ending is a D-Bus error, which it doesn't: Escape, the lock screen,
//! everything that keeps the question from being seen, a `Request.Close` of the caller's and the
//! [`DEADLINE`]. Response 2 is never answered. Titles and texts are the caller's; the buttons are
//! always Deny and Allow.
//!
//! Allow and Deny count only once the question has been on the screen for [`ARM`], so that a click
//! or an Enter that was meant for something else decides nothing. An app whose question was
//! escaped isn't asked about again for a while.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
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
/// How long after it arrived a question ends, answered or not.
const DEADLINE: Duration = Duration::from_secs(20);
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

/// The response, or `None` for a question that ended without a verdict.
type Reply = Box<dyn FnOnce(Option<u32>)>;
/// Shows a question, or takes it away.
type Show = Box<dyn Fn(Option<&Question>, OnChoice)>;

struct Waiting {
    id: u64,
    question: Question,
    reply: Reply,
    /// Ends the question [`DEADLINE`] after it arrived.
    deadline: Option<glib::SourceId>,
}

impl Waiting {
    fn over(self, response: Option<u32>) {
        if let Some(deadline) = self.deadline {
            deadline.remove();
        }
        (self.reply)(response);
    }
}

pub struct Access {
    show: Show,
    /// The first is on the screen, unless a pause is on.
    waiting: RefCell<VecDeque<Waiting>>,
    /// The last question's number.
    asked: Cell<u64>,
    /// Nothing is asked until the session is known to be unlocked.
    unlocked: Cell<bool>,
    /// Which question the choices are for.
    shown: Cell<u64>,
    pause: RefCell<Option<glib::SourceId>>,
    /// Since when the question has been on the screen.
    there: Cell<Option<Instant>>,
    /// Apps whose questions were escaped: how often in a row, and until when they are quiet.
    escaped: RefCell<HashMap<String, (u32, Instant)>>,
    /// [`DEADLINE`], which tests shorten.
    deadline: Cell<Duration>,
    /// Time that tests let pass.
    #[cfg(test)]
    later: Cell<Duration>,
}

impl Access {
    pub fn new(show: impl Fn(Option<&Question>, OnChoice) + 'static) -> Rc<Self> {
        Rc::new(Self {
            show: Box::new(show),
            waiting: RefCell::default(),
            asked: Cell::new(0),
            unlocked: Cell::new(false),
            shown: Cell::new(0),
            pause: RefCell::default(),
            there: Cell::new(None),
            escaped: RefCell::default(),
            deadline: Cell::new(DEADLINE),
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

    /// Queues a question and returns its number, or ends it at once.
    pub fn ask(self: &Rc<Self>, question: Question, reply: Reply) -> Option<u64> {
        let count = self.waiting.borrow().len();
        let quiet = self.escaped.borrow().get(&question.app_id).copied();
        let quiet = quiet.is_some_and(|(_, until)| self.now() < until);
        if !self.unlocked.get() || count >= WAITING || quiet {
            reply(None);
            return None;
        }
        let id = self.asked.get() + 1;
        self.asked.set(id);
        let weak = Rc::downgrade(self);
        let deadline = glib::timeout_add_local_once(self.deadline.get(), move || {
            if let Some(me) = weak.upgrade() {
                // This timer has fired: it is not to be removed.
                let mut waiting = me.waiting.borrow_mut();
                if let Some(late) = waiting.iter_mut().find(|w| w.id == id) {
                    late.deadline = None;
                }
                drop(waiting);
                me.close(id);
            }
        });
        self.waiting.borrow_mut().push_back(Waiting {
            id,
            question,
            reply,
            deadline: Some(deadline),
        });
        if count == 0 && self.pause.borrow().is_none() {
            self.present();
        }
        Some(id)
    }

    /// Ends one question without a verdict, on the screen or waiting.
    pub fn close(self: &Rc<Self>, id: u64) {
        let mut waiting = self.waiting.borrow_mut();
        let Some(at) = waiting.iter().position(|w| w.id == id) else {
            return;
        };
        let closed = waiting.remove(at);
        drop(waiting);
        if at == 0 && self.pause.borrow().is_none() {
            self.hide();
            self.pause_then_present();
        }
        if let Some(closed) = closed {
            closed.over(None);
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
        for question in waiting {
            question.over(None);
        }
    }

    fn hide(&self) {
        self.there.set(None);
        self.shown.set(self.shown.get() + 1);
        (self.show)(None, Rc::new(|_| {}));
    }

    fn present(self: &Rc<Self>) {
        let question = self.waiting.borrow().front().map(|w| w.question.clone());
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
        let Some(answered) = self.waiting.borrow_mut().pop_front() else {
            return;
        };
        self.hide();
        let app = answered.question.app_id.clone();
        let mut over = vec![answered];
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
                waiting.drain(..).partition(|w| w.question.app_id == app);
            *waiting = others;
            over.extend(same);
        }
        self.pause_then_present();
        let response = match choice {
            Choice::Allow => Some(ALLOWED),
            Choice::Deny => Some(DENIED),
            Choice::Escape | Choice::Close => None,
        };
        for question in over {
            question.over(response);
        }
    }

    fn pause_then_present(self: &Rc<Self>) {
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
    }
}

/// Whether `sender` is the portal: whatever owns its name. A sandboxed app can't own it, and the
/// answer goes to nobody but the one who asked.
async fn may_ask(bus: &gio::DBusConnection, sender: Option<&str>) -> bool {
    let Some(sender) = sender else {
        return false;
    };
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

/// A call that is open, known from the moment it arrives.
struct Call {
    /// Of the message that made it.
    serial: u32,
    /// The number of its question, once asked.
    id: Option<u64>,
    closed: bool,
}

/// By who made the call and at which handle, so that nobody can take or close another's.
type CallKey = (Option<String>, String);

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<HashMap<CallKey, Call>>>);

impl Calls {
    fn lock(&self) -> MutexGuard<'_, HashMap<CallKey, Call>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn forget(&self, key: &CallKey, serial: u32) {
        let mut calls = self.lock();
        if calls.get(key).is_some_and(|call| call.serial == serial) {
            calls.remove(key);
        }
    }

    /// Records each call and takes its `org.freedesktop.impl.portal.Request.Close` as the messages
    /// arrive, on GDBus's own thread. An object exported by the call's handler would come too late
    /// for a `Close` sent right after the call: GDBus would answer that there is none. `closed`
    /// gets the numbers of the questions to take away.
    fn watch(&self, bus: &gio::DBusConnection, closed: async_channel::Sender<u64>) {
        let calls = self.clone();
        bus.add_filter(move |bus, message, incoming| {
            let pass = Some(message.clone());
            if !incoming || message.message_type() != gio::DBusMessageType::MethodCall {
                return pass;
            }
            let (Some(path), Some(member)) = (message.path(), message.member()) else {
                return pass;
            };
            let interface = message.interface();
            let is = |name: &str| interface.as_deref().is_none_or(|i| i == name);
            let sender = message.sender().map(String::from);
            if path == OBJECT_PATH
                && member == "AccessDialog"
                && is("org.freedesktop.impl.portal.Access")
            {
                // Only what GDBus will hand to the handler, which forgets it.
                let handle = message
                    .body()
                    .filter(|body| body.type_().as_str() == "(osssssa{sv})")
                    .and_then(|body| body.child_value(0).str().map(str::to_owned));
                if let Some(handle) = handle {
                    let call = Call {
                        serial: message.serial(),
                        id: None,
                        closed: false,
                    };
                    calls.lock().entry((sender, handle)).or_insert(call);
                }
                return pass;
            }
            if member != "Close" || !is("org.freedesktop.impl.portal.Request") {
                return pass;
            }
            match calls.lock().get_mut(&(sender, path.into())) {
                Some(call) => {
                    call.closed = true;
                    if let Some(id) = call.id {
                        let _ = closed.try_send(id);
                    }
                }
                None => return pass,
            }
            let reply = message.new_method_reply();
            let _ = bus.send_message(&reply, gio::DBusSendMessageFlags::NONE);
            None
        });
    }
}

/// Answers the call, and forgets it.
fn respond(
    invocation: gio::DBusMethodInvocation,
    calls: Calls,
    key: CallKey,
    serial: u32,
) -> Reply {
    Box::new(move |response| {
        calls.forget(&key, serial);
        let Some(response) = response else {
            let name = "org.freedesktop.DBus.Error.Failed";
            return invocation.return_dbus_error(name, "the question ended without an answer");
        };
        let results = glib::VariantDict::new(None).end();
        let reply = glib::Variant::tuple_from_iter([response.to_variant(), results]);
        invocation.return_value(Some(&reply));
    })
}

fn turn_away(invocation: gio::DBusMethodInvocation) {
    let name = "org.freedesktop.DBus.Error.AccessDenied";
    invocation.return_dbus_error(name, "only Tuna's portal may ask");
}

/// Exports the dialog on `bus`, for the callers `may_ask` lets through.
fn export<F>(access: &Rc<Access>, bus: &gio::DBusConnection, may_ask: F) -> Result<(), glib::Error>
where
    F: AsyncFn(&gio::DBusConnection, Option<&str>) -> bool + 'static,
{
    let may_ask = Rc::new(may_ask);
    let interface = gio::DBusNodeInfo::for_xml(XML)
        .ok()
        .and_then(|node| node.lookup_interface("org.freedesktop.impl.portal.Access"));
    let Some(interface) = interface else {
        return Ok(());
    };
    let calls = Calls::default();
    let open = calls.clone();
    let weak = Rc::downgrade(access);
    bus.register_object(OBJECT_PATH, &interface)
        .method_call(move |bus, sender, _, _, _, params, invocation| {
            let (weak, sender) = (weak.clone(), sender.map(str::to_owned));
            let (calls, may_ask) = (open.clone(), may_ask.clone());
            let serial = invocation.message().serial();
            let handle = params.try_child_value(0);
            let handle = handle.as_ref().and_then(|handle| handle.str());
            let key = (sender.clone(), handle.unwrap_or_default().to_owned());
            glib::spawn_future_local(async move {
                let allowed = may_ask(&bus, sender.as_deref()).await;
                let Some(access) = weak.upgrade().filter(|_| allowed) else {
                    calls.forget(&key, serial);
                    return turn_away(invocation);
                };
                // A second call at an open handle has no record of its own.
                let open = calls
                    .lock()
                    .get(&key)
                    .filter(|c| c.serial == serial)
                    .map(|c| c.closed);
                let reply = respond(invocation, calls.clone(), key.clone(), serial);
                let Some(question) = question(&params).filter(|_| open == Some(false)) else {
                    return reply(None);
                };
                let Some(id) = access.ask(question, reply) else {
                    return;
                };
                let closed = calls.lock().get_mut(&key).map(|call| {
                    call.id = Some(id);
                    call.closed
                });
                // A `Close` that arrived while it was being asked.
                if closed == Some(true) {
                    access.close(id);
                }
            });
        })
        .build()?;
    let (closed, closes) = async_channel::unbounded();
    calls.watch(bus, closed);
    let weak = Rc::downgrade(access);
    glib::spawn_future_local(async move {
        while let Ok(id) = closes.recv().await {
            if let Some(access) = weak.upgrade() {
                access.close(id);
            }
        }
    });
    Ok(())
}

/// Serves `access` on `bus` and takes its name.
pub fn serve(access: &Rc<Access>, bus: &gio::DBusConnection) {
    if let Err(e) = export(access, bus, may_ask) {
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
        replies: Log<(u32, Option<u32>)>,
        context: glib::MainContext,
        _one: Box<dyn std::any::Any>,
    }

    impl Drop for Fixture {
        /// The pause's timer belongs to this thread; no other test may come to run it.
        fn drop(&mut self) {
            self.access.end();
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

        fn ask(&self, number: u32) -> Option<u64> {
            self.ask_for("org.example.App", number)
        }

        fn ask_for(&self, app: &str, number: u32) -> Option<u64> {
            let question = Question::new(
                app.into(),
                format!("Question {number}"),
                String::new(),
                "Body".into(),
            );
            let replies = self.replies.clone();
            let reply = Box::new(move |r| replies.borrow_mut().push((number, r)));
            self.access.ask(question.unwrap(), reply)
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

        /// Runs the main context until `count` questions have ended.
        fn wait_replies(&self, count: usize) {
            let _owner = self.context.acquire().unwrap();
            while self.replies.borrow().len() < count {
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
            (Choice::Allow, Some(ALLOWED)),
            (Choice::Deny, Some(DENIED)),
            (Choice::Escape, None),
            (Choice::Close, None),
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
        assert_eq!(*f.replies.borrow(), [(1, Some(ALLOWED))]);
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
        assert_eq!(*f.replies.borrow(), [(1, Some(ALLOWED))]);
    }

    #[test]
    fn an_escaped_app_is_quiet_for_a_while_and_longer_after_three() {
        let f = Fixture::new();
        f.ask(1);
        f.ask(2);
        f.choose(Choice::Escape);
        assert_eq!(*f.replies.borrow(), [(1, None), (2, None)]);
        f.ask(3);
        assert_eq!(f.replies.borrow().last(), Some(&(3, None)));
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
        assert_eq!(f.replies.borrow().last(), Some(&(7, None)));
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
        assert_eq!(*replies.borrow(), [None]);

        f.ask(1);
        let chosen = f.last().1;
        f.read_it();
        f.access.lock(true);
        f.ask(2);
        chosen(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(1, None), (2, None)]);
        assert!(f.visible().is_none());
    }

    #[test]
    fn the_next_question_waits_and_an_old_choice_does_not_answer_it() {
        let f = Fixture::new();
        for n in 1..=WAITING as u32 + 1 {
            f.ask(n);
        }
        assert_eq!(*f.replies.borrow(), [(5, None)], "the queue is short");
        let (title, first) = f.last();
        assert_eq!(title, "Question 1");
        f.read_it();
        f.choose(Choice::Allow);
        assert!(f.visible().is_none(), "a pause");
        first(Choice::Allow);
        f.wait_for("Question 2");
        f.read_it();
        first(Choice::Allow);
        assert_eq!(*f.replies.borrow(), [(5, None), (1, Some(ALLOWED))]);
        // The portal left.
        f.access.end();
        assert_eq!(f.replies.borrow()[2..], [(2, None), (3, None), (4, None)]);
    }

    #[test]
    fn close_takes_a_shown_question_away_and_the_next_one_shows() {
        let f = Fixture::new();
        let first = f.ask(1).unwrap();
        f.ask(2);
        let chosen = f.last().1;
        f.read_it();
        f.access.close(first);
        assert_eq!(*f.replies.borrow(), [(1, None)]);
        assert!(f.visible().is_none(), "a pause");
        chosen(Choice::Allow);
        f.wait_for("Question 2");
        f.access.close(first);
        assert_eq!(f.replies.borrow().len(), 1);
        // A closed question is no escaped one: the app may ask again.
        f.ask(3);
        assert_eq!(f.replies.borrow().len(), 1);
    }

    #[test]
    fn close_takes_a_queued_question_away_and_leaves_the_shown_one() {
        let f = Fixture::new();
        f.ask(1);
        let second = f.ask(2).unwrap();
        f.ask(3);
        f.access.close(second);
        assert_eq!(*f.replies.borrow(), [(2, None)]);
        assert_eq!(f.visible().as_deref(), Some("Question 1"));
        f.read_it();
        f.choose(Choice::Allow);
        f.wait_for("Question 3");
    }

    #[test]
    fn an_unanswered_question_ends_and_the_next_one_shows() {
        let f = Fixture::new();
        assert_eq!(f.access.deadline.get(), Duration::from_secs(20));
        f.access.deadline.set(Duration::from_millis(50));
        f.ask(1);
        let chosen = f.last().1;
        f.access.deadline.set(DEADLINE);
        f.ask(2);
        f.read_it();
        f.wait_replies(1);
        assert_eq!(*f.replies.borrow(), [(1, None)]);
        chosen(Choice::Allow);
        f.wait_for("Question 2");
        assert_eq!(f.replies.borrow().len(), 1);
    }

    #[test]
    fn the_time_in_the_queue_counts_towards_the_deadline() {
        let f = Fixture::new();
        f.access.deadline.set(Duration::from_millis(50));
        f.ask(1);
        f.ask(2);
        f.wait_replies(2);
        assert_eq!(*f.replies.borrow(), [(1, None), (2, None)]);
        assert!(f.visible().is_none());
        let shown: Vec<_> = f
            .shown
            .borrow()
            .iter()
            .flatten()
            .map(|s| s.0.clone())
            .collect();
        assert_eq!(shown, ["Question 1"], "the second ended in the queue");
    }

    /// Two ends of one D-Bus connection, without a bus.
    fn peers() -> (gio::DBusConnection, gio::DBusConnection) {
        fn end(
            socket: std::os::unix::net::UnixStream,
            guid: Option<&str>,
            flags: gio::DBusConnectionFlags,
        ) -> gio::DBusConnection {
            let socket = gio::Socket::from_fd(socket.into()).unwrap();
            let stream = socket.connection_factory_create_connection();
            gio::DBusConnection::new_sync(&stream, guid, flags, None, gio::Cancellable::NONE)
                .unwrap()
        }
        let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = std::thread::spawn(move || {
            end(
                client,
                None,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            )
        });
        let guid = gio::dbus_generate_guid();
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_SERVER;
        let server = end(server, Some(&guid), flags);
        (server, client.join().unwrap())
    }

    type Ends = Log<(&'static str, Option<String>)>;

    /// Calls without waiting; how the call ended goes to `ends`, under `name`.
    fn call(
        client: &gio::DBusConnection,
        name: &'static str,
        path: &str,
        method: (&str, &str),
        args: Option<glib::Variant>,
        ends: &Ends,
    ) {
        let ends = ends.clone();
        client.call(
            None,
            path,
            method.0,
            method.1,
            args.as_ref(),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
            move |result| {
                let error = result.err().and_then(|e| gio::DBusError::remote_error(&e));
                ends.borrow_mut().push((name, error.map(Into::into)));
            },
        );
    }

    fn call_dialog(client: &gio::DBusConnection, handle: &str, ends: &Ends) {
        let handle = glib::variant::ObjectPath::try_from(handle).unwrap();
        let options = std::collections::HashMap::<String, glib::Variant>::new();
        let args = (handle, "a.b", "", "Question", "", "Body", options).to_variant();
        let method = ("org.freedesktop.impl.portal.Access", "AccessDialog");
        call(client, "dialog", OBJECT_PATH, method, Some(args), ends);
    }

    fn call_close(client: &gio::DBusConnection, handle: &str, ends: &Ends) {
        let method = ("org.freedesktop.impl.portal.Request", "Close");
        call(client, "close", handle, method, None, ends);
    }

    /// Both messages have arrived before the main context gets to see either.
    #[test]
    fn a_close_sent_right_after_the_call_is_not_lost() {
        let f = Fixture::new();
        // A context of the test's own: what serves the connection must end on this thread.
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (server, client) = peers();
                export(&f.access, &server, async |_, _| true).unwrap();
                let ends = Ends::default();
                let wait = |count| {
                    while ends.borrow().len() < count {
                        context.iteration(true);
                    }
                };
                for n in 0..3 {
                    let handle = format!("/r/{n}");
                    call_dialog(&client, &handle, &ends);
                    call_close(&client, &handle, &ends);
                    std::thread::sleep(Duration::from_millis(200));
                    wait(2);
                    ends.borrow_mut().sort();
                    let failed = Some("org.freedesktop.DBus.Error.Failed".to_owned());
                    assert_eq!(*ends.borrow(), [("close", None), ("dialog", failed)]);
                    assert!(f.shown.borrow().iter().all(Option::is_none), "never shown");
                    ends.borrow_mut().clear();
                    // Nothing is left of the handle.
                    call_close(&client, &handle, &ends);
                    wait(1);
                    assert!(ends.borrow()[0].1.is_some());
                    ends.borrow_mut().clear();
                }
                drop((server, client));
                while context.iteration(false) {}
            })
            .unwrap();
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

    #[test]
    fn a_missing_or_malformed_argument_makes_no_question() {
        assert!(question(&("/a", "a.b", "").to_variant()).is_none());
        let wrong = ("/a", "a.b", "", 1u32, "", "B").to_variant();
        assert!(question(&wrong).is_none());
    }
}
