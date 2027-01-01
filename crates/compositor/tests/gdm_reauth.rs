//! Lock-screen verification through GDM's reauthentication channel
//! (`tuna_compositor::gdm_reauth`) against a GDM 51 fixture: a manager
//! serving `OpenReauthenticationChannel` and a session server carrying
//! `UserVerifier`, both peer to peer as GDM's are. The fixture runs the
//! PAM decision itself, as GDM's session worker does.
//!
//! `gdm_reauthentication_applies_pam_faillock` runs a real PAM stack with
//! `pam_faillock` through pam_wrapper (libpam-wrapper) and re-runs itself
//! with LD_PRELOAD set; without pam_wrapper it is skipped with a note
//! unless TUNA_REQUIRE_PAM_WRAPPER is set (CI's check job sets it).

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use gio::glib;
use gio::prelude::*;
use tuna_compositor::gdm_reauth::{Reauth, Source};
use tuna_compositor::pam_backend::{Backend, ConversationTicket, Initial, Verification};
use tuna_compositor::pam_cancel::Cancellation;
use tuna_compositor::pam_conversation::{Binding, Challenge, Offered, Origin, Policy};
use tuna_compositor::pam_helper::{Answer, AnswerText, Refusal, Style};
use tuna_shell_control::Secret;

const WRAPPER: &str = "/usr/lib/x86_64-linux-gnu/libpam_wrapper.so";
const MATRIX: &str = "/usr/lib/x86_64-linux-gnu/pam_wrapper/pam_matrix.so";
const FAILLOCK: &str = "/usr/lib/x86_64-linux-gnu/security/pam_faillock.so";
const CHILD: &str = "TUNA_GDM_REAUTH_TEST_CHILD";
/// GDM 51's generic `gdm-password` failure (`get_generic_error_message`).
const PASSWORD_FAILED: &str = "Sorry, password authentication didn’t work. Please try again.";

const XML: &str = r#"<node>
  <interface name="org.gnome.DisplayManager.Manager">
    <method name="OpenReauthenticationChannel">
      <arg name="username" direction="in" type="s"/>
      <arg name="address" direction="out" type="s"/>
    </method>
  </interface>
  <interface name="org.gnome.DisplayManager.UserVerifier">
    <method name="EnableExtensions">
      <arg name="extensions" direction="in" type="as"/>
    </method>
    <method name="BeginVerificationForUser">
      <arg name="service_name" direction="in" type="s"/>
      <arg name="username" direction="in" type="s"/>
    </method>
    <method name="AnswerQuery">
      <arg name="service_name" direction="in" type="s"/>
      <arg name="answer" direction="in" type="s"/>
    </method>
    <method name="Cancel"/>
  </interface>
  <interface name="org.gnome.DisplayManager.UserVerifier.ChoiceList">
    <method name="SelectChoice">
      <arg name="service_name" direction="in" type="s"/>
      <arg name="choice" direction="in" type="s"/>
    </method>
  </interface>
  <interface name="org.gnome.DisplayManager.UserVerifier.CustomJSON">
    <method name="Reply">
      <arg name="service_name" direction="in" type="s"/>
      <arg name="json" direction="in" type="s"/>
    </method>
  </interface>
</node>"#;

/// Decides an answer for (service, user, answer), as GDM's worker runs PAM.
type Check = Arc<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;

/// The fixture's smart card: the certificates `gdm-smartcard` offers as a
/// choice list once the client enabled it, before it asks for the PIN.
#[derive(Default)]
struct Card {
    /// This GDM has no `EnableExtensions` (before the extensions).
    older_gdm: bool,
    choices: Option<Vec<(String, String)>>,
    enabled: AtomicBool,
    /// The list is out and no choice came back.
    listing: AtomicBool,
    /// The service that sends `json` as SSSD's request once the client
    /// enabled `CustomJSON`, instead of asking for a password.
    json: Option<(&'static str, String)>,
    json_enabled: AtomicBool,
    /// Whether the user logged in online.
    approved: Arc<AtomicBool>,
    /// The replies by mechanism id (the right PIN, everything echoed) that let
    /// a passkey or a smart card in, whatever `approved` says.
    pin_replies: &'static [(&'static str, &'static str)],
    /// How long GDM takes for each of these calls. Its one thread does
    /// nothing else meanwhile, as when the machine is out of memory.
    slow: Vec<(&'static str, Duration)>,
}

impl Card {
    fn slow(slow: &[(&'static str, Duration)]) -> Self {
        Self {
            slow: slow.to_vec(),
            ..Self::default()
        }
    }

    fn take_time(&self, method: &str) {
        if let Some((_, time)) = self.slow.iter().find(|(slow, _)| *slow == method) {
            std::thread::sleep(*time);
        }
    }

    fn offering(choices: &[(&str, &str)]) -> Self {
        Self {
            choices: Some(
                choices
                    .iter()
                    .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
                    .collect(),
            ),
            ..Self::default()
        }
    }
}

/// A GDM 51 fixture on its own GLib thread. Every call it receives is
/// logged (answers never are).
struct FakeGdm {
    manager: String,
    log: Arc<Mutex<Vec<String>>>,
    channels: Arc<AtomicUsize>,
    /// The session server's peers: the open reauthentication channels.
    peers: Arc<Mutex<Vec<gio::DBusConnection>>>,
    _dir: tempfile::TempDir,
}

impl FakeGdm {
    fn start(refuse_channel: bool, check: Check) -> Self {
        Self::with_card(refuse_channel, check, Card::default())
    }

    fn with_card(refuse_channel: bool, check: Check, card: Card) -> Self {
        let card = Arc::new(card);
        let session_peers: Arc<Mutex<Vec<gio::DBusConnection>>> = Arc::default();
        let fixture_peers = session_peers.clone();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let channels = Arc::new(AtomicUsize::new(0));
        let (ready, address) = mpsc::channel();
        let (thread_log, thread_channels) = (log.clone(), channels.clone());
        std::thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
                    let verifier = node
                        .lookup_interface("org.gnome.DisplayManager.UserVerifier")
                        .unwrap();
                    let choice_list = node.lookup_interface(tuna_gdm::CHOICE_LIST).unwrap();
                    let custom_json = node.lookup_interface(tuna_gdm::CUSTOM_JSON).unwrap();
                    let manager = node
                        .lookup_interface("org.gnome.DisplayManager.Manager")
                        .unwrap();
                    let server = |name: &str| {
                        let dir = path.join(name);
                        std::fs::create_dir(&dir).unwrap();
                        gio::DBusServer::new_sync(
                            &format!("unix:dir={}", dir.display()),
                            gio::DBusServerFlags::NONE,
                            &gio::dbus_generate_guid(),
                            None,
                            None::<&gio::Cancellable>,
                        )
                        .unwrap()
                    };
                    let session = server("session");
                    let peers: Rc<RefCell<Vec<gio::DBusConnection>>> = Rc::default();
                    // The services whose conversations run, until GDM's reset.
                    let running: Arc<Mutex<HashSet<String>>> = Arc::default();
                    let session_log = thread_log.clone();
                    let manager_card = card.clone();
                    session.connect_new_connection(move |_, connection| {
                        session_peers.lock().unwrap().push(connection.clone());
                        // Extensions are enabled per channel.
                        card.enabled.store(false, Ordering::SeqCst);
                        card.json_enabled.store(false, Ordering::SeqCst);
                        {
                            let (log, running, card) =
                                (session_log.clone(), running.clone(), card.clone());
                            connection
                                .register_object(tuna_gdm::SESSION_PATH, &custom_json)
                                .method_call(move |connection, _, _, _, _, params, invocation| {
                                    json_reply(&connection, &log, &running, &card, &params);
                                    invocation.return_value(None);
                                })
                                .build()
                                .unwrap();
                        }
                        {
                            let (log, running, card) =
                                (session_log.clone(), running.clone(), card.clone());
                            connection
                                .register_object(tuna_gdm::SESSION_PATH, &choice_list)
                                .method_call(move |connection, _, _, _, _, params, invocation| {
                                    select_choice(&connection, &log, &running, &card, &params);
                                    invocation.return_value(None);
                                })
                                .build()
                                .unwrap();
                        }
                        let (log, check, running, card) = (
                            session_log.clone(),
                            check.clone(),
                            running.clone(),
                            card.clone(),
                        );
                        connection
                            .register_object(tuna_gdm::SESSION_PATH, &verifier)
                            .method_call(move |connection, _, _, _, method, params, invocation| {
                                if method == "EnableExtensions" && card.older_gdm {
                                    invocation.return_dbus_error(
                                        "org.freedesktop.DBus.Error.UnknownMethod",
                                        "No such method",
                                    );
                                    return;
                                }
                                card.take_time(method);
                                verify(&connection, &log, &check, &running, &card, method, &params);
                                invocation.return_value(None);
                                if method == "Cancel" {
                                    // GDM resets the session after the
                                    // cancel's reply, stopping every
                                    // conversation without
                                    // `ConversationStopped`; late here, so
                                    // a call sent before the reset would
                                    // reach GDM first.
                                    let running = running.clone();
                                    glib::MainContext::ref_thread_default().spawn_local(
                                        async move {
                                            glib::timeout_future(RESET_DELAY).await;
                                            running.lock().unwrap().clear();
                                            let _ = connection.emit_signal(
                                                None,
                                                tuna_gdm::SESSION_PATH,
                                                tuna_gdm::USER_VERIFIER,
                                                "Reset",
                                                None,
                                            );
                                        },
                                    );
                                }
                            })
                            .build()
                            .unwrap();
                        true
                    });
                    session.start();
                    let session_address = session.client_address().to_string();
                    let managers = server("manager");
                    let (manager_log, manager_peers) = (thread_log.clone(), peers.clone());
                    managers.connect_new_connection(move |_, connection| {
                        // An accepted peer is kept, as GDM keeps its clients.
                        manager_peers.borrow_mut().push(connection.clone());
                        let (log, card, address, channels) = (
                            manager_log.clone(),
                            manager_card.clone(),
                            session_address.clone(),
                            thread_channels.clone(),
                        );
                        connection
                            .register_object(tuna_gdm::MANAGER_PATH, &manager)
                            .method_call(move |_, _, _, _, method, params, invocation| {
                                let (user,) = params.get::<(String,)>().unwrap();
                                log.lock().unwrap().push(format!("{method}({user})"));
                                card.take_time(method);
                                if refuse_channel {
                                    invocation.return_dbus_error(
                                        "org.gnome.DisplayManager.Manager.Error",
                                        "No session available",
                                    );
                                } else {
                                    channels.fetch_add(1, Ordering::SeqCst);
                                    invocation
                                        .return_value(Some(&(address.as_str(),).to_variant()));
                                }
                            })
                            .build()
                            .unwrap();
                        true
                    });
                    managers.start();
                    ready.send(managers.client_address().to_string()).unwrap();
                    let _keep = (session, managers, peers);
                    loop {
                        context.iteration(true);
                    }
                })
                .unwrap();
        });
        Self {
            manager: address.recv_timeout(Duration::from_secs(10)).unwrap(),
            log,
            channels,
            peers: fixture_peers,
            _dir: dir,
        }
    }

    /// GDM resets the session on its own.
    fn reset(&self) {
        for peer in self.peers.lock().unwrap().iter() {
            let _ = peer.emit_signal(
                None,
                tuna_gdm::SESSION_PATH,
                tuna_gdm::USER_VERIFIER,
                "Reset",
                None,
            );
        }
    }

    fn count(&self, prefix: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|e| e.starts_with(prefix)).count()
    }

    fn logged(&self, entry: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.log.lock().unwrap().iter().any(|seen| seen == entry) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

/// How long after a `Cancel`'s reply the fixture's `Reset` comes.
const RESET_DELAY: Duration = Duration::from_millis(500);

/// GDM's `UserVerifier` for one call: password asks for a secret,
/// fingerprint only informs; an answer is decided by `check`. An answer
/// for a conversation that does not run (never begun, or reset) is lost,
/// as GDM drops it.
fn verify(
    connection: &gio::DBusConnection,
    log: &Mutex<Vec<String>>,
    check: &Check,
    running: &Mutex<HashSet<String>>,
    card: &Card,
    method: &str,
    params: &glib::Variant,
) {
    let emit = |member: &str, args: glib::Variant| {
        connection
            .emit_signal(
                None,
                tuna_gdm::SESSION_PATH,
                tuna_gdm::USER_VERIFIER,
                member,
                Some(&args),
            )
            .unwrap();
    };
    match method {
        "BeginVerificationForUser" => {
            let (service, user) = params.get::<(String, String)>().unwrap();
            log.lock()
                .unwrap()
                .push(format!("{method}({service}, {user})"));
            *USER.lock().unwrap() = user;
            running.lock().unwrap().insert(service.clone());
            let json = card
                .json
                .as_ref()
                .filter(|(from, _)| *from == service && card.json_enabled.load(Ordering::SeqCst));
            if let Some((_, json)) = json {
                connection
                    .emit_signal(
                        None,
                        tuna_gdm::SESSION_PATH,
                        tuna_gdm::CUSTOM_JSON,
                        "Request",
                        Some(&(service.as_str(), "auth-mechanisms", 1u32, json).to_variant()),
                    )
                    .unwrap();
            } else if service == "gdm-fingerprint" {
                emit(
                    "Info",
                    (
                        service.as_str(),
                        "Place your finger on the fingerprint reader",
                    )
                        .to_variant(),
                );
            } else if let (true, Some(choices), true) = (
                service == "gdm-smartcard",
                &card.choices,
                card.enabled.load(Ordering::SeqCst),
            ) {
                card.listing.store(true, Ordering::SeqCst);
                let entries: Vec<_> = choices
                    .iter()
                    .map(|(key, label)| {
                        glib::variant::DictEntry::new(key.to_owned(), label.to_owned())
                    })
                    .collect();
                connection
                    .emit_signal(
                        None,
                        tuna_gdm::SESSION_PATH,
                        tuna_gdm::CHOICE_LIST,
                        "ChoiceQuery",
                        Some(&(service.as_str(), "Select a certificate", entries).to_variant()),
                    )
                    .unwrap();
            } else if service == "gdm-passkey" {
                emit(
                    "SecretInfoQuery",
                    (service.as_str(), "Please enter the PIN: ").to_variant(),
                );
            } else if service == "gdm-smartcard" {
                emit(
                    "SecretInfoQuery",
                    (service.as_str(), "Smartcard PIN: ").to_variant(),
                );
            } else {
                emit("Info", (service.as_str(), "Welcome").to_variant());
                emit(
                    "SecretInfoQuery",
                    (service.as_str(), "Password: ").to_variant(),
                );
            }
        }
        "AnswerQuery" => {
            let (service, answer) = params.get::<(String, String)>().unwrap();
            log.lock().unwrap().push(format!("{method}({service})"));
            // GDM drops an answer to a question it did not ask.
            if service == "gdm-smartcard" && card.listing.load(Ordering::SeqCst) {
                return;
            }
            if !running.lock().unwrap().remove(&service) {
                return;
            }
            let user = USER.lock().unwrap().clone();
            if check(&service, &user, &answer) {
                emit("VerificationComplete", (service.as_str(),).to_variant());
            } else {
                emit("Problem", (service.as_str(), PASSWORD_FAILED).to_variant());
                emit("VerificationFailed", (service.as_str(),).to_variant());
                emit("ConversationStopped", (service.as_str(),).to_variant());
            }
        }
        "Cancel" => {
            card.listing.store(false, Ordering::SeqCst);
            log.lock().unwrap().push(method.to_owned());
        }
        "EnableExtensions" => {
            let (extensions,) = params.get::<(Vec<String>,)>().unwrap();
            card.enabled.store(
                extensions.iter().any(|e| e == tuna_gdm::CHOICE_LIST),
                Ordering::SeqCst,
            );
            card.json_enabled.store(
                extensions.iter().any(|e| e == tuna_gdm::CUSTOM_JSON),
                Ordering::SeqCst,
            );
            log.lock()
                .unwrap()
                .push(format!("{method}({})", extensions.join(", ")));
        }
        _ => {}
    }
}

/// GDM's `ChoiceList.SelectChoice`: the PIN is asked next. One that no list
/// waits for is dropped.
fn select_choice(
    connection: &gio::DBusConnection,
    log: &Mutex<Vec<String>>,
    running: &Mutex<HashSet<String>>,
    card: &Card,
    params: &glib::Variant,
) {
    let (service, choice) = params.get::<(String, String)>().unwrap();
    log.lock()
        .unwrap()
        .push(format!("SelectChoice({service}, {choice})"));
    if running.lock().unwrap().contains(&service) && card.listing.swap(false, Ordering::SeqCst) {
        connection
            .emit_signal(
                None,
                tuna_gdm::SESSION_PATH,
                tuna_gdm::USER_VERIFIER,
                "SecretInfoQuery",
                Some(&(service.as_str(), "Smartcard PIN: ").to_variant()),
            )
            .unwrap();
    }
}

/// GDM's `CustomJSON.Reply`: SSSD asks the provider, and web login is right
/// once the user logged in there.
fn json_reply(
    connection: &gio::DBusConnection,
    log: &Mutex<Vec<String>>,
    running: &Mutex<HashSet<String>>,
    card: &Card,
    params: &glib::Variant,
) {
    let (service, json) = params.get::<(String, String)>().unwrap();
    log.lock()
        .unwrap()
        .push(format!("Reply({service}, {json})"));
    if !running.lock().unwrap().remove(&service) {
        return;
    }
    let emit = |member: &str, args: glib::Variant| {
        connection
            .emit_signal(
                None,
                tuna_gdm::SESSION_PATH,
                tuna_gdm::USER_VERIFIER,
                member,
                Some(&args),
            )
            .unwrap();
    };
    let value = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
    let sent = value(&json);
    let right = card
        .pin_replies
        .iter()
        .find(|(id, _)| sent["authSelection"].get(id).is_some())
        .map_or_else(
            || card.approved.load(Ordering::SeqCst),
            |(_, right)| sent == value(right),
        );
    if right {
        emit("VerificationComplete", (service.as_str(),).to_variant());
    } else {
        let text = "Sorry, that didn’t work. Please try again.";
        emit("Problem", (service.as_str(), text).to_variant());
        emit("VerificationFailed", (service.as_str(),).to_variant());
        emit("ConversationStopped", (service.as_str(),).to_variant());
    }
}

static USER: Mutex<String> = Mutex::new(String::new());

fn user() -> String {
    tuna_compositor::unlock::session_user().expect("kernel session account")
}

/// A backend whose private helper must not run: its factory counts calls.
fn backend(reauth: Reauth, helpers: &Arc<AtomicUsize>) -> Backend {
    let helpers = helpers.clone();
    Backend::with_trusted_factory_and_reauth(
        move |_, _, _, _, _| {
            helpers.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("no private helper in this fixture"))
        },
        reauth,
    )
    .unwrap()
}

fn binding(request: u64) -> Binding {
    Binding {
        origin: Origin {
            connection: 1,
            request,
        },
        attempt: request,
        epoch: 1,
    }
}

const POLICY: Policy = Policy {
    backend_phase: Duration::from_secs(30),
    total: Duration::from_secs(900),
};

fn conversation(backend: &Backend, request: u64) -> ConversationTicket {
    backend
        .begin_conversation(
            "tuna-lock".into(),
            user(),
            binding(request),
            POLICY,
            Cancellation::default(),
        )
        .unwrap()
}

fn challenge(ticket: &ConversationTicket) -> Challenge {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match ticket.try_challenge() {
            Ok(challenge) => return challenge,
            Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) => panic!("no challenge: {error:?}"),
        }
    }
}

fn outcome(ticket: &mut ConversationTicket) -> Verification {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(outcome) = ticket.try_outcome() {
            return outcome;
        }
        assert!(Instant::now() < deadline, "no outcome");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Answer the welcome message, then the password question with `answer`.
fn answer_password(ticket: &ConversationTicket, request: u64, answer: &str) {
    let info = challenge(ticket);
    assert_eq!(info.messages.len(), 1);
    assert_eq!(info.messages[0].style, Style::Info);
    assert_eq!(info.messages[0].text, "Welcome");
    let sequence = info.sequence;
    info.response
        .submit(
            binding(request),
            sequence,
            vec![Answer {
                index: 0,
                text: None,
            }],
        )
        .unwrap();
    let query = challenge(ticket);
    assert_eq!(query.messages[0].style, Style::Secret);
    assert_eq!(query.messages[0].text, "Password: ");
    let sequence = query.sequence;
    query
        .response
        .submit(
            binding(request),
            sequence,
            vec![Answer {
                index: 0,
                text: Some(AnswerText::new(answer.into())),
            }],
        )
        .unwrap();
}

fn right_password() -> Check {
    Arc::new(|service, _, answer| service == "gdm-password" && answer == "right")
}

#[test]
fn gdm_reauthentication_relays_the_conversation_and_unlocks_only_on_completion() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let backend = backend(Reauth::password(source), &helpers);

    let mut wrong = conversation(&backend, 1);
    answer_password(&wrong, 1, "wrong");
    assert_eq!(
        outcome(&mut wrong),
        Verification::Retired {
            authenticated: false
        }
    );
    // GDM's failure keeps its class; its generic text is the runtime's to show.
    assert_eq!(wrong.refusal(), Some(Refusal::Failed));
    drop(wrong);

    let mut right = conversation(&backend, 2);
    answer_password(&right, 2, "right");
    assert_eq!(
        outcome(&mut right),
        Verification::Retired {
            authenticated: true
        }
    );
    drop(right);

    // The single-password path answers GDM's one question itself.
    for (password, authenticated) in [("right", true), ("wrong", false)] {
        let mut ticket = backend
            .begin(
                "tuna-lock".into(),
                user(),
                Secret(password.into()),
                Cancellation::default(),
            )
            .unwrap();
        match ticket.initial() {
            Initial::Finished(result) => {
                assert_eq!(
                    result,
                    Verification::Retired { authenticated },
                    "{password}"
                )
            }
            Initial::Pending => panic!("{password}: no result in time"),
        }
    }
    assert!(gdm.logged(&format!("OpenReauthenticationChannel({})", user())));
    assert!(gdm.logged(&format!(
        "BeginVerificationForUser(gdm-password, {})",
        user()
    )));
    assert!(gdm.logged("AnswerQuery(gdm-password)"));
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    backend.shutdown();
}

/// An added passkey runs on `gdm-passkey` alone: the password is no PIN, and
/// without GDM it doesn't fall back to the private helper, which has no rule
/// for it.
#[test]
fn an_added_passkey_verifies_on_its_own_service_and_only_through_gdm() {
    let gdm = FakeGdm::start(
        false,
        Arc::new(|service, _, answer| {
            (service == "gdm-passkey" && answer == "4711")
                || (service == "gdm-password" && answer == "right")
        }),
    );
    let helpers = Arc::new(AtomicUsize::new(0));
    let verifier = backend(
        Reauth::passkey(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    for (request, answer, authenticated) in [(1, "right", false), (2, "4711", true)] {
        let mut ticket = conversation(&verifier, request);
        let query = challenge(&ticket);
        assert_eq!(query.messages[0].style, Style::Secret);
        let sequence = query.sequence;
        query
            .response
            .submit(
                binding(request),
                sequence,
                vec![Answer {
                    index: 0,
                    text: Some(AnswerText::new(answer.into())),
                }],
            )
            .unwrap();
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired { authenticated }
        );
    }
    assert!(gdm.logged(&format!(
        "BeginVerificationForUser(gdm-passkey, {})",
        user()
    )));
    assert!(!gdm.logged("AnswerQuery(gdm-password)"));
    verifier.shutdown();

    let missing = tempfile::tempdir().unwrap();
    let nowhere = format!("unix:path={}", missing.path().join("none").display());
    let verifier = backend(
        Reauth::passkey(Source::with_manager(&nowhere, false)),
        &helpers,
    );
    let mut ticket = conversation(&verifier, 3);
    assert!(!outcome(&mut ticket).authenticated());
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    verifier.shutdown();
}

/// The smart card runs on GDM's `gdm-smartcard`, never on `gdm-password`:
/// the PIN goes to its own service, and the right password is no PIN.
#[test]
fn a_smart_card_verifies_on_gdms_smartcard_service() {
    let gdm = FakeGdm::start(
        false,
        Arc::new(|service, _, answer| {
            (service == "gdm-smartcard" && answer == "4711")
                || (service == "gdm-password" && answer == "right")
        }),
    );
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::smartcard(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    for (request, answer, authenticated) in [(1, "right", false), (2, "4711", true)] {
        let mut ticket = conversation(&backend, request);
        let query = challenge(&ticket);
        assert_eq!(query.messages[0].style, Style::Secret);
        assert_eq!(query.messages[0].text, "Smartcard PIN: ");
        let sequence = query.sequence;
        query
            .response
            .submit(
                binding(request),
                sequence,
                vec![Answer {
                    index: 0,
                    text: Some(AnswerText::new(answer.into())),
                }],
            )
            .unwrap();
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired { authenticated }
        );
    }
    assert!(gdm.logged(&format!(
        "BeginVerificationForUser(gdm-smartcard, {})",
        user()
    )));
    assert!(gdm.logged("AnswerQuery(gdm-smartcard)"));
    assert!(
        !gdm.log
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry.contains("gdm-password")),
        "the password service ran for a card"
    );
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    backend.shutdown();
}

/// The lock's channel enables its extensions once and before the first
/// begin: the choice list, and SSSD's JSON mechanisms only while switchable
/// authentication is on.
#[test]
fn the_locks_channel_enables_custom_json_only_with_the_setting() {
    for (switchable, extensions) in [
        (
            false,
            "EnableExtensions(org.gnome.DisplayManager.UserVerifier.ChoiceList)",
        ),
        (
            true,
            "EnableExtensions(org.gnome.DisplayManager.UserVerifier.ChoiceList, \
             org.gnome.DisplayManager.UserVerifier.CustomJSON)",
        ),
    ] {
        let gdm = FakeGdm::start(false, right_password());
        let helpers = Arc::new(AtomicUsize::new(0));
        let source = Source::with_switchable(&gdm.manager, true, move || switchable);
        let backend = backend(Reauth::password(source), &helpers);
        let mut ticket = conversation(&backend, 1);
        answer_password(&ticket, 1, "right");
        assert!(outcome(&mut ticket).authenticated());
        let log = gdm.log.lock().unwrap().clone();
        let begin = log
            .iter()
            .position(|e| e.starts_with("BeginVerificationForUser"))
            .unwrap();
        assert_eq!(
            log[..begin]
                .iter()
                .filter(|e| e.starts_with("EnableExtensions"))
                .collect::<Vec<_>>(),
            [extensions]
        );
        assert_eq!(gdm.count("EnableExtensions"), 1);
        backend.shutdown();
    }
}

const WEB: &str = "gdm-switchable-auth";
const WEB_REPLY: &str =
    r#"Reply(gdm-switchable-auth, {"authSelection":{"idp1":{},"status":"Ok"}})"#;

/// SSSD's request with a password and a web login.
fn web_request(timeout: impl std::fmt::Display) -> String {
    format!(
        r#"{{"authSelection": {{"mechanisms": {{
            "password": {{"name": "Password", "role": "password", "prompt": "Password"}},
            "idp1": {{"name": "Web Login", "role": "eidp", "initPrompt": "Log In",
                "linkPrompt": "Log in online", "uri": "https://idp.example/device",
                "code": "1234-5678", "timeout": {timeout}}}}},
            "priority": ["idp1", "password"]}}}}"#
    )
}

/// A GDM whose switchable service sends `json`, with the password and web
/// login backends on one channel.
struct Web {
    gdm: FakeGdm,
    approved: Arc<AtomicBool>,
    helpers: Arc<AtomicUsize>,
    password: Backend,
    web: Backend,
}

impl Web {
    fn start(json: Option<String>, switchable: bool) -> Self {
        Self::with_card_setting(json, switchable, true)
    }

    fn with_card_setting(json: Option<String>, switchable: bool, smartcard: bool) -> Self {
        let approved: Arc<AtomicBool> = Arc::default();
        let card = Card {
            json: json.map(|json| (WEB, json)),
            approved: approved.clone(),
            pin_replies: &[("key1", PASSKEY_REPLY), ("card:1", SMARTCARD_REPLY)],
            ..Card::default()
        };
        let gdm = FakeGdm::with_card(false, right_password(), card);
        let helpers = Arc::new(AtomicUsize::new(0));
        let source =
            Source::with_settings(&gdm.manager, true, move || switchable, move || smartcard);
        Self {
            password: backend(Reauth::password(source.clone()), &helpers),
            web: backend(Reauth::web_login(source), &helpers),
            approved,
            helpers,
            gdm,
        }
    }

    fn finish(self) {
        assert_eq!(self.helpers.load(Ordering::SeqCst), 0, "the helper ran");
        self.password.shutdown();
        self.web.shutdown();
    }
}

fn ticket_refusal(ticket: &mut ConversationTicket) -> Option<Refusal> {
    assert!(!outcome(ticket).authenticated());
    ticket.refusal()
}

/// The conversation's web login, as SSSD offered it.
fn web_offer(ticket: &ConversationTicket) -> Challenge {
    let offer = challenge(ticket);
    assert_eq!(offer.messages.len(), 1);
    assert_eq!(offer.messages[0].text, "Log in online");
    let web = offer.web_login.as_ref().expect("a web login");
    assert_eq!(web.button.as_deref(), Some("Log In"));
    assert_eq!(web.url, "https://idp.example/device");
    assert_eq!(web.code.as_deref(), Some("1234-5678"));
    offer
}

/// Done sends SSSD's empty reply, and only GDM's completion unlocks: not
/// approved yet it fails, and the password conversation beside it goes on.
#[test]
fn a_web_login_unlocks_only_once_it_was_approved() {
    let web = Web::start(Some(web_request(300)), true);
    let mut typed = conversation(&web.password, 1);
    for (request, approved) in [(2, false), (3, true)] {
        web.approved.store(approved, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, request);
        let offer = web_offer(&ticket);
        assert!(offer.web_login.as_ref().unwrap().expires.is_some());
        assert_eq!(web.gdm.count("Reply"), usize::from(approved));
        assert!(ticket.try_outcome().is_none(), "an offer is no result");
        choose(offer, request, Offered::WebLogin);
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired {
                authenticated: approved
            }
        );
        assert!(web.gdm.logged(WEB_REPLY));
    }
    assert_eq!(web.gdm.count("Cancel"), 0);
    assert_eq!(web.gdm.channels.load(Ordering::SeqCst), 1);
    answer_password(&typed, 1, "right");
    assert!(outcome(&mut typed).authenticated());
    web.finish();
}

/// Nothing but an empty answer to this offer, in time, goes to GDM; all else
/// stays locked, even with the login approved.
#[test]
fn a_cancelled_expired_or_stale_web_login_stays_locked() {
    for case in ["cancel", "expired", "stale", "text", "nothing", "reset"] {
        let web = Web::start(
            Some(web_request(if case == "expired" { 1 } else { 0 })),
            true,
        );
        web.approved.store(true, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, 1);
        let offer = web_offer(&ticket);
        match case {
            "cancel" => {
                ticket.cancel();
                drop(offer);
            }
            "expired" => {
                let expires = offer.web_login.as_ref().unwrap().expires.unwrap();
                std::thread::sleep(expires.saturating_duration_since(Instant::now()));
                choose(offer, 1, Offered::WebLogin);
            }
            "stale" => {
                let sequence = offer.sequence + 1;
                assert!(offer
                    .response
                    .submit_offered(binding(1), sequence, Offered::WebLogin)
                    .is_err());
            }
            // Plain text is no answer to an offer, whatever it says.
            "text" => reply(offer, 1, "typed"),
            "nothing" => reply(offer, 1, ""),
            _ => {
                web.gdm.reset();
                choose(offer, 1, Offered::WebLogin);
            }
        }
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired {
                authenticated: false
            },
            "{case}"
        );
        if case != "reset" {
            assert_eq!(web.gdm.count("Reply"), 0, "{case}");
        }
        web.finish();
    }
}

/// The right PIN with what the request carried for SSSD echoed.
const PASSKEY_REPLY: &str = r#"{"authSelection": {"status": "Ok", "key1":
    {"pin": "4711", "kerberos": false, "cryptoChallenge": "challenge-1"}}}"#;

/// SSSD's request with a passkey, and with web login beside it.
fn passkey_request(connected: bool, web_timeout: Option<u64>) -> String {
    let mut request: serde_json::Value = match web_timeout {
        Some(timeout) => serde_json::from_str(&web_request(timeout)).unwrap(),
        None => serde_json::json!({"authSelection": {"mechanisms": {}, "priority": []}}),
    };
    request["authSelection"]["mechanisms"]["key1"] = serde_json::json!({
        "name": "Passkey", "role": "passkey",
        "initInstruction": "Insert your passkey", "keyConnected": connected,
        "pinPrompt": "Security key PIN", "pinAttempts": 2,
        "touchInstruction": "Touch security key",
        "kerberos": false, "cryptoChallenge": "challenge-1",
    });
    request.to_string()
}

/// The conversation's passkey, as SSSD offered it.
fn passkey_offer(ticket: &ConversationTicket, connected: bool) -> Challenge {
    let offer = challenge(ticket);
    let passkey = offer.passkey.as_ref().expect("a passkey");
    assert_eq!(passkey.key_connected, connected);
    assert_eq!(passkey.init_instruction, "Insert your passkey");
    assert_eq!(passkey.pin_prompt, "Security key PIN");
    assert_eq!(passkey.pin_attempts, 2);
    assert_eq!(passkey.touch_instruction, "Touch security key");
    offer
}

/// The PIN goes back once with SSSD's challenge echoed, and only GDM's
/// completion unlocks; the password beside it goes on.
#[test]
fn a_passkey_unlocks_only_with_the_right_pin() {
    let web = Web::start(Some(passkey_request(true, None)), true);
    // Never the web login's approval.
    web.approved.store(true, Ordering::SeqCst);
    let mut typed = conversation(&web.password, 1);
    for (request, pin, right) in [(2, "1234", false), (3, "4711", true)] {
        let mut ticket = conversation(&web.web, request);
        let offer = passkey_offer(&ticket, true);
        assert!(offer.web_login.is_none());
        assert!(ticket.try_outcome().is_none(), "an offer is no result");
        choose(offer, request, passkey_pin(pin));
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired {
                authenticated: right
            }
        );
    }
    assert_eq!(web.gdm.count("Reply"), 2);
    assert_eq!(web.gdm.count("Cancel"), 0);
    answer_password(&typed, 1, "right");
    assert!(outcome(&mut typed).authenticated());
    web.finish();
}

/// Nothing but a PIN for this request, with the key in, goes to GDM.
#[test]
fn a_cancelled_empty_stale_or_keyless_passkey_stays_locked() {
    for case in ["cancel", "empty", "stale", "no key"] {
        let connected = case != "no key";
        let web = Web::start(Some(passkey_request(connected, None)), true);
        web.approved.store(true, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, 1);
        let offer = passkey_offer(&ticket, connected);
        match case {
            "cancel" => {
                ticket.cancel();
                drop(offer);
            }
            "empty" => choose(offer, 1, passkey_pin("")),
            "stale" => {
                let sequence = offer.sequence + 1;
                assert!(offer
                    .response
                    .submit_offered(binding(1), sequence, passkey_pin("4711"))
                    .is_err());
            }
            _ => choose(offer, 1, passkey_pin("4711")),
        }
        assert!(!outcome(&mut ticket).authenticated(), "{case}");
        assert_eq!(web.gdm.count("Reply"), 0, "{case}");
        web.finish();
    }
}

/// One request with both offers both, and takes one answer, for either.
/// Web login's time ends web login alone.
#[test]
fn a_passkey_and_a_web_login_share_one_request_and_one_answer() {
    for (case, timeout, answer, unlocks) in [
        ("passkey", 0, "4711", true),
        ("web login", 0, "", true),
        ("passkey after the web login expired", 1, "4711", true),
        ("expired web login", 1, "", false),
        // Its limit cannot be kept: only the passkey is offered.
        ("passkey alone", u64::MAX, "4711", true),
    ] {
        let web = Web::start(Some(passkey_request(true, Some(timeout))), true);
        web.approved.store(true, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, 1);
        let offer = passkey_offer(&ticket, true);
        assert_eq!(offer.web_login.is_some(), timeout != u64::MAX, "{case}");
        let expires = offer.web_login.as_ref().and_then(|web| web.expires);
        if let Some(expires) = expires {
            std::thread::sleep(expires.saturating_duration_since(Instant::now()));
        }
        let answer = if answer.is_empty() {
            Offered::WebLogin
        } else {
            passkey_pin(answer)
        };
        choose(offer, 1, answer);
        assert_eq!(outcome(&mut ticket).authenticated(), unlocks, "{case}");
        assert_eq!(web.gdm.count("Reply"), usize::from(unlocks), "{case}");
        let begins = web
            .gdm
            .count("BeginVerificationForUser(gdm-switchable-auth");
        assert_eq!(begins, 1, "one conversation for both");
        web.finish();
    }
}

/// The right PIN for the second certificate, everything SSSD needs echoed.
const SMARTCARD_REPLY: &str = r#"{"authSelection": {"status": "Ok", "card:1":
    {"pin": "4711", "tokenName": "token-2", "moduleName": "module.so",
     "keyId": "key-2", "label": "label-2"}}}"#;

/// `json` with SSSD's smart card of two certificates added, the second one's
/// reader with its own keypad if `keypad`.
fn with_smartcard(json: &str, keypad: bool) -> String {
    let mut request: serde_json::Value = serde_json::from_str(json).unwrap();
    let certificate = |number: u32, keypad: bool| {
        let mut certificate = serde_json::json!({
            "tokenName": format!("token-{number}"), "moduleName": "module.so",
            "keyId": format!("key-{number}"), "label": format!("label-{number}"),
            "certInstruction": format!("Certificate {number}\nCN=Ada,O=Example"),
            "pinPrompt": format!("PIN {number}"),
        });
        if keypad {
            certificate["usesKeypad"] = true.into();
        }
        certificate
    };
    request["authSelection"]["mechanisms"]["card:1"] = serde_json::json!({
        "name": "Smartcard", "role": "smartcard",
        "certificates": [certificate(1, false), certificate(2, keypad)],
    });
    request.to_string()
}

const NOTHING: &str = r#"{"authSelection": {"mechanisms": {}, "priority": []}}"#;

/// The conversation's smart card, as SSSD offered it.
fn smartcard_offer(ticket: &ConversationTicket) -> Challenge {
    let offer = challenge(ticket);
    let certificates = offer.smartcard.as_ref().expect("a smart card");
    let shown: Vec<_> = certificates
        .iter()
        .map(|c| {
            (
                c.title.as_str(),
                c.subtitle.as_deref(),
                c.pin_prompt.as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("Ada", Some("Certificate 1 — Example"), "PIN 1"),
            ("Ada", Some("Certificate 2 — Example"), "PIN 2"),
        ]
    );
    offer
}

fn card_pin(certificate: usize, pin: &str) -> Offered {
    Offered::Smartcard {
        certificate,
        pin: AnswerText::new(pin.into()),
    }
}

/// The PIN goes back once, for the certificate chosen, and only GDM's
/// completion unlocks; the password beside it goes on.
#[test]
fn an_sssd_smart_card_unlocks_only_with_the_right_pin() {
    let web = Web::start(Some(with_smartcard(NOTHING, false)), true);
    web.approved.store(true, Ordering::SeqCst);
    let mut typed = conversation(&web.password, 1);
    for (request, certificate, pin, right) in [
        (2, 1, "1234", false),
        (3, 0, "4711", false),
        (4, 1, "4711", true),
    ] {
        let mut ticket = conversation(&web.web, request);
        let offer = smartcard_offer(&ticket);
        assert!(offer.web_login.is_none() && offer.passkey.is_none());
        assert!(ticket.try_outcome().is_none(), "an offer is no result");
        choose(offer, request, card_pin(certificate, pin));
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired {
                authenticated: right
            }
        );
    }
    assert_eq!(web.gdm.count("Reply"), 3);
    assert_eq!(web.gdm.count("Cancel"), 0);
    answer_password(&typed, 1, "right");
    assert!(outcome(&mut typed).authenticated());
    web.finish();
}

/// Nothing but the PIN of a certificate of this request goes to GDM: an empty
/// one only with a keypad, where it is no web login's Done.
#[test]
fn a_cancelled_empty_stale_or_wrong_certificate_answer_stays_locked() {
    for (case, keypad, answer, replies) in [
        ("cancel", false, None, 0),
        ("stale", false, Some(card_pin(1, "4711")), 0),
        ("empty", false, Some(card_pin(1, "")), 0),
        ("no such certificate", false, Some(card_pin(2, "4711")), 0),
        ("not offered", false, Some(passkey_pin("4711")), 0),
        ("typed beside a keypad", true, Some(card_pin(1, "4711")), 0),
        // The reader's own PIN decides, which this GDM refuses.
        ("keypad", true, Some(card_pin(1, "")), 1),
    ] {
        let web = Web::start(Some(with_smartcard(&web_request(0), keypad)), true);
        web.approved.store(true, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, 1);
        let offer = smartcard_offer(&ticket);
        assert_eq!(offer.smartcard.as_ref().unwrap()[1].uses_keypad, keypad);
        match answer {
            None => {
                ticket.cancel();
                drop(offer);
            }
            Some(answer) if case == "stale" => {
                let sequence = offer.sequence + 1;
                assert!(offer
                    .response
                    .submit_offered(binding(1), sequence, answer)
                    .is_err());
            }
            Some(answer) => choose(offer, 1, answer),
        }
        assert!(!outcome(&mut ticket).authenticated(), "{case}");
        assert_eq!(web.gdm.count("Reply"), replies, "{case}");
        if replies == 1 {
            let sent = web.gdm.log.lock().unwrap().join("\n");
            assert!(sent.contains(r#""usesKeypad":true"#) && sent.contains(r#""pin":"","#));
            assert!(!sent.contains("idp1"), "not the web login's Done");
        }
        web.finish();
    }
}

/// One request with all three offers all, and takes one answer, for any.
#[test]
fn a_smart_card_shares_one_request_and_one_answer_with_the_others() {
    for (case, answer) in [
        ("smart card", card_pin(1, "4711")),
        ("passkey", passkey_pin("4711")),
        ("web login", Offered::WebLogin),
    ] {
        let request = with_smartcard(&passkey_request(true, Some(0)), false);
        let web = Web::start(Some(request), true);
        web.approved.store(true, Ordering::SeqCst);
        let mut ticket = conversation(&web.web, 1);
        let offer = smartcard_offer(&ticket);
        assert!(offer.web_login.is_some() && offer.passkey.is_some());
        choose(offer, 1, answer);
        assert!(outcome(&mut ticket).authenticated(), "{case}");
        assert_eq!(web.gdm.count("Reply"), 1, "{case}");
        web.finish();
    }
}

/// `enable-smartcard-authentication` off: the compositor itself drops the
/// smart card, and declines the request when nothing else is left.
#[test]
fn the_smart_card_setting_drops_only_the_smart_card() {
    let web = Web::with_card_setting(Some(with_smartcard(&web_request(0), false)), true, false);
    let ticket = conversation(&web.web, 1);
    let offer = web_offer(&ticket);
    assert!(offer.smartcard.is_none());
    drop(offer);
    drop(ticket);
    web.finish();
    let web = Web::with_card_setting(Some(with_smartcard(NOTHING, false)), true, false);
    let mut typed = conversation(&web.password, 1);
    let mut ticket = conversation(&web.web, 2);
    assert_eq!(ticket_refusal(&mut ticket), Some(Refusal::Unavailable));
    assert_eq!(web.gdm.count("Reply") + web.gdm.count("Cancel"), 0);
    answer_password(&typed, 1, "right");
    assert!(outcome(&mut typed).authenticated());
    web.finish();
}

/// Without a web login to offer the service is left as it is: no `Cancel`,
/// which would stop the password too, and no second begin until GDM reset.
#[test]
fn an_unavailable_web_login_leaves_the_password_alone() {
    let password_only = r#"{"authSelection": {"mechanisms": {"password":
        {"role": "password", "prompt": "Password"}}, "priority": ["password"]}}"#;
    let oversized = web_request(0).replace("1234-5678", &"x".repeat(70_000));
    let unbounded = web_request(0).replace("1234-5678", &"x".repeat(300));
    let file = web_request(0).replace("https://idp.example", "file://");
    for (case, json) in [
        // pam_unix behind the switchable stack.
        ("plain PAM", None),
        ("no eidp", Some(password_only.to_owned())),
        (
            "a passkey without its prompt",
            Some(passkey_request(true, None).replace("Security key PIN", "")),
        ),
        (
            "a passkey with too long a prompt",
            Some(passkey_request(true, None).replace("Security key PIN", &"x".repeat(5000))),
        ),
        ("malformed", Some("{\"authSelection\": ".to_owned())),
        ("oversized", Some(oversized)),
        ("a long code", Some(unbounded)),
        ("no web address", Some(file)),
        // A limit that cannot be kept is never taken for no limit.
        ("a timeout past the clock", Some(web_request(u64::MAX))),
        ("a timeout past u64", Some(web_request("1e30"))),
        ("a negative timeout", Some(web_request(-1))),
        ("a timeout in words", Some(web_request("\"soon\""))),
    ] {
        let web = Web::start(json, true);
        let mut typed = conversation(&web.password, 1);
        let mut ticket = conversation(&web.web, 2);
        assert!(!outcome(&mut ticket).authenticated(), "{case}");
        assert_eq!(ticket.refusal(), Some(Refusal::Unavailable), "{case}");
        // GDM still runs what was left: no second one beside it.
        let mut again = conversation(&web.web, 3);
        assert_eq!(
            outcome(&mut again),
            Verification::Retired {
                authenticated: false
            }
        );
        let begins = || {
            web.gdm
                .count("BeginVerificationForUser(gdm-switchable-auth")
        };
        assert_eq!(begins(), 1, "{case}");
        assert_eq!(web.gdm.count("Cancel"), 0, "{case}");
        answer_password(&typed, 1, "right");
        assert!(outcome(&mut typed).authenticated(), "{case}");
        web.finish();
    }
}

/// GDM's `Reset` ends the conversation left behind, so the next begin asks
/// again.
#[test]
fn an_abandoned_web_login_begins_again_after_gdms_reset() {
    let web = Web::start(None, true);
    let mut typed = conversation(&web.password, 1);
    let mut ticket = conversation(&web.web, 2);
    assert!(!outcome(&mut ticket).authenticated());
    let begins = || {
        web.gdm
            .count("BeginVerificationForUser(gdm-switchable-auth")
    };
    assert_eq!(begins(), 1);
    typed.cancel();
    assert!(!outcome(&mut typed).authenticated());
    let mut ticket = conversation(&web.web, 3);
    assert_eq!(ticket_refusal(&mut ticket), Some(Refusal::Unavailable));
    assert_eq!(begins(), 2);
    web.finish();
}

/// With the setting off GDM is never asked for web login, and without GDM
/// there is no private helper for it.
#[test]
fn web_login_needs_the_setting_and_gdm() {
    let web = Web::start(Some(web_request(0)), false);
    let mut typed = conversation(&web.password, 1);
    let mut ticket = conversation(&web.web, 2);
    assert!(!outcome(&mut ticket).authenticated());
    assert_eq!(ticket.refusal(), Some(Refusal::Unavailable));
    assert_eq!(web.gdm.count("BeginVerificationForUser(gdm-switchable"), 0);
    answer_password(&typed, 1, "right");
    assert!(outcome(&mut typed).authenticated());
    web.finish();

    let gdm = FakeGdm::start(true, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_switchable(&gdm.manager, false, || true);
    let web = backend(Reauth::web_login(source), &helpers);
    let mut ticket = conversation(&web, 1);
    assert!(!outcome(&mut ticket).authenticated());
    assert_eq!(ticket.refusal(), Some(Refusal::Unavailable));
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    web.shutdown();
}

/// JSON on the password's service has no handler: that conversation fails
/// instead of waiting for an answer nobody can give.
#[test]
fn a_json_request_on_another_service_fails_its_conversation() {
    let card = Card {
        json: Some(("gdm-password", web_request(0))),
        ..Card::default()
    };
    let gdm = FakeGdm::with_card(false, right_password(), card);
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_switchable(&gdm.manager, true, || true);
    let backend = backend(Reauth::password(source), &helpers);
    let mut ticket = conversation(&backend, 1);
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    assert!(gdm.logged("Cancel"));
    assert_eq!(gdm.count("Reply") + gdm.count("AnswerQuery"), 0);
    backend.shutdown();
}

const CERTIFICATES: [(&str, &str); 2] = [
    // Not sorted: GDM's order is kept.
    ("cert-2", "Ada (Signing)"),
    ("cert-1", "Ada (Authentication)"),
];

fn right_pin() -> Check {
    Arc::new(|service, _, answer| service == "gdm-smartcard" && answer == "4711")
}

/// `text` as the answer to the one question of `query`.
fn reply(query: Challenge, request: u64, text: &str) {
    let sequence = query.sequence;
    query
        .response
        .submit(
            binding(request),
            sequence,
            vec![Answer {
                index: 0,
                text: Some(AnswerText::new(text.into())),
            }],
        )
        .unwrap();
}

/// Answer one of the mechanisms offered together.
fn choose(offer: Challenge, request: u64, offered: Offered) {
    let sequence = offer.sequence;
    offer
        .response
        .submit_offered(binding(request), sequence, offered)
        .unwrap();
}

fn passkey_pin(pin: &str) -> Offered {
    Offered::Passkey(AnswerText::new(pin.into()))
}

/// The conversation's choice list.
fn offered(ticket: &ConversationTicket) -> Challenge {
    let list = challenge(ticket);
    assert_eq!(list.messages.len(), 1);
    assert_eq!(list.messages[0].text, "Select a certificate");
    let expected = CERTIFICATES.map(|(key, label)| (key.to_owned(), label.to_owned()));
    assert_eq!(list.choices.as_deref(), Some(&expected[..]));
    list
}

/// GDM's choice list: the chosen certificate goes back with `SelectChoice`,
/// then the PIN is a question of its own and only it unlocks.
#[test]
fn a_certificate_is_chosen_from_gdms_list_before_the_pin() {
    let gdm = FakeGdm::with_card(false, right_pin(), Card::offering(&CERTIFICATES));
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::smartcard(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    for (request, pin, authenticated) in [(1, "cert-1", false), (2, "4711", true)] {
        let mut ticket = conversation(&backend, request);
        reply(offered(&ticket), request, "cert-1");
        let query = challenge(&ticket);
        assert_eq!(query.messages[0].style, Style::Secret);
        assert_eq!(query.messages[0].text, "Smartcard PIN: ");
        assert_eq!(query.choices, None);
        reply(query, request, pin);
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired { authenticated }
        );
        // One selection and one answer: neither went as the other.
        assert_eq!(
            gdm.count("SelectChoice(gdm-smartcard, cert-1)"),
            request as usize
        );
        assert_eq!(gdm.count("AnswerQuery(gdm-smartcard)"), request as usize);
    }
    assert_eq!(gdm.count("SelectChoice"), 2);
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    backend.shutdown();
}

/// While the list is out nothing but one of its keys, for this question,
/// goes to GDM; everything else ends locked, and the next attempt works.
#[test]
fn an_open_choice_list_stays_locked_without_an_offered_key() {
    let gdm = FakeGdm::with_card(false, right_pin(), Card::offering(&CERTIFICATES));
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::smartcard(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    for (request, case) in (1..).zip(["unoffered", "stale", "cancel", "reset"]) {
        let mut ticket = conversation(&backend, request);
        let list = offered(&ticket);
        match case {
            // The right PIN is no certificate either.
            "unoffered" => reply(list, request, "4711"),
            "stale" => {
                let sequence = list.sequence + 1;
                let answer = Answer {
                    index: 0,
                    text: Some(AnswerText::new("cert-1".into())),
                };
                assert!(list
                    .response
                    .submit(binding(request), sequence, vec![answer])
                    .is_err());
            }
            "cancel" => {
                ticket.cancel();
                drop(list);
            }
            // GDM ends the session's conversations by itself. The shell's
            // choice, too late, reaches a conversation that is over.
            _ => {
                gdm.reset();
                reply(list, request, "cert-1");
            }
        }
        assert_eq!(
            outcome(&mut ticket),
            Verification::Retired {
                authenticated: false
            },
            "{case}"
        );
        assert_eq!(gdm.count("AnswerQuery"), 0, "{case}");
        if case != "reset" {
            assert_eq!(gdm.count("SelectChoice"), 0, "{case}");
            assert_eq!(gdm.count("Cancel"), request as usize, "{case}");
        }
    }
    let mut ticket = conversation(&backend, 9);
    reply(offered(&ticket), 9, "cert-2");
    reply(challenge(&ticket), 9, "4711");
    assert!(outcome(&mut ticket).authenticated());
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    backend.shutdown();
}

/// A list without choices cannot be answered: GDM's conversation is
/// cancelled and the attempt fails, never waits.
#[test]
fn an_empty_choice_list_fails_the_conversation() {
    let gdm = FakeGdm::with_card(false, right_pin(), Card::offering(&[]));
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::smartcard(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let mut ticket = conversation(&backend, 1);
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    assert!(gdm.logged("Cancel"));
    assert_eq!(gdm.count("SelectChoice") + gdm.count("AnswerQuery"), 0);
    backend.shutdown();
}

/// A GDM without the extensions offers no list; the card's PIN is asked and
/// unlocks as before.
#[test]
fn a_gdm_without_extensions_still_verifies() {
    let card = Card {
        older_gdm: true,
        ..Card::offering(&CERTIFICATES)
    };
    let gdm = FakeGdm::with_card(false, right_pin(), card);
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::smartcard(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let mut ticket = conversation(&backend, 1);
    let query = challenge(&ticket);
    assert_eq!(query.messages[0].text, "Smartcard PIN: ");
    assert_eq!(query.choices, None);
    reply(query, 1, "4711");
    assert!(outcome(&mut ticket).authenticated());
    assert_eq!(helpers.load(Ordering::SeqCst), 0, "the private helper ran");
    backend.shutdown();
}

#[test]
fn without_gdm_the_private_helper_runs_and_a_gdm_session_never_does() {
    let missing = tempfile::tempdir().unwrap();
    let nowhere = format!("unix:path={}", missing.path().join("none").display());
    let refusing = FakeGdm::start(true, right_password());
    let single = |source: Arc<Source>, helpers: &Arc<AtomicUsize>| {
        let backend = backend(Reauth::password(source), helpers);
        let mut ticket = backend
            .begin(
                "tuna-lock".into(),
                user(),
                Secret("right".into()),
                Cancellation::default(),
            )
            .unwrap();
        let result = match ticket.initial() {
            Initial::Finished(result) => result,
            Initial::Pending => panic!("no result in time"),
        };
        backend.shutdown();
        result
    };
    // No GDM at all, or a GDM that did not start this session: the
    // private helper runs (this fixture's factory fails it closed).
    for source in [
        Source::with_manager(&nowhere, false),
        Source::with_manager(&refusing.manager, false),
    ] {
        let helpers = Arc::new(AtomicUsize::new(0));
        assert_eq!(single(source, &helpers), Verification::Unretired);
        assert_eq!(helpers.load(Ordering::SeqCst), 1);
    }
    assert!(refusing.logged(&format!("OpenReauthenticationChannel({})", user())));
    // A session GDM started is refused when its channel does not open.
    for source in [
        Source::with_manager(&nowhere, true),
        Source::with_manager(&refusing.manager, true),
    ] {
        let helpers = Arc::new(AtomicUsize::new(0));
        assert_eq!(
            single(source, &helpers),
            Verification::Retired {
                authenticated: false
            }
        );
        assert_eq!(helpers.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn dismissing_the_lock_dialog_cancels_gdm_verification() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::password(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let mut ticket = conversation(&backend, 1);
    let info = challenge(&ticket);
    let sequence = info.sequence;
    info.response
        .submit(
            binding(1),
            sequence,
            vec![Answer {
                index: 0,
                text: None,
            }],
        )
        .unwrap();
    let query = challenge(&ticket);
    assert_eq!(query.messages[0].style, Style::Secret);
    // The shell's CancelVerification: the runtime cancels the ticket and
    // drops the unanswered question.
    ticket.cancel();
    drop(query);
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    assert!(gdm.logged("Cancel"), "GDM's verification was not cancelled");
    assert!(!gdm
        .log
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.starts_with("AnswerQuery")));
    // The admission is free again: a new conversation begins.
    let mut again = conversation(&backend, 2);
    answer_password(&again, 2, "right");
    assert_eq!(
        outcome(&mut again),
        Verification::Retired {
            authenticated: true
        }
    );
    backend.shutdown();
}

#[test]
fn password_and_fingerprint_share_one_reauthentication_channel() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let mut scan = conversation(&fingerprint, 7);
    let cue = challenge(&scan);
    assert_eq!(cue.messages[0].style, Style::Info);
    assert_eq!(
        cue.messages[0].text,
        "Place your finger on the fingerprint reader"
    );
    let sequence = cue.sequence;
    cue.response
        .submit(
            binding(7),
            sequence,
            vec![Answer {
                index: 0,
                text: None,
            }],
        )
        .unwrap();
    let mut typed = conversation(&password, 8);
    answer_password(&typed, 8, "right");
    assert_eq!(
        outcome(&mut typed),
        Verification::Retired {
            authenticated: true
        }
    );
    // One channel carried both services; the fingerprint one never saw
    // the password conversation's completion as its own.
    assert_eq!(gdm.channels.load(Ordering::SeqCst), 1);
    assert!(gdm.logged(&format!(
        "BeginVerificationForUser(gdm-fingerprint, {})",
        user()
    )));
    assert!(scan.try_outcome().is_none());
    scan.cancel();
    assert_eq!(
        outcome(&mut scan),
        Verification::Retired {
            authenticated: false
        }
    );
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    password.shutdown();
    fingerprint.shutdown();
}

/// The attempt that follows a cancelled one goes out only after GDM's
/// reset of the cancel, so the reset does not stop it.
#[test]
fn a_password_after_a_cancelled_fingerprint_waits_for_gdms_reset() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let mut scan = conversation(&fingerprint, 7);
    let cue = challenge(&scan);
    assert_eq!(cue.messages[0].style, Style::Info);
    scan.cancel();
    drop(cue);
    assert!(gdm.logged("Cancel"), "GDM's verification was not cancelled");
    let mut typed = conversation(&password, 8);
    answer_password(&typed, 8, "right");
    assert_eq!(
        outcome(&mut typed),
        Verification::Retired {
            authenticated: true
        }
    );
    assert_eq!(
        outcome(&mut scan),
        Verification::Retired {
            authenticated: false
        }
    );
    assert_eq!(gdm.channels.load(Ordering::SeqCst), 1);
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    password.shutdown();
    fingerprint.shutdown();
}

/// GDM's reset of a cancel ends every attempt already sent on the
/// channel: the password conversation begun before the fingerprint's
/// cancel does not unlock, even with the right answer.
#[test]
fn a_cancel_ends_every_attempt_already_sent_on_the_channel() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let mut typed = conversation(&password, 8);
    assert!(gdm.logged(&format!(
        "BeginVerificationForUser(gdm-password, {})",
        user()
    )));
    let mut scan = conversation(&fingerprint, 7);
    let cue = challenge(&scan);
    scan.cancel();
    drop(cue);
    assert_eq!(
        outcome(&mut scan),
        Verification::Retired {
            authenticated: false
        }
    );
    answer_password(&typed, 8, "right");
    assert_eq!(
        outcome(&mut typed),
        Verification::Retired {
            authenticated: false
        }
    );
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    password.shutdown();
    fingerprint.shutdown();
}

/// Three wrong passwords back to back, as the lock screen sends them under
/// `pam_faillock` (V-LOCK-FAILLOCK), each alone or beside a fingerprint
/// conversation the shell cancels at a seeded random point relative to it:
/// before the password begins, between its begin and its answer, or between
/// its answer and its result. Every wrong password is refused in time, never
/// unlocks and never hangs: alone or after the cancel's `Reset`, with
/// GDM's own refusal; else with that refusal or the reset ending it (as
/// `a_cancel_ends_every_attempt_already_sent_on_the_channel`). The right
/// password then unlocks: no stale result or reset leaks into it. The seed
/// is printed; `TUNA_GDM_REAUTH_SEED` replays one.
#[test]
fn consecutive_wrong_passwords_are_each_refused_as_their_own() {
    let seed = std::env::var("TUNA_GDM_REAUTH_SEED")
        .ok()
        .and_then(|seed| seed.parse::<u64>().ok())
        .unwrap_or_else(|| {
            u64::from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .subsec_nanos(),
            ) | 1
        });
    eprintln!("gdm_reauth: TUNA_GDM_REAUTH_SEED={seed}");
    let mut state = seed;
    let mut next = |bound: u64| {
        // xorshift64: reproducible from the printed seed.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let cancel = |(mut scan, cue): (ConversationTicket, Challenge), pause: Duration| {
        std::thread::sleep(pause);
        scan.cancel();
        drop(cue);
        assert_eq!(
            outcome(&mut scan),
            Verification::Retired {
                authenticated: false
            }
        );
    };
    for request in [2, 4, 6] {
        let ordering = next(4);
        let pause = Duration::from_millis(next(40));
        let mut scan = (ordering > 0).then(|| {
            let scan = conversation(&fingerprint, request + 100);
            let cue = challenge(&scan);
            (scan, cue)
        });
        if ordering == 1 {
            cancel(scan.take().unwrap(), pause);
        }
        let mut typed = conversation(&password, request);
        if ordering == 2 {
            cancel(scan.take().unwrap(), pause);
        }
        answer_password(&typed, request, "wrong");
        if let Some(scan) = scan.take() {
            cancel(scan, pause);
        }
        let context = format!("wrong password {request}, ordering {ordering}, seed {seed}");
        assert_eq!(
            outcome(&mut typed),
            Verification::Retired {
                authenticated: false
            },
            "{context}"
        );
        if ordering <= 1 {
            assert_eq!(typed.refusal(), Some(Refusal::Failed), "{context}");
        } else {
            assert!(
                matches!(typed.refusal(), None | Some(Refusal::Failed)),
                "{context}: {:?}",
                typed.refusal()
            );
        }
    }
    let mut right = conversation(&password, 8);
    answer_password(&right, 8, "right");
    assert_eq!(
        outcome(&mut right),
        Verification::Retired {
            authenticated: true
        },
        "the right password after three refusals, seed {seed}"
    );
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    password.shutdown();
    fingerprint.shutdown();
}

/// Entries `faillock` lists for `user` in `dir`.
fn tally(dir: &Path, user: &str) -> usize {
    let output = Command::new("faillock")
        .args(["--dir", &dir.display().to_string(), "--user", user])
        .output()
        .expect("faillock (libpam-modules-bin)");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_digit()))
        .count()
}

#[test]
fn gdm_reauthentication_applies_pam_faillock() {
    if std::env::var_os(CHILD).is_some() {
        return faillock_child();
    }
    if ![WRAPPER, MATRIX, FAILLOCK]
        .iter()
        .all(|path| Path::new(path).exists())
    {
        assert!(
            std::env::var_os("TUNA_REQUIRE_PAM_WRAPPER").is_none(),
            "pam_wrapper and pam_faillock are required here but missing"
        );
        eprintln!("gdm_reauth: pam_wrapper or pam_faillock not installed, skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let passdb = dir.path().join("passdb");
    std::fs::write(&passdb, format!("{}:right:gdm-password\n", user())).unwrap();
    let tally_dir = dir.path().join("faillock");
    std::fs::create_dir(&tally_dir).unwrap();
    let services = dir.path().join("services");
    std::fs::create_dir(&services).unwrap();
    // The stack GDM's worker runs for gdm-password with faillock enabled
    // (authselect with-faillock, Arch's system-auth): deny=3. The tally is
    // writable, as GDM's root worker finds /var/run/faillock.
    let faillock = |phase: &str| {
        format!(
            "{FAILLOCK} {phase} dir={} deny=3 unlock_time=600",
            tally_dir.display()
        )
    };
    std::fs::write(
        services.join("gdm-password"),
        format!(
            "auth required {}\n\
             auth [success=1 default=bad] {MATRIX} passdb={p}\n\
             auth [default=die] {}\n\
             auth sufficient {}\n\
             account required {FAILLOCK} dir={t}\n\
             account required {MATRIX} passdb={p}\n",
            faillock("preauth"),
            faillock("authfail"),
            faillock("authsucc"),
            p = passdb.display(),
            t = tally_dir.display(),
        ),
    )
    .unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "gdm_reauthentication_applies_pam_faillock",
            "--nocapture",
        ])
        .env(CHILD, &tally_dir)
        .env("LD_PRELOAD", WRAPPER)
        .env("PAM_WRAPPER", "1")
        .env("PAM_WRAPPER_SERVICE_DIR", &services)
        .status()
        .unwrap();
    assert!(status.success(), "child faillock checks failed");
}

fn faillock_child() {
    let tally_dir = PathBuf::from(std::env::var_os(CHILD).unwrap());
    // The fixture's worker runs the real stack, as GDM's root worker does.
    let gdm = FakeGdm::start(false, Arc::new(tuna_compositor::pam::authenticate));
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::password(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let attempt = |request: u64, password: &str| {
        let mut ticket = conversation(&backend, request);
        answer_password(&ticket, request, password);
        outcome(&mut ticket).authenticated()
    };
    for request in 1..=3 {
        assert!(!attempt(request, "wrong"));
    }
    // deny=3: the right password no longer unlocks, and the three
    // failures are on record where faillock reads them.
    assert!(
        !attempt(4, "right"),
        "the right password unlocked after deny=3"
    );
    assert_eq!(tally(&tally_dir, &user()), 3);
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    // An administrator's reset lets the right password unlock again.
    let reset = Command::new("faillock")
        .args([
            "--dir",
            &tally_dir.display().to_string(),
            "--user",
            &user(),
            "--reset",
        ])
        .status()
        .unwrap();
    assert!(reset.success());
    assert!(attempt(5, "right"));
    backend.shutdown();
}

/// How long GDM took for one step on a machine whose memory was full.
const SLOW: Duration = Duration::from_secs(6);

/// GDM is slow at one step of a password conversation: the right password
/// still unlocks, and nothing is begun twice.
fn unlocks_with_slow(method: &'static str) {
    let gdm = FakeGdm::with_card(false, right_password(), Card::slow(&[(method, SLOW)]));
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::password(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let mut ticket = conversation(&backend, 1);
    answer_password(&ticket, 1, "right");
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: true
        }
    );
    assert_eq!(gdm.count("OpenReauthenticationChannel"), 1);
    assert_eq!(gdm.count("BeginVerificationForUser"), 1);
    assert_eq!(gdm.count("Cancel"), 0);
    backend.shutdown();
}

#[test]
fn a_gdm_slow_to_open_its_channel_still_unlocks() {
    unlocks_with_slow("OpenReauthenticationChannel");
}

#[test]
fn a_gdm_slow_to_begin_still_unlocks() {
    unlocks_with_slow("BeginVerificationForUser");
}

#[test]
fn a_gdm_slow_to_take_the_answer_still_unlocks() {
    unlocks_with_slow("AnswerQuery");
}

/// Escape while GDM is slow to open the channel: the attempt ends at once
/// and never begins.
#[test]
fn a_cancel_does_not_wait_for_a_slow_channel() {
    let slow = Card::slow(&[("OpenReauthenticationChannel", Duration::from_secs(4))]);
    let gdm = FakeGdm::with_card(false, right_password(), slow);
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::password(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let mut ticket = conversation(&backend, 1);
    assert!(gdm.logged(&format!("OpenReauthenticationChannel({})", user())));
    let canceled = Instant::now();
    ticket.cancel();
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    assert!(canceled.elapsed() < Duration::from_secs(2));
    // GDM opens it after all: nothing uses it.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(gdm.count("BeginVerificationForUser"), 0);
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    backend.shutdown();
}

/// Escape while GDM is slow to begin: GDM may still begin, so it is told to
/// cancel, and the next attempt goes out after that cancel's reset.
#[test]
fn a_begin_cancelled_before_gdm_answered_it_is_cancelled_there_too() {
    let slow = Card::slow(&[("BeginVerificationForUser", Duration::from_secs(2))]);
    let gdm = FakeGdm::with_card(false, right_password(), slow);
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    // Fingerprint holds the channel open across the password's attempts.
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let scan = conversation(&fingerprint, 7);
    let cue = challenge(&scan);
    let mut ticket = conversation(&password, 1);
    std::thread::sleep(Duration::from_secs(1));
    ticket.cancel();
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    let log = gdm.log.lock().unwrap().clone();
    let begin = format!("BeginVerificationForUser(gdm-password, {})", user());
    let begun = log.iter().position(|entry| *entry == begin);
    let cancelled = log.iter().position(|entry| entry == "Cancel");
    assert!(begun.is_some() && begun < cancelled, "{log:?}");
    let mut again = conversation(&password, 2);
    answer_password(&again, 2, "right");
    assert_eq!(
        outcome(&mut again),
        Verification::Retired {
            authenticated: true
        }
    );
    // Not before the second attempt: dropping the cue ends the fingerprint
    // attempt, whose own `Cancel` could then stop the password's.
    drop(cue);
    password.shutdown();
    fingerprint.shutdown();
}

/// A conversation that GDM's reset already ended sends no `Cancel` of its
/// own when it stops later: that one would end the attempts begun since.
#[test]
fn a_conversation_ended_by_a_reset_cancels_nothing_begun_since() {
    let gdm = FakeGdm::start(false, right_password());
    let helpers = Arc::new(AtomicUsize::new(0));
    let source = Source::with_manager(&gdm.manager, true);
    let password = backend(Reauth::password(source.clone()), &helpers);
    let fingerprint = backend(Reauth::fingerprint(source), &helpers);
    let mut scan = conversation(&fingerprint, 7);
    let cue = challenge(&scan);
    let mut ticket = conversation(&password, 1);
    let welcome = challenge(&ticket);
    ticket.cancel();
    drop(welcome);
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    // The fingerprint conversation stops only once the next attempt began.
    let mut again = conversation(&password, 2);
    let begin = format!("BeginVerificationForUser(gdm-password, {})", user());
    let deadline = Instant::now() + Duration::from_secs(10);
    while gdm.count(&begin) < 2 {
        assert!(Instant::now() < deadline, "no second begin");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(cue);
    assert_eq!(
        outcome(&mut scan),
        Verification::Retired {
            authenticated: false
        }
    );
    assert_eq!(gdm.count("Cancel"), 1);
    answer_password(&again, 2, "right");
    assert_eq!(
        outcome(&mut again),
        Verification::Retired {
            authenticated: true
        }
    );
    password.shutdown();
    fingerprint.shutdown();
}

/// Opening, beginning and the first question share one wait: a GDM that
/// never gets there ends the attempt when that wait ends.
#[test]
fn a_gdm_that_never_answers_is_given_up_at_the_deadline() {
    let slow = Card::slow(&[("OpenReauthenticationChannel", Duration::from_secs(60))]);
    let gdm = FakeGdm::with_card(false, right_password(), slow);
    let helpers = Arc::new(AtomicUsize::new(0));
    let backend = backend(
        Reauth::password(Source::with_manager(&gdm.manager, true)),
        &helpers,
    );
    let started = Instant::now();
    let mut ticket = backend
        .begin_conversation(
            "tuna-lock".into(),
            user(),
            binding(1),
            Policy {
                backend_phase: Duration::from_secs(1),
                total: Duration::from_secs(900),
            },
            Cancellation::default(),
        )
        .unwrap();
    assert_eq!(
        outcome(&mut ticket),
        Verification::Retired {
            authenticated: false
        }
    );
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(900) && took < Duration::from_secs(4));
    assert_eq!(helpers.load(Ordering::SeqCst), 0);
    backend.shutdown();
}
