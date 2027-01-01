//! Lock-screen verification through GDM's reauthentication channel, as
//! GNOME Shell 51's unlock dialog verifies (`js/gdm/userVerifier.js`:
//! `Gdm.Client.open_reauthentication_channel`, then the channel's
//! `UserVerifier`). When GDM started the session, the lock screen's PAM
//! conversations run in GDM's session worker on GDM's own services
//! (`gdm-password`, `gdm-fingerprint`, `gdm-smartcard`, and for web login
//! `gdm-switchable-auth`), so the system's
//! PAM policy applies to an unlock exactly as it applies to a login. Without
//! GDM the private helper ([`crate::pam_backend`]) runs the `tuna-lock`
//! services as before.
//!
//! Selection ([`select`]): an opened channel is used. When none opens,
//! a session GDM started (its logind `Service` is a `gdm-*` PAM service)
//! refuses the attempt, as GNOME's unlock dialog cannot verify without
//! its channel; any other session uses the private helper.
//!
//! One channel serves every conversation of the session at a time (GDM's
//! session object relays to one verifier connection, and GNOME runs the
//! password and fingerprint services side by side on it): the password,
//! fingerprint and web login backends share it through [`Source`] and each reads
//! only its own service's signals. The system-bus questions (GDM's
//! manager, logind) go over zbus, as the compositor's other system-bus
//! clients do: GDBus serializes every connection of the process behind
//! one lock, which GSettings' dconf worker holds while it autolaunches a
//! session bus, so a GDBus lookup could stall an attempt for seconds
//! where GDM does not even run. The channel's own traffic runs on one
//! private GLib thread; a backend's creator thread waits for its events,
//! bounded by the conversation's deadlines and its cancellation.
//!
//! Calls on a channel go out one at a time, and after a `Cancel` GDM took
//! nothing goes out until GDM's `Reset` (or the channel's close), as the
//! greeter orders its own ([`Gate`]).
//!
//! Of GDM's extensions a channel enables the choice list: a PAM module may
//! then offer a list (`pam_sss`, the certificates of a smart card), relayed
//! as one question whose answer is one of its keys and goes back with
//! `SelectChoice`. While `org.gnome.login-screen
//! enable-switchable-authentication` is on it enables `CustomJSON` too, for
//! web login, the passkey and SSSD's smart card: `gdm-switchable-auth` then
//! runs beside the password, and of the mechanisms SSSD offers there
//! (`auth-mechanisms`) the lock relays `eidp`, `passkey` and `smartcard` (the
//! last while `enable-smartcard-authentication` is on), of which one is
//! answered. A service with nothing to offer is left
//! ([`Conversation::abandon`]), never cancelled, because `Cancel` would stop
//! the password too. JSON on any other service has no handler and fails that
//! conversation. A GDM without the extensions verifies as before, without
//! lists and web login.

use std::collections::HashMap;
use std::future::Future;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, LazyLock, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use gio::glib;
use tuna_gdm::sssd::{Certificate, Passkey, Smartcard, WebLogin};
use tuna_gdm::{Call, Signal};

use crate::pam_cancel::Cancellation;
use crate::pam_helper::{Message, Refusal, Style};

/// GDM's password service, which the lock's password conversation runs.
pub const PASSWORD_SERVICE: &str = "gdm-password";
/// GDM's fingerprint service, which the lock's fingerprint conversation runs.
pub const FINGERPRINT_SERVICE: &str = "gdm-fingerprint";
/// GDM's smart-card service, which the lock's smart-card conversation runs.
pub const SMARTCARD_SERVICE: &str = "gdm-smartcard";
/// The service for a passkey added on this computer, which the lock's passkey
/// conversation runs.
pub const PASSKEY_SERVICE: &str = tuna_login_passkeys::SERVICE;
/// GDM's service for SSSD's mechanisms, which the lock's web login, passkey
/// and SSSD smart card run.
pub const WEB_LOGIN_SERVICE: &str = tuna_gdm::sssd::SERVICE;
/// Bound on GDM's reply to a `Cancel`, on its `Reset` after it, and on each
/// question to logind.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest one step of an attempt waits for GDM: opening the channel,
/// beginning, answering. The attempt's own deadline ([`Limit`]) may be
/// sooner. GDM can take over 5 s to answer when memory is full, and giving
/// up on it then loses the password that was typed.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a wait for GDM looks at the attempt's cancellation.
const CANCEL_CHECK: Duration = Duration::from_millis(50);
/// The extensions the lock always handles.
const EXTENSIONS: &[&str] = &[tuna_gdm::CHOICE_LIST];
/// Those it handles while switchable authentication is on: SSSD's
/// mechanisms, of which it offers web login, the passkey and the smart card.
/// With the setting off GDM must not offer them to its PAM modules.
const SWITCHABLE_EXTENSIONS: &[&str] = &[tuna_gdm::CHOICE_LIST, tuna_gdm::CUSTOM_JSON];
/// Signals one conversation may have queued before it reads them.
const QUEUE: usize = 64;

/// How long a step may wait for GDM: until a deadline, and no longer than
/// its attempt wants it.
#[derive(Clone, Copy)]
pub(crate) struct Limit<'a> {
    cancel: Option<&'a Cancellation>,
    deadline: Instant,
}

impl<'a> Limit<'a> {
    /// A step of the attempt `cancel` stops, which ends at `deadline`.
    pub(crate) fn attempt(cancel: &'a Cancellation, deadline: Instant) -> Self {
        Self {
            cancel: Some(cancel),
            deadline: deadline.min(Instant::now() + STEP_TIMEOUT),
        }
    }

    /// A step nothing cancels.
    fn after(timeout: Duration) -> Self {
        Self {
            cancel: None,
            deadline: Instant::now() + timeout,
        }
    }

    fn is_canceled(&self) -> bool {
        self.cancel.is_some_and(Cancellation::is_canceled)
    }

    /// The time left; `None` once it passed or the attempt was cancelled.
    fn left(&self) -> Option<Duration> {
        if self.is_canceled() {
            return None;
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
    }
}

/// Why a call to GDM did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    /// GDM said no, or the call was never made.
    Refused(String),
    /// The call went out and nothing came back in time, or its attempt was
    /// cancelled first. GDM may still act on it.
    Unanswered,
}

impl From<&str> for Failed {
    fn from(reason: &str) -> Self {
        Self::Refused(reason.to_owned())
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(reason) => f.write_str(reason),
            Self::Unanswered => f.write_str("no answer in time"),
        }
    }
}

/// Where the attempt runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// GDM's session worker, over the opened channel.
    Gdm,
    /// The private helper on the `tuna-lock` services.
    Helper,
    /// Nothing: a GDM session whose channel did not open.
    Refuse,
}

/// The backend for one attempt: GDM whenever its channel opened, else
/// the private helper, except in a session GDM started.
pub fn select(started_by_gdm: bool, channel_opened: bool) -> Selection {
    match (channel_opened, started_by_gdm) {
        (true, _) => Selection::Gdm,
        (false, true) => Selection::Refuse,
        (false, false) => Selection::Helper,
    }
}

/// Whether logind's `Service` for the session (the PAM service that
/// opened it) is one of GDM's: `gdm-password`, `gdm-autologin`,
/// `gdm-fingerprint`, `gdm-smartcard`.
pub fn started_by_gdm(logind_service: Option<&str>) -> bool {
    logind_service.is_some_and(|service| service.starts_with("gdm-") && service.len() > 4)
}

/// One event of a conversation's service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Signal(Signal),
    /// The channel closed (GDM went away or the connection failed).
    Closed,
}

/// What a conversation does with an event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Relay one message to the runtime (and answer a question with GDM's
    /// `AnswerQuery`).
    Relay(Message),
    /// Relay a choice list and answer with GDM's `SelectChoice`.
    Choose {
        prompt: String,
        choices: Vec<(String, String)>,
    },
    /// Offer SSSD's web login, its passkey and its smart card, those that are
    /// there (at least one), and answer one of them with its `JsonReply` once
    /// the user is done.
    Offer {
        web_login: Option<WebLogin>,
        passkey: Option<Box<Passkey>>,
        smartcard: Option<Smartcard>,
    },
    /// The service has nothing to offer this user: leave it, quietly and
    /// without a `Cancel`.
    Decline,
    /// Nothing can answer GDM's question: cancel its conversation, which
    /// ends as a failure.
    Abort,
    /// The conversation ended.
    Finish(Finish),
}

/// How GDM ended a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    /// `VerificationComplete` for this service.
    Complete,
    /// `VerificationFailed` or `ServiceUnavailable`, classed as GDM's
    /// worker classed the PAM result.
    Refused(Refusal),
    /// The conversation stopped without a result (reset, stopped, closed).
    Ended,
}

/// GDM's signals for one service, mapped onto the relay's PAM messages
/// (`gdm-session-worker.c`: `PAM_TEXT_INFO` is `Info`, `PAM_ERROR_MSG` is
/// `Problem`, `PAM_PROMPT_ECHO_ON` is `InfoQuery`, `PAM_PROMPT_ECHO_OFF` is
/// `SecretInfoQuery`). GDM reports a failed conversation as a problem
/// carrying its generic message, then `VerificationFailed`
/// (`report_and_stop_conversation`); the runtime words that failure
/// itself, so a generic message directly before the failure is held back
/// and only classifies it.
pub(crate) struct Mapper {
    service: String,
    held: Option<String>,
    /// The web login service's offer went out.
    offered: bool,
    /// `enable-smartcard-authentication`, asked for each request of SSSD's.
    smartcard: Setting,
}

/// A login-screen setting, read afresh each time.
type Setting = Arc<dyn Fn() -> bool + Send + Sync>;

/// Whether the shell can be sent this smart card's certificates.
fn smartcard_fits(card: &Smartcard) -> bool {
    let certificates: Vec<_> = card
        .certificates
        .iter()
        .zip(0..)
        .map(|(certificate, sequence)| {
            let (title, subtitle) = certificate.title_and_subtitle();
            tuna_shell_control::SmartcardCertificate {
                sequence,
                title,
                subtitle,
                pin_prompt: certificate.pin_prompt.clone(),
                uses_keypad: certificate.uses_keypad,
            }
        })
        .collect();
    tuna_shell_control::sssd_smartcard_valid(&certificates)
}

impl Mapper {
    pub(crate) fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            held: None,
            offered: false,
            smartcard: Arc::new(|| false),
        }
    }

    /// The mapper of SSSD's mechanisms, which offers the smart card while
    /// `setting` is on.
    fn with_smartcard(mut self, setting: Setting) -> Self {
        self.smartcard = setting;
        self
    }

    fn generic(&self, text: &str) -> bool {
        use crate::runtime::auth::{
            ACCOUNT_EXPIRED, FINGERPRINT_FAILED, PASSWORD_FAILED, SMARTCARD_FAILED,
            WEB_LOGIN_FAILED,
        };
        // The text GDM has for a service it has no words for.
        if [WEB_LOGIN_SERVICE, PASSKEY_SERVICE].contains(&self.service.as_ref())
            && text == WEB_LOGIN_FAILED
        {
            return true;
        }
        [
            PASSWORD_FAILED,
            FINGERPRINT_FAILED,
            SMARTCARD_FAILED,
            ACCOUNT_EXPIRED,
        ]
        .contains(&text)
    }

    fn message(style: Style, text: String) -> Step {
        Step::Relay(Message {
            index: 0,
            style,
            text,
        })
    }

    /// A signal of the web login service that its offer does not expect:
    /// `Some` when it decides the step. Before the offer anything but SSSD's
    /// request means the user has no mechanism here (plain PAM is pam_unix
    /// behind the switchable stack, gnome-shell's `_eventExpected`), and no
    /// question has an answer here at any time.
    fn web_login_step(&mut self, signal: &Signal) -> Option<Step> {
        match signal {
            Signal::JsonRequest { protocol, .. } if protocol != tuna_gdm::sssd::PROTOCOL => {
                Some(Step::Decline)
            }
            Signal::JsonRequest { json, .. } => {
                let web_login = tuna_gdm::sssd::web_login(json).filter(|offer| {
                    tuna_shell_control::web_login_valid(
                        offer.button.as_deref(),
                        &offer.message,
                        &offer.url,
                        offer.code.as_deref(),
                    )
                });
                let passkey = tuna_gdm::sssd::passkey(json).filter(|offer| {
                    tuna_shell_control::passkey_valid(
                        offer.key_connected,
                        &offer.init_instruction,
                        &offer.pin_prompt,
                        &offer.touch_instruction,
                    )
                });
                let smartcard = tuna_gdm::sssd::smartcard(json)
                    .filter(|card| smartcard_fits(card) && (self.smartcard)());
                if web_login.is_none() && passkey.is_none() && smartcard.is_none() {
                    return Some(Step::Decline);
                }
                self.offered = true;
                Some(Step::Offer {
                    web_login,
                    passkey: passkey.map(Box::new),
                    smartcard,
                })
            }
            Signal::InfoQuery { .. }
            | Signal::SecretInfoQuery { .. }
            | Signal::ChoiceQuery { .. } => Some(Step::Decline),
            Signal::Info { .. } | Signal::Problem { .. } if !self.offered => Some(Step::Decline),
            _ => None,
        }
    }

    pub(crate) fn map(&mut self, event: Event) -> Vec<Step> {
        let signal = match event {
            Event::Closed => return vec![Step::Finish(Finish::Ended)],
            Event::Signal(signal) => signal,
        };
        if let Some(service) = signal_service(&signal) {
            if service != self.service {
                return Vec::new();
            }
        }
        if self.service == WEB_LOGIN_SERVICE {
            if let Some(step) = self.web_login_step(&signal) {
                self.held = None;
                return vec![step];
            }
        }
        let mut steps = Vec::new();
        let flush = |held: &mut Option<String>, steps: &mut Vec<Step>| {
            if let Some(text) = held.take() {
                steps.push(Self::message(Style::Error, text));
            }
        };
        match signal {
            Signal::Info { text, .. } => {
                flush(&mut self.held, &mut steps);
                steps.push(Self::message(Style::Info, text));
            }
            Signal::Problem { text, .. } if self.generic(&text) => {
                flush(&mut self.held, &mut steps);
                self.held = Some(text);
            }
            Signal::Problem { text, .. } => {
                flush(&mut self.held, &mut steps);
                steps.push(Self::message(Style::Error, text));
            }
            Signal::InfoQuery { query, .. } => {
                flush(&mut self.held, &mut steps);
                steps.push(Self::message(Style::Visible, query));
            }
            Signal::SecretInfoQuery { query, .. } => {
                flush(&mut self.held, &mut steps);
                steps.push(Self::message(Style::Secret, query));
            }
            Signal::VerificationComplete { .. } => {
                self.held = None;
                steps.push(Step::Finish(Finish::Complete));
            }
            Signal::VerificationFailed { .. } => {
                let expired =
                    self.held.take().as_deref() == Some(crate::runtime::auth::ACCOUNT_EXPIRED);
                steps.push(Step::Finish(Finish::Refused(if expired {
                    Refusal::Expired
                } else {
                    Refusal::Failed
                })));
            }
            Signal::ServiceUnavailable { message, .. } => {
                self.held = None;
                let max_tries = message == crate::runtime::auth::FINGERPRINT_MAX_TRIES;
                steps.push(Step::Finish(Finish::Refused(if max_tries {
                    Refusal::MaxTries
                } else {
                    Refusal::Unavailable
                })));
            }
            Signal::ConversationStopped { .. } | Signal::Reset => {
                self.held = None;
                steps.push(Step::Finish(Finish::Ended));
            }
            Signal::ChoiceQuery {
                prompt, choices, ..
            } => {
                flush(&mut self.held, &mut steps);
                steps.push(
                    if tuna_shell_control::auth_choices_valid(&prompt, &choices) {
                        Step::Choose { prompt, choices }
                    } else {
                        Step::Abort
                    },
                );
            }
            // Only web login's service has a handler for them.
            Signal::JsonRequest { .. } => steps.push(Step::Abort),
            Signal::ConversationStarted { .. }
            | Signal::DefaultSessionNameChanged { .. }
            | Signal::SessionOpened { .. }
            | Signal::TimedLoginRequested { .. } => {}
        }
        steps
    }
}

/// The service a signal belongs to; `None` for session-wide signals.
fn signal_service(signal: &Signal) -> Option<&str> {
    match signal {
        Signal::ConversationStarted { service }
        | Signal::ConversationStopped { service }
        | Signal::Info { service, .. }
        | Signal::Problem { service, .. }
        | Signal::InfoQuery { service, .. }
        | Signal::SecretInfoQuery { service, .. }
        | Signal::ServiceUnavailable { service, .. }
        | Signal::VerificationFailed { service }
        | Signal::VerificationComplete { service }
        | Signal::SessionOpened { service, .. }
        | Signal::ChoiceQuery { service, .. }
        | Signal::JsonRequest { service, .. } => Some(service),
        Signal::Reset
        | Signal::DefaultSessionNameChanged { .. }
        | Signal::TimedLoginRequested { .. } => None,
    }
}

/// The private GLib thread every channel's D-Bus traffic runs on.
struct Dispatcher {
    context: glib::MainContext,
}

impl Dispatcher {
    fn get() -> Option<&'static Self> {
        static DISPATCHER: LazyLock<Option<Dispatcher>> = LazyLock::new(|| {
            let (ready, receive) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("tuna-gdm-reauth".into())
                .spawn(move || {
                    let context = glib::MainContext::new();
                    let _ = context.with_thread_default(|| {
                        // Owned (acquired) from here: invokes from other
                        // threads queue for this loop, never run inline.
                        let _ = ready.send(context.clone());
                        loop {
                            context.iteration(true);
                        }
                    });
                })
                .ok()?;
            receive
                .recv_timeout(STEP_TIMEOUT)
                .ok()
                .map(|context| Dispatcher { context })
        });
        DISPATCHER.as_ref()
    }

    /// Run a future on the GLib thread and wait for its result, both
    /// bounded by `limit`; `None` when it did not finish in time. A result
    /// that comes later is dropped.
    fn run<T, F>(&self, limit: Limit, make: impl FnOnce() -> F + Send + 'static) -> Option<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + 'static,
    {
        let timeout = limit.left()?;
        let (send, receive) = mpsc::sync_channel(1);
        let context = self.context.clone();
        self.context.invoke(move || {
            context.spawn_local(async move {
                if let Ok(value) = glib::future_with_timeout(timeout, make()).await {
                    let _ = send.send(value);
                }
            });
        });
        while let Some(left) = limit.left() {
            match receive.recv_timeout(left.min(CANCEL_CHECK)) {
                Ok(value) => return Some(value),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }
}

/// A conversation's end of its service's signals: a queue plus a wake.
#[derive(Clone)]
struct Route {
    events: mpsc::SyncSender<Event>,
    wake: Arc<UnixStream>,
}

impl Route {
    fn deliver(&self, event: Event) {
        // A full queue (a peer flooding signals) drops the event: nothing
        // completes, and the conversation ends at its deadline.
        let _ = self.events.try_send(event);
        let _ = (&*self.wake).write(&[1]);
    }
}

type Routes = Arc<Mutex<HashMap<String, Route>>>;

fn deliver(routes: &Routes, event: Event) {
    let Ok(routes) = routes.lock() else {
        return;
    };
    let service = match &event {
        Event::Signal(signal) => signal_service(signal).map(str::to_owned),
        Event::Closed => None,
    };
    match service {
        Some(service) => {
            if let Some(route) = routes.get(&service) {
                route.deliver(event);
            }
        }
        None => routes
            .values()
            .for_each(|route| route.deliver(event.clone())),
    }
}

/// The order of calls on one channel. GDM answers a reauthentication
/// channel's `Cancel` with a reset of its session (`gdm-session-worker.c`
/// `on_reauthentication_cancelled`; a frozen session's temporary channel
/// closes instead, `gdm-manager.c`), and the reset stops every
/// conversation without `ConversationStopped`: its `Reset` ends every
/// attempt already sent on the channel. So calls go out one at a time,
/// and after a `Cancel` GDM took nothing goes out until that `Reset`
/// arrived and reached every conversation (or the channel closed): a
/// begin sent earlier could be stopped by the reset, and a conversation
/// registered earlier would take the reset for its own end.
struct Gate {
    calls: Mutex<()>,
    /// `Reset`s delivered to the channel's conversations.
    resets: Mutex<u64>,
    changed: Condvar,
    closed: AtomicBool,
    /// Services left running ([`Conversation::abandon`]), with the `Reset`s
    /// before their begin: GDM still has their conversation until the next.
    abandoned: Mutex<HashMap<&'static str, u64>>,
}

impl Gate {
    fn new() -> Self {
        Self {
            calls: Mutex::new(()),
            resets: Mutex::new(0),
            changed: Condvar::new(),
            closed: AtomicBool::new(false),
            abandoned: Mutex::default(),
        }
    }

    fn resets(&self) -> u64 {
        *self.resets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nobody reads `service` any more, whose begin came after `resets`
    /// `Reset`s; one that came since ended it already.
    fn abandon(&self, service: &'static str, resets: u64) {
        self.abandoned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(service, resets);
    }

    /// Whether GDM still runs a conversation of `service` that was left.
    fn is_abandoned(&self, service: &str) -> bool {
        let resets = self.resets();
        self.abandoned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(service)
            .is_some_and(|before| *before == resets)
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// GDM's `Reset`, once every conversation has it.
    fn reset(&self) {
        *self.resets.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.changed.notify_all();
    }

    /// The channel closed: no `Reset` comes, and nothing more goes out.
    fn close(&self) {
        let _resets = self.resets.lock().unwrap_or_else(PoisonError::into_inner);
        self.closed.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    /// Make `call` once the calls before it finished; an error, without
    /// making it, once the channel closed.
    fn send<T>(&self, call: impl FnOnce() -> Result<T, Failed>) -> Result<T, Failed> {
        let _turn = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_closed() {
            return Err("the reauthentication channel closed".into());
        }
        call()
    }

    /// Make `cancel` as [`Self::send`] makes a call; when GDM took it,
    /// hold every later call until its `Reset` (counted from before the
    /// call: the signal may come before the reply) or the channel's
    /// close. A reset that does not come within `timeout`, or a `Cancel`
    /// GDM did not answer (its reset may come at any time), closes the
    /// channel to further calls.
    fn cancel(&self, cancel: impl FnOnce() -> Result<(), Failed>, timeout: Duration) {
        let _turn = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_closed() {
            return;
        }
        let before = self.resets();
        match cancel() {
            Ok(()) => {}
            Err(Failed::Refused(_)) => return,
            Err(Failed::Unanswered) => return self.close(),
        }
        let deadline = Instant::now() + timeout;
        let mut resets = self.resets.lock().unwrap_or_else(PoisonError::into_inner);
        while *resets == before && !self.is_closed() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                self.closed.store(true, Ordering::Release);
                return;
            };
            resets = self
                .changed
                .wait_timeout(resets, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// One open reauthentication channel, shared by the session's
/// conversations; closed when the last one lets it go.
struct Channel {
    dispatcher: &'static Dispatcher,
    connection: gio::DBusConnection,
    subscription: Mutex<Option<tuna_gdm::Subscription>>,
    routes: Routes,
    gate: Arc<Gate>,
    /// GDM took `CustomJSON`: the web login service may run here.
    custom_json: AtomicBool,
}

impl Channel {
    /// Make `call` in its turn ([`Gate::send`]).
    fn call(&self, call: Call, limit: Limit) -> Result<(), Failed> {
        self.gate.send(|| self.dispatch(call, limit))
    }

    fn dispatch(&self, call: Call, limit: Limit) -> Result<(), Failed> {
        // Not sent once the attempt is over.
        let timeout = limit.left().ok_or("too late to ask GDM")?;
        let connection = self.connection.clone();
        let (interface, method, args) = call.wire();
        self.dispatcher
            .run(limit, move || async move {
                connection
                    .call_future(
                        None,
                        tuna_gdm::SESSION_PATH,
                        interface,
                        method,
                        Some(&args),
                        None,
                        gio::DBusCallFlags::NONE,
                        timeout.as_millis().clamp(1, i32::MAX as u128) as i32,
                    )
                    .await
                    .map(drop)
                    .map_err(|error| {
                        if error.matches(gio::IOErrorEnum::TimedOut) {
                            Failed::Unanswered
                        } else {
                            Failed::Refused(error.message().to_owned())
                        }
                    })
            })
            .unwrap_or(Err(Failed::Unanswered))
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let subscription = self.subscription.lock().ok().and_then(|mut s| s.take());
        let connection = self.connection.clone();
        self.dispatcher.context.invoke(move || {
            drop(subscription);
            connection.close(None::<&gio::Cancellable>, |_| {});
        });
    }
}

/// Where channels come from: GDM's manager on the system bus, or (tests)
/// a manager at a fixed peer-to-peer address. Both backends share one, so
/// they share the channel.
pub struct Source {
    manager: Option<String>,
    started_by_gdm: Mutex<Option<bool>>,
    shared: Mutex<Weak<Channel>>,
    /// `enable-switchable-authentication`, asked for each channel and each
    /// web login.
    switchable: Box<dyn Fn() -> bool + Send + Sync>,
    /// `enable-smartcard-authentication`, asked for each request of SSSD's.
    smartcard: Setting,
}

impl Source {
    /// GDM's manager on the system bus; whether GDM started the session
    /// comes from logind.
    pub fn system() -> Arc<Self> {
        static SYSTEM: LazyLock<Arc<Source>> = LazyLock::new(|| {
            Arc::new(Source {
                manager: None,
                started_by_gdm: Mutex::new(None),
                shared: Mutex::new(Weak::new()),
                switchable: Box::new(crate::runtime::auth::switchable_enabled),
                smartcard: Arc::new(crate::runtime::auth::smartcard_enabled),
            })
        });
        SYSTEM.clone()
    }

    /// Trusted Rust fixture seam: a manager serving
    /// `OpenReauthenticationChannel` at a peer-to-peer `address`, and a
    /// fixed answer to whether GDM started the session.
    #[doc(hidden)]
    pub fn with_manager(address: impl Into<String>, started_by_gdm: bool) -> Arc<Self> {
        Self::with_switchable(address, started_by_gdm, || false)
    }

    /// [`Self::with_manager`], with `enable-switchable-authentication`.
    #[doc(hidden)]
    pub fn with_switchable(
        address: impl Into<String>,
        started_by_gdm: bool,
        switchable: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::with_settings(address, started_by_gdm, switchable, || true)
    }

    /// [`Self::with_switchable`], with `enable-smartcard-authentication`.
    #[doc(hidden)]
    pub fn with_settings(
        address: impl Into<String>,
        started_by_gdm: bool,
        switchable: impl Fn() -> bool + Send + Sync + 'static,
        smartcard: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            manager: Some(address.into()),
            started_by_gdm: Mutex::new(Some(started_by_gdm)),
            shared: Mutex::new(Weak::new()),
            switchable: Box::new(switchable),
            smartcard: Arc::new(smartcard),
        })
    }

    /// Whether GDM started this session, asked of logind once it answers.
    fn started_by_gdm(&self) -> bool {
        if let Some(known) = self.started_by_gdm.lock().ok().and_then(|known| *known) {
            return known;
        }
        let Some(service) = logind_service() else {
            return false;
        };
        let started = started_by_gdm(Some(&service));
        if let Ok(mut known) = self.started_by_gdm.lock() {
            *known = Some(started);
        }
        started
    }

    /// The open channel, or a newly opened one; `None` when GDM did not
    /// open one for `user` within `limit`.
    fn channel(
        &self,
        dispatcher: &'static Dispatcher,
        user: &str,
        limit: Limit,
    ) -> Option<Arc<Channel>> {
        let mut shared = self.shared.lock().ok()?;
        if let Some(channel) = shared.upgrade().filter(|channel| !channel.gate.is_closed()) {
            return Some(channel);
        }
        let routes: Routes = Arc::default();
        let gate = Arc::new(Gate::new());
        let address = match self.manager.clone() {
            None => system_channel_address(user, limit)?,
            Some(manager) => {
                let user = user.to_owned();
                let timeout = limit.left()?;
                dispatcher
                    .run(limit, move || async move {
                        let manager = tuna_gdm::connect(&manager).await.ok()?;
                        tuna_gdm::open_reauthentication_channel(&manager, &user, timeout)
                            .await
                            .ok()
                    })
                    .flatten()?
            }
        };
        if address.is_empty() {
            return None;
        }
        let (signal_routes, closed_routes, signal_gate, closed_gate) =
            (routes.clone(), routes.clone(), gate.clone(), gate.clone());
        let (connection, subscription) = dispatcher
            .run(limit, move || async move {
                let connection = tuna_gdm::connect(&address).await.ok()?;
                // Subscribed on this thread, so signals dispatch here.
                let subscription = tuna_gdm::subscribe(&connection, move |signal| {
                    let reset = signal == Signal::Reset;
                    deliver(&signal_routes, Event::Signal(signal));
                    if reset {
                        signal_gate.reset();
                    }
                });
                connection.connect_closed(move |_, _, _| {
                    closed_gate.close();
                    deliver(&closed_routes, Event::Closed);
                });
                Some((connection, subscription))
            })
            .flatten()?;
        let channel = Arc::new(Channel {
            dispatcher,
            connection,
            subscription: Mutex::new(Some(subscription)),
            routes,
            gate,
            custom_json: AtomicBool::new(false),
        });
        // Before the channel carries a begin, as libgdm does it when it
        // makes the UserVerifier proxy.
        let switchable = (self.switchable)();
        let extensions = if switchable {
            SWITCHABLE_EXTENSIONS
        } else {
            EXTENSIONS
        };
        match channel.call(Call::EnableExtensions(extensions), limit) {
            Ok(()) => channel.custom_json.store(switchable, Ordering::Release),
            Err(error) => {
                eprintln!("tuna-compositor: GDM offers the lock screen no choice lists: {error}");
            }
        }
        *shared = Arc::downgrade(&channel);
        Some(channel)
    }
}

/// One system-bus step, bounded by `limit`; `None` on error or timeout.
async fn bounded<T>(limit: Limit<'_>, step: impl Future<Output = zbus::Result<T>>) -> Option<T> {
    futures_lite::future::or(async { step.await.ok() }, async {
        while let Some(left) = limit.left() {
            async_io::Timer::after(left.min(CANCEL_CHECK)).await;
        }
        None
    })
    .await
}

/// The address of the reauthentication channel GDM's manager opens for
/// `user` in this session, as `gdm_client_open_reauthentication_channel`
/// asks for it.
fn system_channel_address(user: &str, limit: Limit) -> Option<String> {
    zbus::block_on(async {
        let system = bounded(limit, zbus::Connection::system()).await?;
        let reply = bounded(
            limit,
            system.call_method(
                Some(tuna_gdm::MANAGER_NAME),
                tuna_gdm::MANAGER_PATH,
                Some(tuna_gdm::MANAGER_INTERFACE),
                "OpenReauthenticationChannel",
                &(user,),
            ),
        )
        .await?;
        reply.body().deserialize::<String>().ok()
    })
}

/// logind's `Service` for this process's session, found by
/// [`crate::logind_session::current_session_path`].
fn logind_service() -> Option<String> {
    const LOGIND: &str = "org.freedesktop.login1";
    zbus::block_on(async {
        let system = bounded(Limit::after(CALL_TIMEOUT), zbus::Connection::system()).await?;
        let session = bounded(
            Limit::after(CALL_TIMEOUT),
            crate::logind_session::current_session_path(&system),
        )
        .await?;
        let reply = bounded(
            Limit::after(CALL_TIMEOUT),
            system.call_method(
                Some(LOGIND),
                &session,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.login1.Session", "Service"),
            ),
        )
        .await?;
        let service: zbus::OwnedVariant = reply.body().deserialize().ok()?;
        String::try_from(service).ok()
    })
}

/// One backend's reauthentication: its GDM service on a shared [`Source`].
#[derive(Clone)]
pub struct Reauth {
    service: &'static str,
    source: Arc<Source>,
}

/// What [`Reauth::start`] decided.
pub(crate) enum Start {
    Gdm(Conversation),
    Helper,
    Refuse,
}

impl Reauth {
    /// The password conversation's reauthentication (`gdm-password`).
    pub fn password(source: Arc<Source>) -> Self {
        Self {
            service: PASSWORD_SERVICE,
            source,
        }
    }

    /// The fingerprint conversation's reauthentication (`gdm-fingerprint`).
    pub fn fingerprint(source: Arc<Source>) -> Self {
        Self {
            service: FINGERPRINT_SERVICE,
            source,
        }
    }

    /// The smart-card conversation's reauthentication (`gdm-smartcard`).
    pub fn smartcard(source: Arc<Source>) -> Self {
        Self {
            service: SMARTCARD_SERVICE,
            source,
        }
    }

    /// The reauthentication of a passkey added on this computer
    /// (`gdm-passkey`).
    pub fn passkey(source: Arc<Source>) -> Self {
        Self {
            service: PASSKEY_SERVICE,
            source,
        }
    }

    /// Web login's reauthentication (`gdm-switchable-auth`).
    pub fn web_login(source: Arc<Source>) -> Self {
        Self {
            service: WEB_LOGIN_SERVICE,
            source,
        }
    }

    /// Whether only GDM can run this service: the private helper has no
    /// counterpart, so without a channel there is nothing to start.
    pub(crate) fn gdm_only(&self) -> bool {
        [WEB_LOGIN_SERVICE, PASSKEY_SERVICE].contains(&self.service)
    }

    /// Open (or share) the channel and begin this service's verification of
    /// `user`, or choose the private helper or a refusal ([`select`]), all
    /// within `limit`.
    pub(crate) fn start(&self, user: &str, limit: Limit) -> Start {
        let start = self.choose(user, limit);
        if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
            let backend = match &start {
                Start::Gdm(_) => "gdm",
                Start::Helper => "helper",
                Start::Refuse => "refused",
            };
            eprintln!(
                "tuna-compositor: lock verification backend {}",
                serde_json::json!({ "service": self.service, "backend": backend })
            );
        }
        start
    }

    fn choose(&self, user: &str, limit: Limit) -> Start {
        let web_login = self.service == WEB_LOGIN_SERVICE;
        if web_login && !(self.source.switchable)() {
            return Start::Refuse;
        }
        let Some(dispatcher) = Dispatcher::get() else {
            return Start::Refuse;
        };
        // A channel that closed under the begin (GDM closes a frozen
        // session's temporary channel on `Cancel`) gives way to a new one.
        for _ in 0..2 {
            let Some(channel) = self.source.channel(dispatcher, user, limit) else {
                if limit.is_canceled() {
                    return Start::Refuse;
                }
                return match select(self.source.started_by_gdm(), false) {
                    Selection::Helper if !self.gdm_only() => Start::Helper,
                    _ => Start::Refuse,
                };
            };
            if web_login && !channel.custom_json.load(Ordering::Acquire) {
                return Start::Refuse;
            }
            let gate = channel.gate.clone();
            if let Some(mut conversation) = Conversation::begin(channel, self.service, user, limit)
            {
                conversation.mapper =
                    Mapper::new(self.service).with_smartcard(self.source.smartcard.clone());
                return Start::Gdm(conversation);
            }
            if !gate.is_closed() {
                break;
            }
        }
        // GDM is reachable: never fall back to the private helper.
        Start::Refuse
    }
}

/// One service's verification on the channel. Dropping it stops reading
/// the service's signals; the channel closes with its last conversation.
pub(crate) struct Conversation {
    channel: Arc<Channel>,
    service: &'static str,
    events: mpsc::Receiver<Event>,
    wake: UnixStream,
    mapper: Mapper,
    /// The channel's `Reset`s before the begin.
    resets: u64,
}

impl Conversation {
    /// Begin `service` for `user`. A begin GDM did not answer within `limit`
    /// may still run there: it is stopped as an attempt that began is.
    fn begin(
        channel: Arc<Channel>,
        service: &'static str,
        user: &str,
        limit: Limit,
    ) -> Option<Self> {
        let (wake, wake_write) = UnixStream::pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        wake_write.set_nonblocking(true).ok()?;
        let (send, events) = mpsc::sync_channel(QUEUE);
        // The route joins in the begin's turn: a `Reset` that ended the
        // attempts before it is never this conversation's.
        let (resets, answered) = channel
            .gate
            .send(|| {
                if channel.gate.is_abandoned(service) {
                    return Err("the service was left running".into());
                }
                let resets = channel.gate.resets();
                {
                    let mut routes = channel
                        .routes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if routes.contains_key(service) {
                        return Err("the service already runs".into());
                    }
                    routes.insert(
                        service.to_owned(),
                        Route {
                            events: send,
                            wake: Arc::new(wake_write),
                        },
                    );
                }
                let call = Call::BeginVerificationForUser {
                    service: service.to_owned(),
                    user: user.to_owned(),
                };
                match channel.dispatch(call, limit) {
                    Ok(()) => Ok((resets, true)),
                    Err(Failed::Unanswered) => Ok((resets, false)),
                    Err(refused) => {
                        if let Ok(mut routes) = channel.routes.lock() {
                            routes.remove(service);
                        }
                        Err(refused)
                    }
                }
            })
            .ok()?;
        let conversation = Self {
            channel,
            service,
            events,
            wake,
            mapper: Mapper::new(service),
            resets,
        };
        if !answered {
            conversation.end(limit.is_canceled());
            return None;
        }
        Some(conversation)
    }

    /// The next event of this service, or `None` once `cancel` fired,
    /// `shutdown` is set or `deadline` passed.
    pub(crate) fn next(
        &mut self,
        cancel: &Cancellation,
        shutdown: &AtomicBool,
        deadline: Instant,
    ) -> Option<Event> {
        wait_event(&self.events, &self.wake, cancel, shutdown, deadline)
    }

    /// Map an event onto relay steps.
    pub(crate) fn map(&mut self, event: Event) -> Vec<Step> {
        self.mapper.map(event)
    }

    /// GDM's `AnswerQuery` for this service.
    pub(crate) fn answer(&self, answer: &str, limit: Limit) -> Result<(), Failed> {
        self.channel.call(
            Call::AnswerQuery {
                service: self.service.to_owned(),
                answer: answer.to_owned(),
            },
            limit,
        )
    }

    /// GDM's `SelectChoice` for this service.
    pub(crate) fn select(&self, choice: &str, limit: Limit) -> Result<(), Failed> {
        self.channel.call(
            Call::SelectChoice {
                service: self.service.to_owned(),
                choice: choice.to_owned(),
            },
            limit,
        )
    }

    /// GDM's `CustomJSON.Reply` for the web login `id`: the user is done.
    pub(crate) fn web_login_done(&self, id: &str, limit: Limit) -> Result<(), Failed> {
        self.channel.call(
            Call::JsonReply {
                service: self.service.to_owned(),
                json: tuna_gdm::sssd::web_login_reply(id),
            },
            limit,
        )
    }

    /// GDM's `CustomJSON.Reply` with a passkey's PIN.
    pub(crate) fn passkey_pin(
        &self,
        passkey: &Passkey,
        pin: &str,
        limit: Limit,
    ) -> Result<(), Failed> {
        self.channel.call(
            Call::JsonReply {
                service: self.service.to_owned(),
                json: tuna_gdm::sssd::passkey_reply(
                    &passkey.id,
                    pin,
                    &passkey.kerberos,
                    &passkey.crypto_challenge,
                ),
            },
            limit,
        )
    }

    /// GDM's `CustomJSON.Reply` with the PIN of a smart card's certificate.
    pub(crate) fn smartcard_pin(
        &self,
        id: &str,
        certificate: &Certificate,
        pin: &str,
        limit: Limit,
    ) -> Result<(), Failed> {
        self.channel.call(
            Call::JsonReply {
                service: self.service.to_owned(),
                json: tuna_gdm::sssd::smartcard_reply(id, pin, certificate),
            },
            limit,
        )
    }

    /// The conversation ends without GDM's result. The one the prompt waits
    /// on cancels GDM's verification ([`Self::cancel`]); web login, which
    /// runs beside it, does so only when `canceled` itself, and otherwise
    /// leaves its service ([`Self::abandon`]).
    pub(crate) fn end(&self, canceled: bool) {
        if self.runs_alone() || canceled {
            self.cancel();
        } else {
            self.abandon();
        }
    }

    fn runs_alone(&self) -> bool {
        self.service != WEB_LOGIN_SERVICE
    }

    /// Stop reading the service and leave its conversation to GDM, which
    /// ends it with the next `Reset` or with the channel. Until then the
    /// service does not begin again on this channel.
    fn abandon(&self) {
        self.channel.gate.abandon(self.service, self.resets);
    }

    /// GDM's `Cancel`: the session's verification stops (GNOME's unlock
    /// dialog cancels the whole verifier the same way); returns once its
    /// `Reset` came or the channel closed, bounded ([`Gate::cancel`]).
    /// Nothing is sent once a `Reset` since the begin ended this
    /// conversation: a `Cancel` would only end the attempts begun since.
    fn cancel(&self) {
        self.channel.gate.cancel(
            || {
                // Asked in the `Cancel`'s turn, after any other's `Reset`.
                if self.channel.gate.resets() != self.resets {
                    return Err("already reset".into());
                }
                self.channel
                    .dispatch(Call::Cancel, Limit::after(CALL_TIMEOUT))
            },
            CALL_TIMEOUT,
        );
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        if let Ok(mut routes) = self.channel.routes.lock() {
            routes.remove(self.service);
        }
    }
}

/// The next queued event, waking on its route's wake or the attempt's
/// cancellation; `None` once `cancel` fired, `shutdown` is set or
/// `deadline` passed. A route dropped by the channel reads as closed.
fn wait_event(
    events: &mpsc::Receiver<Event>,
    wake: &UnixStream,
    cancel: &Cancellation,
    shutdown: &AtomicBool,
    deadline: Instant,
) -> Option<Event> {
    let cancel_fd = cancel.wake_fd()?;
    loop {
        let mut buffer = [0; 64];
        while (&*wake).read(&mut buffer).is_ok_and(|count| count > 0) {}
        let _ = cancel.drain();
        if cancel.is_canceled() || shutdown.load(Ordering::Acquire) {
            return None;
        }
        match events.try_recv() {
            Ok(event) => return Some(event),
            Err(mpsc::TryRecvError::Disconnected) => return Some(Event::Closed),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let wait = deadline.checked_duration_since(Instant::now())?;
        let mut fds = [
            rustix::event::PollFd::new(wake, rustix::event::PollFlags::IN),
            rustix::event::PollFd::new(&cancel_fd, rustix::event::PollFlags::IN),
        ];
        let _ = crate::wake::poll_fds(&mut fds, Some(wait.max(Duration::from_millis(1))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::auth::{
        ACCOUNT_EXPIRED, FINGERPRINT_FAILED, FINGERPRINT_MAX_TRIES, PASSWORD_FAILED,
    };

    fn signal(signal: Signal) -> Event {
        Event::Signal(signal)
    }

    fn relayed(style: Style, text: &str) -> Step {
        Step::Relay(Message {
            index: 0,
            style,
            text: text.into(),
        })
    }

    #[test]
    fn gdm_signals_map_onto_relay_messages_for_their_own_service() {
        let mut mapper = Mapper::new(PASSWORD_SERVICE);
        let s = |text: &str| (PASSWORD_SERVICE.to_owned(), text.to_owned());
        let (service, text) = s("Welcome");
        assert_eq!(
            mapper.map(signal(Signal::Info { service, text })),
            vec![relayed(Style::Info, "Welcome")]
        );
        let (service, query) = s("Password: ");
        assert_eq!(
            mapper.map(signal(Signal::SecretInfoQuery { service, query })),
            vec![relayed(Style::Secret, "Password: ")]
        );
        let (service, query) = s("Verification code: ");
        assert_eq!(
            mapper.map(signal(Signal::InfoQuery { service, query })),
            vec![relayed(Style::Visible, "Verification code: ")]
        );
        let (service, text) = s("The account is locked due to 3 failed logins.");
        assert_eq!(
            mapper.map(signal(Signal::Problem { service, text })),
            vec![relayed(
                Style::Error,
                "The account is locked due to 3 failed logins."
            )]
        );
        // Another service's signals belong to its own conversation.
        assert!(mapper
            .map(signal(Signal::SecretInfoQuery {
                service: FINGERPRINT_SERVICE.into(),
                query: "Password: ".into()
            }))
            .is_empty());
        assert!(mapper
            .map(signal(Signal::VerificationComplete {
                service: FINGERPRINT_SERVICE.into()
            }))
            .is_empty());
        assert!(mapper
            .map(signal(Signal::ConversationStarted {
                service: PASSWORD_SERVICE.into()
            }))
            .is_empty());
    }

    #[test]
    fn only_verification_complete_for_the_service_completes() {
        let mut mapper = Mapper::new(PASSWORD_SERVICE);
        assert_eq!(
            mapper.map(signal(Signal::VerificationComplete {
                service: PASSWORD_SERVICE.into()
            })),
            vec![Step::Finish(Finish::Complete)]
        );
        for ended in [
            signal(Signal::Reset),
            signal(Signal::ConversationStopped {
                service: PASSWORD_SERVICE.into(),
            }),
            Event::Closed,
        ] {
            assert_eq!(
                Mapper::new(PASSWORD_SERVICE).map(ended),
                vec![Step::Finish(Finish::Ended)]
            );
        }
    }

    #[test]
    fn failures_keep_gdms_class_and_the_runtime_words_them() {
        // The generic message directly before the failure is not relayed:
        // the runtime reports the failed conversation itself.
        let mut mapper = Mapper::new(PASSWORD_SERVICE);
        assert!(mapper
            .map(signal(Signal::Problem {
                service: PASSWORD_SERVICE.into(),
                text: PASSWORD_FAILED.into()
            }))
            .is_empty());
        assert_eq!(
            mapper.map(signal(Signal::VerificationFailed {
                service: PASSWORD_SERVICE.into()
            })),
            vec![Step::Finish(Finish::Refused(Refusal::Failed))]
        );
        // An expired account is classed as one.
        let mut mapper = Mapper::new(FINGERPRINT_SERVICE);
        mapper.map(signal(Signal::Problem {
            service: FINGERPRINT_SERVICE.into(),
            text: ACCOUNT_EXPIRED.into(),
        }));
        assert_eq!(
            mapper.map(signal(Signal::VerificationFailed {
                service: FINGERPRINT_SERVICE.into()
            })),
            vec![Step::Finish(Finish::Refused(Refusal::Expired))]
        );
        // A held generic message followed by anything else is relayed.
        let mut mapper = Mapper::new(FINGERPRINT_SERVICE);
        mapper.map(signal(Signal::Problem {
            service: FINGERPRINT_SERVICE.into(),
            text: FINGERPRINT_FAILED.into(),
        }));
        assert_eq!(
            mapper.map(signal(Signal::Info {
                service: FINGERPRINT_SERVICE.into(),
                text: "Place your finger on the reader".into()
            })),
            vec![
                relayed(Style::Error, FINGERPRINT_FAILED),
                relayed(Style::Info, "Place your finger on the reader")
            ]
        );
        // GDM's too-many-retries is a service-unavailable with its message.
        assert_eq!(
            Mapper::new(FINGERPRINT_SERVICE).map(signal(Signal::ServiceUnavailable {
                service: FINGERPRINT_SERVICE.into(),
                message: FINGERPRINT_MAX_TRIES.into()
            })),
            vec![Step::Finish(Finish::Refused(Refusal::MaxTries))]
        );
        assert_eq!(
            Mapper::new(FINGERPRINT_SERVICE).map(signal(Signal::ServiceUnavailable {
                service: FINGERPRINT_SERVICE.into(),
                message: "No reader".into()
            })),
            vec![Step::Finish(Finish::Refused(Refusal::Unavailable))]
        );
    }

    #[test]
    fn a_choice_list_is_asked_in_order_and_an_unusable_one_aborts() {
        let query = |service: &str, choices: &[(&str, &str)]| {
            signal(Signal::ChoiceQuery {
                service: service.into(),
                prompt: "Select a certificate".into(),
                choices: choices
                    .iter()
                    .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
                    .collect(),
            })
        };
        let mut mapper = Mapper::new(SMARTCARD_SERVICE);
        assert_eq!(
            mapper.map(query(
                SMARTCARD_SERVICE,
                &[("b", "Signing"), ("a", "Login")]
            )),
            vec![Step::Choose {
                prompt: "Select a certificate".into(),
                choices: vec![("b".into(), "Signing".into()), ("a".into(), "Login".into())],
            }]
        );
        // Another service's list belongs to its own conversation.
        assert!(mapper
            .map(query(PASSWORD_SERVICE, &[("a", "Login")]))
            .is_empty());
        let long = "x".repeat(tuna_shell_control::MAX_AUTH_CHOICE_LEN + 1);
        let many: Vec<String> = (0..=tuna_shell_control::MAX_AUTH_CHOICES)
            .map(|i| i.to_string())
            .collect();
        let many: Vec<(&str, &str)> = many.iter().map(|key| (key.as_str(), "c")).collect();
        for unusable in [
            &[][..],
            &[("a", long.as_str())],
            &[("a", "1"), ("a", "2")],
            &many,
        ] {
            assert_eq!(
                mapper.map(query(SMARTCARD_SERVICE, unusable)),
                vec![Step::Abort]
            );
        }
    }

    #[test]
    fn a_refused_card_is_worded_once_by_the_runtime() {
        use crate::runtime::auth::SMARTCARD_FAILED;
        let service = || "gdm-smartcard".to_owned();
        let mut mapper = Mapper::new(service());
        assert!(mapper
            .map(signal(Signal::Problem {
                service: service(),
                text: SMARTCARD_FAILED.into()
            }))
            .is_empty());
        assert_eq!(
            mapper.map(signal(Signal::VerificationFailed { service: service() })),
            vec![Step::Finish(Finish::Refused(Refusal::Failed))]
        );
    }

    #[test]
    fn gdm_is_used_when_reachable_and_required_when_it_started_the_session() {
        assert_eq!(select(false, true), Selection::Gdm);
        assert_eq!(select(true, true), Selection::Gdm);
        // No GDM: the private helper, unchanged.
        assert_eq!(select(false, false), Selection::Helper);
        // A GDM session never falls back to the private helper.
        assert_eq!(select(true, false), Selection::Refuse);
        for service in [
            "gdm-password",
            "gdm-autologin",
            "gdm-fingerprint",
            "gdm-smartcard",
        ] {
            assert!(started_by_gdm(Some(service)), "{service}");
        }
        for service in [None, Some(""), Some("gdm-"), Some("login"), Some("greetd")] {
            assert!(!started_by_gdm(service), "{service:?}");
        }
    }

    #[test]
    fn session_wide_signals_reach_every_conversation_and_service_signals_one() {
        let routes: Routes = Arc::default();
        let mut receivers = Vec::new();
        for service in [PASSWORD_SERVICE, FINGERPRINT_SERVICE] {
            let (send, receive) = mpsc::sync_channel(QUEUE);
            let (read, write) = UnixStream::pair().unwrap();
            write.set_nonblocking(true).unwrap();
            routes.lock().unwrap().insert(
                service.into(),
                Route {
                    events: send,
                    wake: Arc::new(write),
                },
            );
            receivers.push((receive, read));
        }
        deliver(
            &routes,
            Event::Signal(Signal::SecretInfoQuery {
                service: PASSWORD_SERVICE.into(),
                query: "Password: ".into(),
            }),
        );
        deliver(&routes, Event::Signal(Signal::Reset));
        let password: Vec<_> = receivers[0].0.try_iter().collect();
        let fingerprint: Vec<_> = receivers[1].0.try_iter().collect();
        assert_eq!(password.len(), 2);
        assert_eq!(fingerprint, vec![Event::Signal(Signal::Reset)]);
    }

    #[test]
    fn a_cancelled_conversation_stops_waiting_at_once() {
        // The wait observes the attempt's own cancellation latch, bound to
        // its backend's wake as every admitted attempt is.
        let cancel = Cancellation::default();
        cancel
            .bind(crate::pam_cancel::WakeFd::new(Arc::new(AtomicBool::new(false))).unwrap())
            .unwrap();
        let (send, events) = mpsc::sync_channel(QUEUE);
        let (wake, write) = UnixStream::pair().unwrap();
        wake.set_nonblocking(true).unwrap();
        let shutdown = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(30);
        // A queued event is read first.
        Route {
            events: send.clone(),
            wake: Arc::new(write),
        }
        .deliver(Event::Signal(Signal::Reset));
        assert_eq!(
            wait_event(&events, &wake, &cancel, &shutdown, deadline),
            Some(Event::Signal(Signal::Reset))
        );
        let canceller = cancel.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            canceller.cancel();
        });
        assert_eq!(
            wait_event(&events, &wake, &cancel, &shutdown, deadline),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        // An expired deadline ends the wait without an event.
        let fresh = Cancellation::default();
        fresh
            .bind(crate::pam_cancel::WakeFd::new(Arc::new(AtomicBool::new(false))).unwrap())
            .unwrap();
        assert_eq!(
            wait_event(&events, &wake, &fresh, &shutdown, Instant::now()),
            None
        );
        drop(send);
    }

    fn after(gate: &Arc<Gate>, call: &'static str, log: &Arc<Mutex<Vec<&'static str>>>) {
        let _ = gate.send(|| {
            log.lock().unwrap().push(call);
            Ok(())
        });
    }

    #[test]
    fn calls_after_a_cancel_wait_for_gdms_reset() {
        let gate = Arc::new(Gate::new());
        let log: Arc<Mutex<Vec<&str>>> = Arc::default();
        let (sent, cancelled) = mpsc::channel();
        let canceller = {
            let (gate, log) = (gate.clone(), log.clone());
            std::thread::spawn(move || {
                gate.cancel(
                    || {
                        log.lock().unwrap().push("Cancel");
                        sent.send(()).unwrap();
                        Ok(())
                    },
                    Duration::from_secs(30),
                )
            })
        };
        cancelled.recv().unwrap();
        let begin = {
            let (gate, log) = (gate.clone(), log.clone());
            std::thread::spawn(move || after(&gate, "Begin", &log))
        };
        // GDM answered the cancel; its reset is still to come.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*log.lock().unwrap(), ["Cancel"]);
        gate.reset();
        canceller.join().unwrap();
        begin.join().unwrap();
        assert_eq!(*log.lock().unwrap(), ["Cancel", "Begin"]);
        assert!(!gate.is_closed());
    }

    #[test]
    fn a_service_left_running_is_refused_until_the_next_reset() {
        let gate = Gate::new();
        gate.abandon(WEB_LOGIN_SERVICE, gate.resets());
        assert!(gate.is_abandoned(WEB_LOGIN_SERVICE));
        assert!(!gate.is_abandoned(PASSWORD_SERVICE));
        gate.reset();
        assert!(!gate.is_abandoned(WEB_LOGIN_SERVICE));
        // The reset came before its reader left: GDM had ended it already.
        gate.abandon(WEB_LOGIN_SERVICE, gate.resets() - 1);
        assert!(!gate.is_abandoned(WEB_LOGIN_SERVICE));
    }

    #[test]
    fn only_a_cancel_gdm_took_awaits_its_own_reset() {
        let gate = Arc::new(Gate::new());
        let log: Arc<Mutex<Vec<&str>>> = Arc::default();
        let started = Instant::now();
        // GDM refused it: no reset is queued.
        gate.cancel(|| Err("refused".into()), Duration::from_secs(30));
        // Its reset already came, before the reply.
        gate.cancel(
            || {
                gate.reset();
                Ok(())
            },
            Duration::from_secs(30),
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        after(&gate, "Begin", &log);
        assert_eq!(*log.lock().unwrap(), ["Begin"]);
        // A reset before the cancel is not its reset; one that never
        // comes closes the channel to further calls.
        gate.reset();
        let started = Instant::now();
        gate.cancel(|| Ok(()), Duration::from_millis(200));
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(gate.is_closed());
        after(&gate, "AnswerQuery", &log);
        assert_eq!(*log.lock().unwrap(), ["Begin"]);
    }

    /// Its `Reset` may still come and would end whatever was sent since.
    #[test]
    fn a_cancel_gdm_never_answered_closes_the_channel_to_further_calls() {
        let gate = Arc::new(Gate::new());
        let log: Arc<Mutex<Vec<&str>>> = Arc::default();
        let started = Instant::now();
        gate.cancel(|| Err(Failed::Unanswered), Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(gate.is_closed());
        after(&gate, "Begin", &log);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_closed_channel_ends_the_wait_and_takes_no_more_calls() {
        let gate = Arc::new(Gate::new());
        let log: Arc<Mutex<Vec<&str>>> = Arc::default();
        let (sent, cancelled) = mpsc::channel();
        let started = Instant::now();
        let canceller = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                gate.cancel(
                    || {
                        sent.send(()).unwrap();
                        Ok(())
                    },
                    Duration::from_secs(30),
                )
            })
        };
        cancelled.recv().unwrap();
        // GDM closes a temporary channel instead of resetting it.
        gate.close();
        canceller.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        after(&gate, "Begin", &log);
        assert!(log.lock().unwrap().is_empty());
    }
}
