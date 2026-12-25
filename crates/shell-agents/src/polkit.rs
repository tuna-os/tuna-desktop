//! GNOME Shell's polkit authentication agent (components/polkitAgent.js):
//! when an app asks for administrator rights, polkit asks the session's
//! agent, and the agent shows GNOME's "Authentication Required" dialog.
//! Without an agent every such request fails. This is its service part
//! (ADR 0024); the shell draws the dialog behind [`Surface`].
//!
//! The agent registers itself with org.freedesktop.PolicyKit1.Authority
//! on the system bus for this session, answers BeginAuthentication with
//! the dialog, and checks the password through polkit's own helper
//! ([`crate::polkit_helper`]).
//!
//! The agent follows the session lock. While the session is locked only a
//! parent's approval of more screen time is asked for, on the lock screen,
//! as polkitAgent.js `_onInitiate` does, and answering it unlocks nothing.
//! Every other request waits, unanswered and unseen, for the unlock
//! ([`crate::polkit_requests`]).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::*;

use crate::account::{account, display_name};
use crate::polkit_helper::{
    prompt_hint, restart_at_once, Endpoints, HelperSession, SessionEvent, StartError,
};
pub use crate::polkit_requests::Place;
use crate::polkit_requests::{Asked, Begun, LockChange, Requests};
use crate::Secret;

pub const AGENT_PATH: &str = "/org/tuna/PolkitAgent";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";
/// GNOME's failure line (polkitAgent.js).
const FAILED: &str = "Sorry, that didn’t work. Please try again.";

const XML: &str = r#"<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg type="s" name="action_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="a{ss}" name="details" direction="in"/>
      <arg type="s" name="cookie" direction="in"/>
      <arg type="a(sa{sv})" name="identities" direction="in"/>
    </method>
    <method name="CancelAuthentication">
      <arg type="s" name="cookie" direction="in"/>
    </method>
  </interface>
</node>"#;

/// What a dialog says about one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// What answers carry: one that is over does nothing.
    pub request: u64,
    pub message: String,
    /// Who is to authenticate.
    pub user: String,
    /// That is the administrator account, root.
    pub root: bool,
}

/// Where requests are shown: the dialog in the shell, a recording stand-in
/// in tests. No call may answer back into the [`Agent`] before it returns.
/// None carries what was typed.
pub trait Surface {
    /// A new request: no error or information, an empty field to type in.
    fn show(&self, view: &View);
    /// Put the dialog where the session can see it.
    fn present(&self, place: Place);
    /// Give the password field the focus; `lock_screen`: it is shown there.
    fn focus(&self, lock_screen: bool);
    /// The session is locked: nothing of the dialog stays over the session.
    fn hide_overlay(&self);
    /// Take the dialog off the lock screen.
    fn leave_lock_screen(&self);
    /// The request is over: the dialog goes from wherever it is.
    fn close(&self);
    /// Forget what was typed.
    fn clear(&self);
    /// Empty the field and let it be typed in.
    fn reopen(&self);
    /// The field's placeholder: what PAM asks for.
    fn set_hint(&self, hint: &str);
    /// The helper started: Authenticate follows what is typed.
    fn ready(&self);
    /// There is no helper to answer: Authenticate starts one again.
    fn retry(&self);
    /// The answer is being checked: nothing can be typed or sent.
    fn checking(&self);
    fn set_error(&self, error: Option<&str>);
    fn set_info(&self, info: Option<&str>);
}

/// Which identity to authenticate as, as GNOME picks it: the session's
/// user when polkit offers it, else root, else the first offered.
/// `identities` are the unix-user uids polkit offered.
pub fn pick_identity(identities: &[u32], own_uid: u32) -> Option<u32> {
    if identities.contains(&own_uid) {
        Some(own_uid)
    } else if identities.contains(&0) {
        Some(0)
    } else {
        identities.first().copied()
    }
}

/// (login name, display name) for `uid`.
fn user_names(uid: u32) -> Option<(String, String)> {
    let (login, gecos) = account(uid)?;
    let display = display_name(&gecos, &login);
    Some((login, display))
}

/// What it takes to ask for one authentication and answer polkit.
struct Request {
    number: u64,
    message: String,
    uid: u32,
    /// The login and display names of `uid`.
    login: String,
    display: String,
    invocation: gio::DBusMethodInvocation,
}

impl Request {
    fn cancelled(self) {
        self.invocation.return_dbus_error(
            "org.freedesktop.PolicyKit1.Error.Cancelled",
            "The user cancelled the authentication",
        );
    }
}

/// The shell's polkit agent.
pub struct Agent {
    surface: Rc<dyn Surface>,
    /// Where the helper is; `None`: the system's, looked up per session.
    endpoints: Option<Endpoints>,
    requests: RefCell<Requests<Request>>,
    /// The number of the last request made.
    last: Cell<u64>,
    /// The shown request's conversation with the helper.
    session: RefCell<Option<HelperSession>>,
    /// That session has the user's answer.
    answered: Cell<bool>,
    /// The helper is waiting for the password.
    awaiting: Cell<bool>,
    /// The dialog shows an error.
    error_shown: Cell<bool>,
}

impl Agent {
    pub fn new(surface: Rc<dyn Surface>) -> Rc<Self> {
        Self::with_endpoints(surface, None)
    }

    fn with_endpoints(surface: Rc<dyn Surface>, endpoints: Option<Endpoints>) -> Rc<Self> {
        Rc::new(Self {
            surface,
            endpoints,
            requests: RefCell::new(Requests::new()),
            last: Cell::new(0),
            session: RefCell::new(None),
            answered: Cell::new(false),
            awaiting: Cell::new(false),
            error_shown: Cell::new(false),
        })
    }

    /// polkit's BeginAuthentication.
    fn begin(
        self: &Rc<Self>,
        action_id: &str,
        message: &str,
        cookie: &str,
        identities: &[u32],
        invocation: gio::DBusMethodInvocation,
    ) {
        let own = rustix::process::getuid().as_raw();
        let Some(uid) = pick_identity(identities, own) else {
            invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Failed", "no identity");
            return;
        };
        let Some((login, display)) = user_names(uid) else {
            invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Failed", "unknown user");
            return;
        };
        self.last.set(self.last.get() + 1);
        let begun = self.requests.borrow_mut().begin(Asked {
            action_id: action_id.to_owned(),
            cookie: cookie.to_owned(),
            request: Request {
                number: self.last.get(),
                message: message.to_owned(),
                uid,
                login,
                display,
                invocation,
            },
        });
        match begun {
            Begun::Show => self.show(),
            Begun::Deferred => {
                eprintln!("tuna-shell-gtk: polkit request waits for the unlock");
            }
            Begun::Busy(request) => request.invocation.return_dbus_error(
                "org.freedesktop.PolicyKit1.Error.Failed",
                "an authentication is already in progress",
            ),
        }
    }

    /// Ask for the request that is to be shown.
    fn show(self: &Rc<Self>) {
        let view = match &self.requests.borrow().shown {
            Some(Asked { request, .. }) => View {
                request: request.number,
                message: request.message.clone(),
                user: if request.uid == 0 {
                    "Administrator".to_owned()
                } else {
                    request.display.clone()
                },
                root: request.uid == 0,
            },
            None => return,
        };
        self.error_shown.set(false);
        self.surface.show(&view);
        self.present();
        self.start_helper();
    }

    /// Put the dialog where the session can see it.
    fn present(&self) {
        let place = self.requests.borrow().shown_place();
        match place {
            Some(place @ (Place::Overlay | Place::LockScreen)) => self.surface.present(place),
            Some(Place::Deferred) | None => return,
        }
        self.focus();
    }

    fn focus(&self) {
        let place = self.requests.borrow().shown_place();
        self.surface.focus(place == Some(Place::LockScreen));
    }

    /// Whether the time a parent allows is up: only then may an approval of more show on the
    /// lock screen.
    pub fn set_limited(&self, limited: bool) {
        self.requests.borrow_mut().limited = limited;
    }

    /// Follow the compositor's lock flag.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        if self.requests.borrow().locked == locked {
            return;
        }
        let change = self.requests.borrow_mut().set_locked(locked);
        match change {
            LockChange::Nothing => {}
            LockChange::Suspended => {
                eprintln!("tuna-shell-gtk: polkit request waits for the unlock");
                self.stop_helper();
            }
            LockChange::Moved => self.present(),
            LockChange::Cancelled(request) => {
                self.stop_helper();
                self.surface.leave_lock_screen();
                request.cancelled();
            }
        }
        if locked {
            // Also a dialog still fading out: behind the lock a fade gets
            // no frames.
            self.surface.hide_overlay();
        } else {
            self.show_next();
        }
    }

    /// The oldest request that waited for the unlock, if one can be shown.
    fn show_next(self: &Rc<Self>) {
        let shown = self.requests.borrow_mut().show_next();
        if shown {
            self.show();
        }
    }

    /// End the conversation with the helper and forget what was typed.
    fn stop_helper(&self) {
        self.session.take();
        self.answered.set(false);
        self.awaiting.set(false);
        self.surface.clear();
    }

    /// Start a session with polkit's helper for the request's user.
    fn start_helper(self: &Rc<Self>) {
        let (user, cookie) = match &self.requests.borrow().shown {
            Some(a) => (a.request.login.clone(), a.cookie.clone()),
            None => return,
        };
        self.session.take();
        self.answered.set(false);
        let endpoints = self.endpoints.clone().unwrap_or_else(Endpoints::system);
        let weak = Rc::downgrade(self);
        let started = HelperSession::start(&endpoints, &user, &cookie, move |ev| {
            if let Some(agent) = weak.upgrade() {
                agent.on_session_event(ev);
            }
        });
        match started {
            Ok(session) => {
                self.surface.ready();
                self.session.replace(Some(session));
            }
            Err(e) => {
                if let StartError::Spawn(e) = &e {
                    eprintln!("tuna-shell-gtk: polkit helper: {e}");
                }
                self.set_error(Some(match e {
                    StartError::NoHelper => "No authentication helper is installed.",
                    StartError::Spawn(_) => FAILED,
                }));
                // Authenticate tries again.
                self.surface.retry();
            }
        }
    }

    fn set_error(&self, error: Option<&str>) {
        self.error_shown.set(error.is_some());
        self.surface.set_error(error);
    }

    fn on_session_event(self: &Rc<Self>, ev: SessionEvent) {
        match ev {
            SessionEvent::Request { prompt, .. } => {
                self.surface.set_hint(&prompt_hint(&prompt));
                self.surface.reopen();
                self.focus();
                self.awaiting.set(true);
            }
            SessionEvent::ShowError(m) => {
                self.surface.clear();
                self.set_error(Some(&m));
                self.surface.set_info(None);
            }
            SessionEvent::ShowInfo(m) => {
                self.surface.clear();
                self.surface.set_info(Some(&m));
                self.set_error(None);
            }
            SessionEvent::Completed(true) => self.finish(true),
            SessionEvent::Completed(false) => {
                if self.requests.borrow().shown.is_none() {
                    return;
                }
                self.session.take();
                let answered = self.answered.get();
                self.awaiting.set(false);
                self.surface.reopen();
                // GNOME keeps a PAM error that is already showing.
                if !self.error_shown.get() {
                    self.set_error(Some(FAILED));
                }
                self.surface.set_info(None);
                if restart_at_once(answered) {
                    self.start_helper();
                } else {
                    eprintln!("tuna-shell-gtk: polkit helper ended before asking for a password");
                    self.surface.retry();
                }
            }
        }
    }

    fn is_current(&self, request: u64) -> bool {
        let requests = self.requests.borrow();
        requests
            .shown
            .as_ref()
            .is_some_and(|a| a.request.number == request)
    }

    /// The user's Authenticate for `request`.
    pub fn answer(self: &Rc<Self>, request: u64, password: Secret) {
        if !self.is_current(request) {
            return;
        }
        if self.session.borrow().is_none() {
            // The last helper failed without asking: start over.
            self.surface.clear();
            self.set_error(None);
            self.start_helper();
            return;
        }
        if !self.awaiting.get() || password.expose().is_empty() {
            return;
        }
        self.awaiting.set(false);
        self.answered.set(true);
        self.surface.checking();
        self.set_error(None);
        self.surface.set_info(None);
        if let Some(session) = self.session.borrow().as_ref() {
            session.response(password);
        }
        self.surface.clear();
    }

    /// The user's Cancel for `request`, or a shell that cannot show it.
    pub fn cancel(self: &Rc<Self>, request: u64) {
        if self.is_current(request) {
            self.finish(false);
        }
    }

    /// End the shown request: authorized, or cancelled by the user.
    fn finish(self: &Rc<Self>, authorized: bool) {
        self.surface.close();
        self.stop_helper();
        let Some(request) = self.requests.borrow_mut().finish() else {
            return;
        };
        if authorized {
            request.invocation.return_value(None);
        } else {
            request.cancelled();
        }
        self.show_next();
    }

    /// polkit's CancelAuthentication.
    fn cancel_cookie(self: &Rc<Self>, cookie: &str) {
        if self.requests.borrow().is_shown(cookie) {
            self.finish(false);
            return;
        }
        let waiting = self.requests.borrow_mut().cancel_deferred(cookie);
        if let Some(request) = waiting {
            request.cancelled();
        }
    }

    /// Answer polkit on `conn`.
    pub fn serve(self: &Rc<Self>, conn: &gio::DBusConnection) -> Result<(), glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(XML)?;
        let Some(info) = node.lookup_interface("org.freedesktop.PolicyKit1.AuthenticationAgent")
        else {
            return Ok(());
        };
        let agent = self.clone();
        conn.register_object(AGENT_PATH, &info)
            .method_call(move |_, _, _, _, method, params, invocation| match method {
                "BeginAuthentication" => {
                    let action_id: String = params.child_value(0).get().unwrap_or_default();
                    let message: String = params.child_value(1).get().unwrap_or_default();
                    let cookie: String = params.child_value(4).get().unwrap_or_default();
                    let users = unix_users(&params.child_value(5));
                    agent.begin(&action_id, &message, &cookie, &users, invocation);
                }
                "CancelAuthentication" => {
                    let cookie: String = params.child_value(0).get().unwrap_or_default();
                    agent.cancel_cookie(&cookie);
                    invocation.return_value(None);
                }
                _ => {
                    invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)
                }
            })
            .build()?;
        Ok(())
    }

    /// Serve the agent on the system bus and register it with polkit for
    /// this session.
    pub fn start(self: &Rc<Self>) {
        let serving = self.clone();
        gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |conn| {
            let Ok(conn) = conn else {
                eprintln!("tuna-shell-gtk: polkit agent: no system bus");
                return;
            };
            if let Err(e) = serving.serve(&conn) {
                eprintln!("tuna-shell-gtk: polkit agent object: {e}");
                return;
            }
            // Register now, and again whenever polkit (re)starts, as GNOME's
            // agent does. A NameOwnerChanged watch: gio's name watcher hands
            // its callbacks a NULL connection when the bus goes away, which
            // its Rust binding unwraps.
            let conn2 = conn.clone();
            crate::watch_name(&conn, AUTHORITY, move |owned| {
                if owned {
                    register(&conn2);
                }
            });
        });
    }
}

/// The unix-user uids among polkit's identities.
fn unix_users(identities: &glib::Variant) -> Vec<u32> {
    (0..identities.n_children())
        .filter_map(|i| {
            let ident = identities.child_value(i);
            let kind: String = ident.child_value(0).get()?;
            if kind != "unix-user" {
                return None;
            }
            let details = glib::VariantDict::new(Some(&ident.child_value(1)));
            details.lookup::<u32>("uid").ok().flatten()
        })
        .collect()
}

/// This session's polkit subject: logind's session id.
fn session_subject() -> glib::Variant {
    let id = std::env::var("XDG_SESSION_ID").unwrap_or_default();
    let details: HashMap<String, glib::Variant> =
        HashMap::from([("session-id".to_owned(), id.to_variant())]);
    ("unix-session", details).to_variant()
}

/// Register the agent with polkit's Authority for this session.
fn register(conn: &gio::DBusConnection) {
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".to_owned());
    conn.call(
        Some(AUTHORITY),
        AUTHORITY_PATH,
        AUTHORITY_IFACE,
        "RegisterAuthenticationAgent",
        Some(&glib::Variant::tuple_from_iter([
            session_subject(),
            locale.to_variant(),
            AGENT_PATH.to_variant(),
        ])),
        None,
        gio::DBusCallFlags::NONE,
        10_000,
        gio::Cancellable::NONE,
        |res| match res {
            Ok(_) => eprintln!("tuna-shell-gtk: polkit agent registered"),
            Err(e) => eprintln!("tuna-shell-gtk: polkit agent not registered: {e}"),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polkit_helper::session_tests::fake_socket;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    const PASSWORD: &str = "s3cret-admin-pw";

    #[test]
    fn registration_matches_polkits_signature() {
        let args = glib::Variant::tuple_from_iter([
            session_subject(),
            "C".to_variant(),
            AGENT_PATH.to_variant(),
        ]);
        assert_eq!(args.type_().as_str(), "((sa{sv})ss)");
    }

    #[test]
    fn identities_are_picked_like_gnome() {
        assert_eq!(pick_identity(&[0, 1000], 1000), Some(1000));
        assert_eq!(pick_identity(&[1001, 0], 1000), Some(0));
        assert_eq!(pick_identity(&[1001], 1000), Some(1001));
        assert_eq!(pick_identity(&[], 1000), None);
    }

    /// Records every call, with all it was given.
    #[derive(Default)]
    struct Recorder {
        calls: RefCell<Vec<String>>,
        request: Cell<u64>,
    }

    impl Recorder {
        fn log(&self, call: impl Into<String>) {
            self.calls.borrow_mut().push(call.into());
        }
        fn has(&self, call: &str) -> bool {
            self.calls.borrow().iter().any(|c| c == call)
        }
    }

    impl Surface for Recorder {
        fn show(&self, view: &View) {
            self.request.set(view.request);
            self.log(format!("show {view:?}"));
        }
        fn present(&self, place: Place) {
            self.log(format!("present {place:?}"));
        }
        fn focus(&self, lock_screen: bool) {
            self.log(format!("focus {lock_screen}"));
        }
        fn hide_overlay(&self) {
            self.log("hide_overlay");
        }
        fn leave_lock_screen(&self) {
            self.log("leave_lock_screen");
        }
        fn close(&self) {
            self.log("close");
        }
        fn clear(&self) {
            self.log("clear");
        }
        fn reopen(&self) {
            self.log("reopen");
        }
        fn set_hint(&self, hint: &str) {
            self.log(format!("hint {hint}"));
        }
        fn ready(&self) {
            self.log("ready");
        }
        fn retry(&self) {
            self.log("retry");
        }
        fn checking(&self) {
            self.log("checking");
        }
        fn set_error(&self, error: Option<&str>) {
            self.log(format!("error {error:?}"));
        }
        fn set_info(&self, info: Option<&str>) {
            self.log(format!("info {info:?}"));
        }
    }

    /// Two ends of a private peer-to-peer D-Bus connection.
    fn dbus_pair() -> (gio::DBusConnection, gio::DBusConnection) {
        let (a, b) = UnixStream::pair().unwrap();
        let connect = |stream: UnixStream, flags, guid: Option<String>| {
            let socket = gio::Socket::from_fd(stream.into()).unwrap();
            let stream = socket.connection_factory_create_connection();
            gio::DBusConnection::new_future(&stream, guid.as_deref(), flags, None)
        };
        let guid = gio::dbus_generate_guid().to_string();
        let server = connect(
            a,
            gio::DBusConnectionFlags::AUTHENTICATION_SERVER,
            Some(guid),
        );
        let client = connect(b, gio::DBusConnectionFlags::AUTHENTICATION_CLIENT, None);
        let ctx = glib::MainContext::ref_thread_default();
        let (server, client) = ctx.block_on(async {
            let server = ctx.spawn_local(server);
            let client = client.await;
            (server.await.unwrap(), client)
        });
        (server.unwrap(), client.unwrap())
    }

    type Reply = Rc<RefCell<Option<Result<(), String>>>>;

    fn begin(bus: &gio::DBusConnection, cookie: &str) -> Reply {
        let uid = rustix::process::getuid().as_raw();
        let who = HashMap::from([("uid".to_owned(), uid.to_variant())]);
        let details = HashMap::<String, String>::new();
        let args = (
            "org.tuna.proof",
            "Proof",
            "",
            details,
            cookie,
            vec![("unix-user", who)],
        )
            .to_variant();
        let reply = Reply::default();
        let answered = reply.clone();
        bus.call(
            None,
            AGENT_PATH,
            "org.freedesktop.PolicyKit1.AuthenticationAgent",
            "BeginAuthentication",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            60_000,
            gio::Cancellable::NONE,
            move |result| {
                *answered.borrow_mut() = Some(result.map(|_| ()).map_err(|e| e.to_string()));
            },
        );
        reply
    }

    fn until(done: impl Fn() -> bool) {
        let ctx = glib::MainContext::ref_thread_default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            if !ctx.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Run `test` against an agent served on a private bus and context.
    fn with_agent(
        endpoints: Endpoints,
        test: impl FnOnce(&Rc<Agent>, &Recorder, &gio::DBusConnection),
    ) {
        glib::MainContext::new()
            .with_thread_default(|| {
                let surface = Rc::new(Recorder::default());
                let agent = Agent::with_endpoints(surface.clone(), Some(endpoints));
                let (served, bus) = dbus_pair();
                agent.serve(&served).unwrap();
                test(&agent, &surface, &bus);
            })
            .unwrap();
    }

    #[test]
    fn polkit_an_answer_reaches_the_helper_and_no_view() {
        let dir = tempfile::tempdir().unwrap();
        let (socket, server) = fake_socket(
            dir.path(),
            vec![
                None,
                None,
                Some("PAM_PROMPT_ECHO_OFF Password: \n"),
                None,
                Some("SUCCESS\n"),
            ],
        );
        let endpoints = Endpoints {
            socket: Some(socket),
            helper: None,
        };
        with_agent(endpoints, |agent, surface, bus| {
            let reply = begin(bus, "cookie-42");
            until(|| surface.has("hint Password"));
            let request = surface.request.get();
            // For a request that is over, or never was: nothing.
            agent.answer(request + 1, Secret::new("stale".into()));
            agent.cancel(request + 1);
            assert!(!surface.has("checking") && !surface.has("close"));
            agent.answer(request, Secret::new(PASSWORD.into()));
            until(|| reply.borrow().is_some());
            assert_eq!(*reply.borrow(), Some(Ok(())));
            assert_eq!(
                server.join().unwrap(),
                ["alice\n", "cookie-42\n", &format!("{PASSWORD}\n")]
                    .map(|line| line.replace("alice", &account(own_uid()).unwrap().0))
            );
            assert!(surface.has("close"));
            let calls = surface.calls.borrow().join("\n");
            assert!(!calls.contains(PASSWORD) && !calls.contains("cookie-42"));
        });
    }

    fn own_uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    #[test]
    fn polkit_a_shell_that_cannot_show_a_request_cancels_it() {
        with_agent(Endpoints::default(), |agent, surface, bus| {
            let reply = begin(bus, "c");
            until(|| surface.has("retry"));
            assert!(surface.has("error Some(\"No authentication helper is installed.\")"));
            agent.cancel(surface.request.get());
            until(|| reply.borrow().is_some());
            let reply = reply.borrow().clone().unwrap();
            assert!(reply.unwrap_err().contains("Error.Cancelled"));
        });
    }

    #[test]
    fn polkit_a_request_interrupted_by_the_lock_takes_no_answer_until_the_unlock() {
        with_agent(Endpoints::default(), |agent, surface, bus| {
            let reply = begin(bus, "c");
            until(|| surface.has("retry"));
            let request = surface.request.get();
            agent.set_locked(true);
            assert!(surface.has("hide_overlay"));
            surface.calls.borrow_mut().clear();
            agent.answer(request, Secret::new(PASSWORD.into()));
            agent.cancel(request);
            assert!(surface.calls.borrow().is_empty());
            agent.set_locked(false);
            assert_eq!(surface.request.get(), request);
            assert!(surface.has("present Overlay"));
            assert!(reply.borrow().is_none());
        });
    }
}
