//! The screen request of an allowed session (ADR 0028, step 3), against
//! stand-ins for the ScreenCast portal and `org.gnome.ScreenSaver` on the
//! private bus. They show what the service asks and closes, not what a real
//! portal does with it: `G-ASSIST-CONSENT` does that.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use n0_future::StreamExt;
use tokio::time::timeout;
use zbus::{Message, MessageStream};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use super::*;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";

/// What the stand-in does with a method of the ScreenCast portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// Replies, then sends `Response` with this code.
    Respond(u32),
    /// Replies, and waits for the person for ever.
    Ask,
    /// Never replies.
    Silent,
    /// Replies with a D-Bus error.
    Error,
}

#[derive(Default)]
struct State {
    answers: HashMap<&'static str, Answer>,
    /// The ScreenCast calls: the method and its options, as text.
    calls: Vec<(String, Vec<(String, String)>)>,
    /// What was closed: `request` or `session`.
    closed: Vec<&'static str>,
    caller: String,
    session: String,
    /// Calls not replied to.
    held: Vec<Message>,
}

#[derive(Clone)]
pub(super) struct Portal {
    state: Arc<Mutex<State>>,
    connection: zbus::Connection,
}

fn text(options: &HashMap<String, OwnedVariant>) -> Vec<(String, String)> {
    let mut options: Vec<_> = options
        .iter()
        .map(|(name, value)| (name.clone(), format!("{:?}", **value)))
        .collect();
    options.sort();
    options
}

impl Portal {
    pub(super) async fn start(address: &str) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(PORTAL).await.unwrap();
        let portal = Self {
            state: Arc::default(),
            connection,
        };
        let serving = portal.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                serving.serve(&message).await;
            }
        });
        portal
    }

    async fn serve(&self, message: &Message) {
        let header = message.header();
        if header.message_type() != zbus::message::Type::MethodCall {
            return;
        }
        let member = header.member().unwrap().to_string();
        let interface = header.interface().unwrap().to_string();
        let sender = header.sender().unwrap().to_string();
        if member == "Close" {
            let what = if interface.ends_with("Request") {
                "request"
            } else {
                "session"
            };
            self.state.lock().unwrap().closed.push(what);
            let _ = self.connection.reply(&header, &()).await;
            return;
        }
        assert_eq!(interface, CAST, "{member}");
        let body = message.body();
        let options = match member.as_str() {
            "CreateSession" => body.deserialize::<HashMap<String, OwnedVariant>>().unwrap(),
            "SelectSources" => {
                let (_, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                options
            }
            "Start" => {
                let (_, parent, options): (OwnedObjectPath, String, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                assert_eq!(parent, "");
                options
            }
            other => panic!("the portal was asked to {other}"),
        };
        let token = |name: &str| {
            options
                .get(name)
                .and_then(|value| <&str>::try_from(&**value).ok())
                .unwrap_or_default()
                .to_owned()
        };
        let peer = sender.trim_start_matches(':').replace('.', "_");
        let at = |kind: &str, token: &str| {
            format!("/org/freedesktop/portal/desktop/{kind}/{peer}/{token}")
        };
        let request = at("request", &token("handle_token"));
        let answer = {
            let mut state = self.state.lock().unwrap();
            state.caller = sender.clone();
            if member == "CreateSession" {
                state.session = at("session", &token("session_handle_token"));
            }
            state.calls.push((member.clone(), text(&options)));
            let answer = state.answers.get(member.as_str()).copied();
            let answer = answer.unwrap_or(Answer::Respond(0));
            if answer == Answer::Silent {
                state.held.push(message.clone());
            }
            answer
        };
        let path = zbus::ObjectPath::try_from(request.as_str()).unwrap();
        match answer {
            Answer::Silent => {}
            Answer::Error => {
                let name = "org.freedesktop.portal.Error.Failed";
                let _ = self.connection.reply_error(&header, name, &"no").await;
            }
            Answer::Ask => {
                let _ = self.connection.reply(&header, &path).await;
            }
            Answer::Respond(code) => {
                let _ = self.connection.reply(&header, &path).await;
                let session = self.state.lock().unwrap().session.clone();
                let mut results: HashMap<&str, Variant<'_>> = HashMap::new();
                if member == "CreateSession" {
                    results.insert("session_handle", Variant::from(session.as_str()));
                }
                self.connection
                    .emit_signal(
                        Some(sender.as_str()),
                        request.as_str(),
                        "org.freedesktop.portal.Request",
                        "Response",
                        &(code, results),
                    )
                    .await
                    .unwrap();
            }
        }
    }

    pub(super) fn answer(&self, method: &'static str, answer: Answer) {
        self.state.lock().unwrap().answers.insert(method, answer);
    }

    pub(super) fn methods(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .calls
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    fn closed(&self) -> Vec<&'static str> {
        self.state.lock().unwrap().closed.clone()
    }

    /// Until the `method` call has arrived.
    async fn asked(&self, method: &str) {
        until_true(|| self.methods().iter().any(|m| m == method)).await;
    }

    /// The person's Stop, or a lost backend: the portal closes the session.
    async fn close_session(&self) {
        let (caller, session) = {
            let state = self.state.lock().unwrap();
            (state.caller.clone(), state.session.clone())
        };
        let details: HashMap<&str, Variant<'_>> = HashMap::new();
        self.connection
            .emit_signal(
                Some(caller.as_str()),
                session.as_str(),
                "org.freedesktop.portal.Session",
                "Closed",
                &details,
            )
            .await
            .unwrap();
    }

    /// Whether the connection that asked is still on the bus.
    async fn asker_stays(&self) -> bool {
        let caller = self.state.lock().unwrap().caller.clone();
        let bus = zbus::fdo::DBusProxy::new(&self.connection).await.unwrap();
        bus.name_has_owner(caller.as_str().try_into().unwrap())
            .await
            .unwrap()
    }

    /// Replies, late, to what was not replied to.
    async fn reply_now(&self) {
        let held = std::mem::take(&mut self.state.lock().unwrap().held);
        for message in held {
            let path = zbus::ObjectPath::try_from("/late").unwrap();
            let _ = self.connection.reply(&message.header(), &path).await;
        }
    }
}

/// `org.gnome.ScreenSaver`, as the shell serves it.
pub(super) struct Desk {
    locked: Arc<Mutex<bool>>,
    /// Whether `GetActive` fails.
    broken: Arc<Mutex<bool>>,
    connection: zbus::Connection,
}

const SAVER: &str = "org.gnome.ScreenSaver";

impl Desk {
    pub(super) async fn start(address: &str) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(SAVER).await.unwrap();
        let locked: Arc<Mutex<bool>> = Arc::default();
        let broken: Arc<Mutex<bool>> = Arc::default();
        let (state, fails) = (Arc::clone(&locked), Arc::clone(&broken));
        let replies = connection.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                let header = message.header();
                if header.message_type() == zbus::message::Type::MethodCall {
                    let active = *state.lock().unwrap();
                    if *fails.lock().unwrap() {
                        let name = "org.freedesktop.DBus.Error.Failed";
                        let _ = replies.reply_error(&header, name, &"busy").await;
                    } else {
                        let _ = replies.reply(&header, &active).await;
                    }
                }
            }
        });
        Self {
            locked,
            broken,
            connection,
        }
    }

    async fn lock(&self) {
        *self.locked.lock().unwrap() = true;
        self.connection
            .emit_signal(
                None::<()>,
                "/org/gnome/ScreenSaver",
                SAVER,
                "ActiveChanged",
                &true,
            )
            .await
            .unwrap();
    }

    /// Its state cannot be read any more.
    async fn gone(&self) {
        self.connection.release_name(SAVER).await.unwrap();
    }

    /// It is served again, as after a restart of the shell.
    async fn back(&self) {
        self.connection.request_name(SAVER).await.unwrap();
    }

    /// Whether it answers, without leaving the bus.
    fn answers(&self, answers: bool) {
        *self.broken.lock().unwrap() = !answers;
    }
}

async fn until_true(mut done: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("it happens");
}

/// Until the asking connection has left the bus.
async fn gone(portal: &Portal) {
    timeout(PROMPT, async {
        while portal.asker_stays().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the portal's client leaves");
}

/// A claimed invitation whose pairing has been reported.
async fn hosting(desktop: &Desktop) -> (Client, Session) {
    let mut caller = desktop.client().await;
    let (_, session) = claimed(desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    (caller, session)
}

const ALL: [&str; 3] = ["CreateSession", "SelectSources", "Start"];

/// Allowed, and the portal has been asked for all of it.
async fn granted(desktop: &Desktop) -> (Client, Session) {
    let (caller, session) = hosting(desktop).await;
    caller.allow().await.unwrap();
    desktop.portal.asked("Start").await;
    (caller, session)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_portal_is_not_asked_without_an_allow() {
    let desktop = Desktop::start().await;
    let (caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, Duration::from_millis(500)).await;
    assert_eq!(desktop.portal.methods(), [""; 0]);
    caller.refuse().await.unwrap();
    assert_eq!(desktop.portal.methods(), [""; 0]);

    let desktop = Desktop::answering(Duration::from_secs(1)).await;
    let (mut caller, _session) = hosting(&desktop).await;
    assert_eq!(caller.session_ended().await, why("host", "no-answer"));
    assert!(caller.allow().await.is_err());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desktop.portal.methods(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_asks_for_one_monitor_with_the_cursor_and_nothing_kept() {
    let desktop = Desktop::start().await;
    let (_caller, mut session) = granted(&desktop).await;
    // Granted: the session goes on, and the helper is not told it is viewing.
    lasts(&mut session, Duration::from_millis(500)).await;
    let calls = desktop.portal.state.lock().unwrap().calls.clone();
    let names = |options: &[(String, String)]| -> Vec<String> {
        options.iter().map(|(name, _)| name.clone()).collect()
    };
    assert_eq!(desktop.portal.methods(), ALL);
    assert_eq!(names(&calls[0].1), ["handle_token", "session_handle_token"]);
    let select: Vec<_> = calls[1]
        .1
        .iter()
        .filter(|(name, _)| name != "handle_token")
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        select,
        [
            ("cursor_mode", "U32(2)"),
            ("multiple", "Bool(false)"),
            ("persist_mode", "U32(0)"),
            ("types", "U32(1)"),
        ]
    );
    assert_eq!(names(&calls[2].1), ["handle_token"]);
    assert_eq!(desktop.portal.closed(), [""; 0]);
}

/// The portal's session is closed, and its client leaves the bus.
async fn withdrawn(desktop: &Desktop) {
    gone(&desktop.portal).await;
    assert_eq!(desktop.portal.closed(), ["session"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_ending_closes_the_portal_session() {
    // This side's End, which returns once it is closed.
    let desktop = Desktop::start().await;
    let (caller, _session) = granted(&desktop).await;
    caller.end().await.unwrap();
    assert_eq!(desktop.portal.closed(), ["session"]);
    withdrawn(&desktop).await;

    // The peer's.
    let desktop = Desktop::start().await;
    let (_caller, session) = granted(&desktop).await;
    session.end();
    withdrawn(&desktop).await;

    // The caller leaving the bus.
    let desktop = Desktop::start().await;
    let (caller, _session) = granted(&desktop).await;
    caller.connection.close().await.unwrap();
    withdrawn(&desktop).await;

    // The service stopping.
    let desktop = Desktop::start().await;
    let (_caller, _session) = granted(&desktop).await;
    desktop.served.clone().close().await.unwrap();
    withdrawn(&desktop).await;

    // The session's lifetime; silence and the rest end it the same way.
    let timing = Timing {
        lifetime: Duration::from_secs(2),
        ..Timing::default()
    };
    let desktop = Desktop::timed(vec![loopback()], ANSWER, timing).await;
    let (_caller, _session) = granted(&desktop).await;
    withdrawn(&desktop).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_while_a_call_is_pending_closes_it() {
    for (at, answer) in [
        ("CreateSession", Answer::Ask),
        ("SelectSources", Answer::Ask),
        ("Start", Answer::Ask),
        ("Start", Answer::Silent),
    ] {
        let desktop = Desktop::start().await;
        desktop.portal.answer(at, answer);
        let (caller, _session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        desktop.portal.asked(at).await;
        // So that a reply that is coming has come.
        tokio::time::sleep(Duration::from_millis(200)).await;
        caller.end().await.unwrap();
        gone(&desktop.portal).await;
        assert_eq!(
            desktop.portal.closed(),
            ["request", "session"],
            "{at} {answer:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_reply_leaves_no_grant() {
    let desktop = Desktop::start().await;
    desktop.portal.answer("CreateSession", Answer::Silent);
    let (caller, _session) = hosting(&desktop).await;
    caller.allow().await.unwrap();
    desktop.portal.asked("CreateSession").await;
    caller.end().await.unwrap();
    // The asker is gone, so the portal drops whatever it makes for it.
    gone(&desktop.portal).await;
    desktop.portal.reply_now().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desktop.portal.methods(), ["CreateSession"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_failed_or_closed_portal_ends_the_session() {
    for (at, answer) in [
        ("CreateSession", Answer::Error),
        ("SelectSources", Answer::Respond(2)),
        ("Start", Answer::Respond(1)),
    ] {
        let desktop = Desktop::start().await;
        desktop.portal.answer(at, answer);
        let (mut caller, mut session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        assert_eq!(caller.session_ended().await, why("host", "portal"), "{at}");
        assert_eq!(ended(&mut session).await, BY_PEER);
        gone(&desktop.portal).await;
    }
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = granted(&desktop).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    desktop.portal.close_session().await;
    assert_eq!(caller.session_ended().await, why("host", "portal"));
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_ends_the_session_before_and_after_the_grant() {
    // Before the answer.
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    desktop.saver.lock().await;
    assert_eq!(caller.session_ended().await, why("host", "locked"));
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(desktop.portal.methods(), [""; 0]);

    // While the portal asks, and after it has granted.
    for answer in [Answer::Ask, Answer::Respond(0)] {
        let desktop = Desktop::start().await;
        desktop.portal.answer("Start", answer);
        let (mut caller, mut session) = granted(&desktop).await;
        lasts(&mut session, Duration::from_millis(300)).await;
        desktop.saver.lock().await;
        assert_eq!(caller.session_ended().await, why("host", "locked"));
        gone(&desktop.portal).await;
        assert!(desktop.portal.closed().contains(&"session"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_lock_state_gets_no_screen() {
    let desktop = Desktop::start().await;
    desktop.saver.gone().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    caller.allow().await.unwrap();
    assert_eq!(caller.session_ended().await, why("host", "no-lock-state"));
    assert_eq!(desktop.portal.methods(), [""; 0]);

    // Lost after the grant.
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = granted(&desktop).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    desktop.saver.gone().await;
    assert_eq!(caller.session_ended().await, why("host", "no-lock-state"));
    gone(&desktop.portal).await;
}

/// Locks before the answer, which ends the session with nothing asked.
async fn locks_before_allow(desktop: &Desktop, caller: &mut Client, session: &mut Session) {
    desktop.saver.lock().await;
    assert_eq!(caller.session_ended().await, why("host", "locked"));
    assert_eq!(ended(session).await, BY_PEER);
    assert!(caller.allow().await.is_err());
    assert_eq!(desktop.portal.methods(), [""; 0]);
}

/// Long enough for the lock state to be tried, and not to end the session.
const UNREAD: Duration = Duration::from_millis(500);

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_saver_that_comes_back_is_watched_again() {
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.gone().await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.back().await;
    lasts(&mut session, UNREAD).await;
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_saver_that_appears_after_the_claim_is_watched() {
    let desktop = Desktop::start().await;
    desktop.saver.gone().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.back().await;
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_state_that_could_not_be_read_is_read_again() {
    // The same owner all along, so only trying again finds it.
    let desktop = Desktop::start().await;
    desktop.saver.answers(false);
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.answers(true);
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bus_connection_that_failed_is_made_again() {
    let desktop = Desktop::start().await;
    desktop.bus_fails.store(true, Ordering::SeqCst);
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    assert!(!desktop.bus_fails.load(Ordering::SeqCst), "it was tried");
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}
