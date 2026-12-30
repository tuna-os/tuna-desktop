//! The consent question of Tuna's portals, asked in the shell's own dialog: the standard
//! `org.freedesktop.impl.portal.Access` under two names: `org.tuna.Shell.Access`, where the
//! Accounts portal calls, and the Tuna backend's (`portal_lockdown.rs` takes it, ADR 0034). The
//! desktop's portal routing does not send `Access` there yet.
//!
//! Only the owners of [`CALLERS`], the portal frontend and the Accounts portal, may ask. When one
//! leaves the bus, its questions end. A press of Allow answers 0 and one of Deny 1, which the
//! portal remembers. Every other ending is a D-Bus error, which it doesn't: Escape, the lock screen,
//! everything that keeps the question from being seen, a `Request.Close` of the caller's and the
//! [`DEADLINE`]. Response 2 is never answered. Titles and texts are the caller's. So are the labels
//! of the two buttons, `deny_label` and `grant_label`, which read "Deny Access" and "Grant Access"
//! without them. They change nothing about what a press answers.
//!
//! The caller's `choices` are check boxes, or one of several options. The values shown or picked
//! come back with Allow and Deny. A label or a choice of the wrong type, an id that comes twice, and
//! more or longer text than [`LABEL`], [`TEXT`] and [`ROWS`] let fit end the call with an error,
//! as does a label with nothing to see.
//!
//! The caller's `icon` is a themed icon's name, shown in its symbolic form: never a file or an
//! address, and nothing for any other name. `modal` and `parent_window` change nothing: every
//! question is the shell's own dialog, over the windows. An `icon` or a `modal` of the wrong type
//! ends the call with an error.
//!
//! Allow and Deny count only once the question has been on the screen for [`ARM`], so that a click
//! or an Enter that was meant for something else decides nothing; nor do the choices change before
//! that. An app whose question was
//! escaped isn't asked about again for a while.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gio::prelude::*;

use crate::bus_names::{own_name, watch_name};
use crate::consent::{Choice, OnChoice};

pub const BUS_NAME: &str = "org.tuna.Shell.Access";
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The portal frontend's name.
pub const FRONTEND: &str = "org.freedesktop.portal.Desktop";
/// Whose questions are asked: the portal frontend's and the Accounts portal's.
const CALLERS: [&str; 2] = [FRONTEND, "org.tunaos.portal.Accounts"];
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
/// The longest label of a button or an option, which each have one line.
const LABEL: usize = 20;
/// The longest label of a check box or of the options, which wrap.
const TEXT: usize = 60;
/// Rows of choices: one for each check box, and one for each option and the label over them.
const ROWS: usize = 6;
/// The room of the body that a row takes.
const ROW: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub app_id: String,
    pub title: String,
    pub body: String,
    /// The caller's labels of the two buttons.
    pub deny_label: Option<String>,
    pub grant_label: Option<String>,
    pub choices: Vec<Control>,
    /// The themed, symbolic icon the caller names. The theme may not have it.
    pub icon: Option<String>,
}

/// One of the caller's choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub id: String,
    pub label: String,
    /// Ids and labels, to pick one of. None: a check box.
    pub options: Vec<(String, String)>,
    /// The picked option's id, or `true` or `false`.
    pub value: String,
}

impl Control {
    fn takes(&self, value: &str) -> bool {
        match self.options.is_empty() {
            true => matches!(value, "true" | "false"),
            false => self.options.iter().any(|(id, _)| id == value),
        }
    }
}

/// Whether `text` is all there, and there to see, when shown in at most `length` characters.
fn shows(text: &str, length: usize) -> bool {
    // Spaces, what Unicode says to ignore in showing (Default_Ignorable_Code_Point) and the blank
    // Braille pattern.
    let unseen = |c: char| {
        c.is_whitespace()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}'
                | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
                | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
    };
    // These make a text read as another one.
    let turns =
        |c: char| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    !text.chars().all(unseen) && text.chars().count() <= length && !text.contains(turns)
}

/// Without GTK's mnemonic underscores; two stand for one.
fn without_mnemonic(label: &str) -> String {
    let mut plain = String::new();
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        match c {
            '_' => plain.extend(chars.next()),
            c => plain.push(c),
        }
    }
    plain
}

/// The longest name of an icon, as of a file.
const ICON: usize = 255;

/// The symbolic form of the themed icon `name`, or `None` for what is no name: a path, an address.
fn symbolic_icon(name: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+');
    let is_name =
        !name.is_empty() && name.len() <= ICON && !name.starts_with('.') && name.chars().all(plain);
    is_name.then(|| format!("{}-symbolic", name.trim_end_matches("-symbolic")))
}

/// The `a(ssa(ss)s)` of the `choices` option.
type Offered = Vec<(String, String, Vec<(String, String)>, String)>;

/// `None` when an id comes twice or a label does not fit.
fn controls(offered: Offered) -> Option<Vec<Control>> {
    let mut ids = HashSet::new();
    let mut rows = 0;
    let mut controls = Vec::new();
    for (id, label, options, default) in offered {
        rows += 1 + options.len();
        let mut picks = HashSet::new();
        let fits = rows <= ROWS
            && ids.insert(id.clone())
            && shows(&label, TEXT)
            && options
                .iter()
                .all(|(id, label)| picks.insert(id) && shows(label, LABEL));
        if !fits {
            return None;
        }
        let mut control = Control {
            id,
            label,
            options,
            value: default,
        };
        // A default that is none of them: the box starts unchecked, or the first option picked.
        if !control.takes(&control.value) {
            let first = control.options.first();
            control.value = first.map_or_else(|| "false".into(), |(id, _)| id.clone());
        }
        controls.push(control);
    }
    Some(controls)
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
            deny_label: None,
            grant_label: None,
            choices: Vec::new(),
            icon: None,
        })
    }

    /// A question as a call makes it.
    #[cfg(test)]
    pub(crate) fn parse(app_id: &str, title: &str, options: &glib::Variant) -> Option<Self> {
        let question = Self::new(app_id.into(), title.into(), String::new(), "Body".into());
        question?.with(options)
    }

    /// With what the `options` of the call ask for, or `None` if that is wrong or does not fit.
    fn with(mut self, options: &glib::Variant) -> Option<Self> {
        let options = glib::VariantDict::new(Some(options));
        let label = |key| match options.lookup_value(key, None) {
            None => Some(None),
            Some(label) => {
                let label = without_mnemonic(&label.get::<String>()?);
                shows(&label, LABEL).then_some(Some(label))
            }
        };
        self.deny_label = label("deny_label")?;
        self.grant_label = label("grant_label")?;
        if let Some(icon) = options.lookup_value("icon", None) {
            self.icon = symbolic_icon(&icon.get::<String>()?);
        }
        // The dialog is modal whatever this says, but it has to say it properly.
        if let Some(modal) = options.lookup_value("modal", None) {
            modal.get::<bool>()?;
        }
        if let Some(offered) = options.lookup_value("choices", None) {
            self.choices = controls(offered.get()?)?;
        }
        let rows: usize = self.choices.iter().map(|c| 1 + c.options.len()).sum();
        (self.body.chars().count() + rows * ROW <= BODY).then_some(self)
    }
}

/// A press of one of the two buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub response: u32,
    /// The id and the value of each choice.
    pub choices: Vec<(String, String)>,
}

/// The answer, or `None` for a question that ended without a verdict.
type Reply = Box<dyn FnOnce(Option<Answer>)>;
/// Shows a question, or takes it away.
type Show = Box<dyn Fn(Option<&Question>, OnChoice)>;

struct Waiting {
    id: u64,
    /// Which of [`CALLERS`] asked, if a call did.
    caller: Option<&'static str>,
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
        let answer = response.map(|response| {
            let choices = self.question.choices.into_iter();
            Answer {
                response,
                choices: choices.map(|c| (c.id, c.value)).collect(),
            }
        });
        (self.reply)(answer);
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

    fn armed(&self) -> bool {
        self.there.get().is_some_and(|t| self.now() >= t + ARM)
    }

    /// Changes a choice of the question on the screen, by its number. Like a press of a button, it
    /// counts only once the question has been seen.
    pub fn pick(&self, choice: usize, value: &str) -> bool {
        if !self.armed() || self.pause.borrow().is_some() {
            return false;
        }
        let mut waiting = self.waiting.borrow_mut();
        let control = waiting
            .front_mut()
            .and_then(|w| w.question.choices.get_mut(choice))
            .filter(|control| control.takes(value));
        control
            .map(|control| control.value = value.into())
            .is_some()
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
            caller: None,
            question,
            reply,
            deadline: Some(deadline),
        });
        if count == 0 && self.pause.borrow().is_none() {
            self.present();
        }
        Some(id)
    }

    /// Notes who asked question `id`.
    fn asked_by(&self, id: u64, caller: &'static str) {
        let mut waiting = self.waiting.borrow_mut();
        if let Some(asked) = waiting.iter_mut().find(|w| w.id == id) {
            asked.caller = Some(caller);
        }
    }

    /// Ends the questions of a caller that has left.
    fn left(self: &Rc<Self>, caller: &str) {
        let waiting = self.waiting.borrow();
        let its = waiting.iter().filter(|w| w.caller == Some(caller));
        let ids: Vec<u64> = its.map(|w| w.id).collect();
        drop(waiting);
        // The one on the screen last, so that none of the others comes up in its place.
        for id in ids.into_iter().rev() {
            self.close(id);
        }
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
        if decides && !self.armed() {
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

/// Which of [`CALLERS`] `sender` is: whatever owns its name. A sandboxed app can't own one, and
/// the answer goes to nobody but the one who asked.
async fn may_ask(bus: &gio::DBusConnection, sender: Option<&str>) -> Option<&'static str> {
    let sender = sender?;
    for caller in CALLERS {
        let owner = bus
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                Some(&(caller,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        let owner = owner.ok().and_then(|reply| reply.get::<(String,)>());
        if owner.is_some_and(|(owner,)| owner == sender) {
            return Some(caller);
        }
    }
    None
}

fn question(params: &glib::Variant) -> Option<Question> {
    let text = |i| params.try_child_value(i)?.get::<String>();
    let question = Question::new(text(1)?, text(3)?, text(4)?, text(5)?)?;
    question.with(&params.try_child_value(6)?)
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
    Box::new(move |answer| {
        calls.forget(&key, serial);
        let Some(answer) = answer else {
            let name = "org.freedesktop.DBus.Error.Failed";
            return invocation.return_dbus_error(name, "the question ended without an answer");
        };
        let results = glib::VariantDict::new(None);
        if !answer.choices.is_empty() {
            results.insert("choices", &answer.choices);
        }
        let response = answer.response.to_variant();
        let reply = glib::Variant::tuple_from_iter([response, results.end()]);
        invocation.return_value(Some(&reply));
    })
}

fn turn_away(invocation: gio::DBusMethodInvocation) {
    let name = "org.freedesktop.DBus.Error.AccessDenied";
    invocation.return_dbus_error(name, "only the portals may ask");
}

/// Exports the dialog on `bus`, for the callers `may_ask` lets through.
fn export<F>(access: &Rc<Access>, bus: &gio::DBusConnection, may_ask: F) -> Result<(), glib::Error>
where
    F: AsyncFn(&gio::DBusConnection, Option<&str>) -> Option<&'static str> + 'static,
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
                let caller = may_ask(&bus, sender.as_deref()).await;
                let Some((access, caller)) = weak.upgrade().zip(caller) else {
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
                access.asked_by(id, caller);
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
    for caller in CALLERS {
        let weak = Rc::downgrade(access);
        watch_name(bus, caller, move |running| {
            if let Some(access) = weak.upgrade().filter(|_| !running) {
                access.left(caller);
            }
        });
    }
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
    use tuna_shell_host::lockdown::LOCKDOWN_NAME;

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
            let reply = Box::new(move |r: Option<Answer>| {
                replies.borrow_mut().push((number, r.map(|a| a.response)));
            });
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
                export(&f.access, &server, async |_, _| Some(CALLERS[0])).unwrap();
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

    /// A connection of its own to a private bus.
    fn connect(address: &str) -> gio::DBusConnection {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE).unwrap()
    }

    fn dbus_call(connection: &gio::DBusConnection, method: &str, args: glib::Variant) {
        connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .unwrap();
    }

    fn ask_on(client: &gio::DBusConnection, to: &str, title: &'static str, ends: &Ends) {
        let handle = glib::variant::ObjectPath::try_from(format!("/r/{title}")).unwrap();
        let options = HashMap::<String, glib::Variant>::new();
        let args = (handle, "a.b", "", title, "", "Body", options).to_variant();
        let ends = ends.clone();
        client.call(
            Some(to),
            OBJECT_PATH,
            "org.freedesktop.impl.portal.Access",
            "AccessDialog",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            30_000,
            gio::Cancellable::NONE,
            move |result| {
                let error = result.err().and_then(|e| gio::DBusError::remote_error(&e));
                ends.borrow_mut().push((title, error.map(Into::into)));
            },
        );
    }

    #[test]
    fn both_portals_may_ask_and_one_that_leaves_ends_its_own_questions_only() {
        let bus = crate::programs::test_bus::Bus::new();
        let f = Fixture::new();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let server = connect(&bus.1);
                serve(&f.access, &server);
                let backend = Rc::new(tuna_shell_host::settings::MapBackend::default());
                let _lockdown = crate::portal_lockdown::serve(&server, backend).unwrap();
                let [frontend, accounts, stranger] = [(); 3].map(|()| connect(&bus.1));
                for (client, name) in [(&frontend, CALLERS[0]), (&accounts, CALLERS[1])] {
                    dbus_call(client, "RequestName", (name, 4u32).to_variant());
                }
                let turn = |done: &dyn Fn() -> bool| {
                    let end = Instant::now() + Duration::from_secs(10);
                    while !done() {
                        assert!(Instant::now() < end, "it never happened");
                        context.iteration(false);
                        // The pause's timer is on the default one.
                        f.context.iteration(false);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                };
                let owned = |name: &str| {
                    server
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "NameHasOwner",
                            Some(&(name,).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            5000,
                            gio::Cancellable::NONE,
                        )
                        .is_ok_and(|reply| reply.child_value(0).get() == Some(true))
                };
                turn(&|| owned(BUS_NAME) && owned(LOCKDOWN_NAME));
                let ends = Ends::default();
                ask_on(&stranger, LOCKDOWN_NAME, "stranger", &ends);
                turn(&|| !ends.borrow().is_empty());
                let denied = Some("org.freedesktop.DBus.Error.AccessDenied".to_owned());
                assert_eq!(*ends.borrow(), [("stranger", denied)]);
                ends.borrow_mut().clear();

                let failed = Some("org.freedesktop.DBus.Error.Failed".to_owned());
                // The frontend's is on the screen, the Accounts portal's waits.
                ask_on(&frontend, LOCKDOWN_NAME, "frontend", &ends);
                turn(&|| f.visible().as_deref() == Some("frontend"));
                ask_on(&accounts, BUS_NAME, "accounts", &ends);
                turn(&|| f.access.waiting.borrow().len() == 2);
                dbus_call(&accounts, "ReleaseName", (CALLERS[1],).to_variant());
                turn(&|| !ends.borrow().is_empty());
                assert_eq!(*ends.borrow(), [("accounts", failed.clone())]);
                assert_eq!(f.visible().as_deref(), Some("frontend"));
                ends.borrow_mut().clear();

                // And the other way round: the one on the screen goes, the next one shows.
                dbus_call(&accounts, "RequestName", (CALLERS[1], 4u32).to_variant());
                ask_on(&accounts, LOCKDOWN_NAME, "again", &ends);
                turn(&|| f.access.waiting.borrow().len() == 2);
                dbus_call(&frontend, "ReleaseName", (CALLERS[0],).to_variant());
                turn(&|| f.visible().as_deref() == Some("again"));
                turn(&|| !ends.borrow().is_empty());
                assert_eq!(*ends.borrow(), [("frontend", failed)]);
                f.access.end();
                turn(&|| ends.borrow().len() == 2);
                drop((server, frontend, accounts, stranger));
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

    fn value(v: impl ToVariant) -> glib::Variant {
        v.to_variant()
    }

    type Row = (String, String, Vec<(String, String)>, String);

    fn row(id: &str, label: &str, options: &[&str], default: &str) -> Row {
        let options = options.iter().map(|o| (o.to_string(), o.to_uppercase()));
        (id.into(), label.into(), options.collect(), default.into())
    }

    fn params(options: &[(&str, glib::Variant)]) -> glib::Variant {
        let handle = glib::variant::ObjectPath::try_from("/r/1").unwrap();
        let options: HashMap<String, glib::Variant> = options
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        (handle, "a.b", "", "Question", "", "Body", options).to_variant()
    }

    #[test]
    fn supplied_labels_are_taken_without_their_mnemonics() {
        let plain = question(&params(&[])).unwrap();
        assert_eq!((plain.deny_label, plain.grant_label), (None, None));
        assert!(plain.choices.is_empty());
        let labelled = question(&params(&[
            ("grant_label", value("_Turn __On")),
            ("deny_label", value("N_o")),
        ]))
        .unwrap();
        assert_eq!(labelled.grant_label.as_deref(), Some("Turn _On"));
        assert_eq!(labelled.deny_label.as_deref(), Some("No"));
    }

    #[test]
    fn an_icon_is_a_themed_name_made_symbolic() {
        assert_eq!(question(&params(&[])).unwrap().icon, None);
        let icon = |name: &str| question(&params(&[("icon", value(name))])).unwrap().icon;
        for name in ["camera-web", "camera-web-symbolic"] {
            assert_eq!(icon(name).as_deref(), Some("camera-web-symbolic"));
        }
        // Whether a theme has it is for the card to find out.
        assert_eq!(icon("no-such").as_deref(), Some("no-such-symbolic"));
        for not_a_name in [
            "",
            "/usr/share/pixmaps/a.png",
            "../a",
            "a/b",
            ".hidden",
            "file:///tmp/a.svg",
            "resource:a",
            "two words",
            &"a".repeat(256),
        ] {
            assert_eq!(icon(not_a_name), None, "{not_a_name:?}");
        }
    }

    #[test]
    fn a_question_may_ask_to_be_modal_or_not() {
        for modal in [true, false] {
            assert!(question(&params(&[("modal", value(modal))])).is_some());
        }
    }

    #[test]
    fn a_choice_starts_at_its_default() {
        let rows = vec![
            row("on", "A box", &[], "true"),
            row("off", "Another", &[], ""),
        ];
        let picks = vec![
            row("cam", "Camera", &["front", "back"], "back"),
            row("mic", "Microphone", &["a", "b"], "gone"),
        ];
        for (rows, values) in [(rows, ["true", "false"]), (picks, ["back", "a"])] {
            let asked = question(&params(&[("choices", value(rows))])).unwrap();
            let got: Vec<_> = asked.choices.iter().map(|c| c.value.as_str()).collect();
            assert_eq!(got, values);
        }
    }

    #[test]
    fn a_label_or_choice_that_is_wrong_or_too_much_makes_no_question() {
        let long = "x".repeat(LABEL + 1);
        let longer = "x".repeat(TEXT + 1);
        let rows = |rows: Vec<Row>| ("choices", value(rows));
        let many: Vec<_> = (0..=ROWS)
            .map(|i| row(&i.to_string(), "A", &[], ""))
            .collect();
        let options: Vec<String> = (0..ROWS).map(|i| i.to_string()).collect();
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        for bad in [
            ("grant_label", value(1u32)),
            ("icon", value(1u32)),
            ("icon", value(vec!["a"])),
            ("modal", value("true")),
            ("modal", value(1u32)),
            ("deny_label", value(true)),
            ("grant_label", value("")),
            ("grant_label", value("_")),
            ("deny_label", value("  ")),
            ("deny_label", value("\u{200b}\u{2066}\u{2069}")),
            ("grant_label", value("\u{202e}wollA")),
            ("grant_label", value("\u{2067}wollA")),
            rows(vec![row("a", " ", &[], "")]),
            ("deny_label", value(long.as_str())),
            ("grant_label", value("two\nlines")),
            ("choices", value("none")),
            ("choices", value(vec![("a", "b")])),
            rows(vec![row("a", "A", &[], ""), row("a", "B", &[], "")]),
            rows(vec![row("a", "A", &["x", "x"], "x")]),
            rows(vec![row("a", "", &[], "")]),
            rows(vec![row("a", &longer, &[], "")]),
            rows(vec![row("a", "A", &[&long], "")]),
            rows(many),
            // The caption takes a row too.
            rows(vec![row("a", "A", &options, "")]),
        ] {
            assert!(
                question(&params(std::slice::from_ref(&bad))).is_none(),
                "{bad:?}"
            );
        }
        // Nothing of these is there to see.
        for blank in "\u{34f}\u{61c}\u{115f}\u{1160}\u{180e}\u{2800}\u{3164}\u{fe00}\u{fe0f}\u{ffa0}\u{e0020}".chars() {
            assert!(!shows(&blank.to_string(), LABEL), "{blank:?}");
        }
        for turn in '\u{2066}'..='\u{2069}' {
            assert!(!shows(&format!("{turn}wollA"), LABEL), "{turn:?}");
        }
        // Rows take the room of a long text.
        let body = "x".repeat(BODY);
        let asked = Question::new("a.b".into(), "T".into(), String::new(), body);
        let one = HashMap::from([("choices".to_owned(), value(vec![row("a", "A", &[], "")]))]);
        assert!(asked.unwrap().with(&one.to_variant()).is_none());
    }

    #[test]
    fn the_values_shown_or_picked_come_back_with_allow_and_deny_only() {
        for (choice, answered) in [
            (Choice::Allow, true),
            (Choice::Deny, true),
            (Choice::Escape, false),
        ] {
            let f = Fixture::new();
            let rows = vec![
                row("box", "A box", &[], "false"),
                row("cam", "Camera", &["front", "back"], "front"),
            ];
            let asked = question(&params(&[("choices", value(rows))])).unwrap();
            let got = Log::default();
            let into = got.clone();
            f.access
                .ask(asked, Box::new(move |r| into.borrow_mut().push(r)));
            assert!(!f.access.pick(0, "true"), "not before it has been seen");
            f.read_it();
            assert!(f.access.pick(0, "true"));
            assert!(f.access.pick(1, "back"));
            assert!(!f.access.pick(1, "side"));
            assert!(!f.access.pick(0, "maybe"));
            assert!(!f.access.pick(2, "true"));
            f.choose(choice);
            let values = got.borrow()[0].as_ref().map(|a| a.choices.clone());
            let picked = [("box", "true"), ("cam", "back")];
            let picked = picked.map(|(a, b)| (a.to_owned(), b.to_owned())).to_vec();
            assert_eq!(values, answered.then_some(picked));
        }
    }

    #[test]
    fn a_missing_or_malformed_argument_makes_no_question() {
        assert!(question(&("/a", "a.b", "").to_variant()).is_none());
        let wrong = ("/a", "a.b", "", 1u32, "", "B").to_variant();
        assert!(question(&wrong).is_none());
    }
}
